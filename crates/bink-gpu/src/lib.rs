// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Bink 2 video with the GPU of Apple Silicon. The CPU reads a packet into records ([`read`]); this crate then gives a plan of compute steps
//! (`gpu_plan`) that a Metal 4 bridge carries out with `kernels.metal`. No Metal object is known here.
//!
//! | mode | how |
//! |---|---|
//! | Cpu | [`Decoder::decode`]: `bink_core` alone |
//! | Metal4 | [`Decoder::plan`]: the CPU reads, the GPU draws all planes |
//! | Hybrid | [`Decoder::plan`] with `chroma_on_cpu`, then [`Decoder::chroma`] while the GPU draws the luma (and alpha, HDR) |
//! | Adaptive | [`Chooser`] picks Cpu or Metal4 for each frame |
//!
//! All ways leave the same samples, and nothing but the picture before counts, so the mode can change between any two frames.
//!
//! Order of the steps: unchanged macroblocks, predictions (with residual), constant alpha; then open DC values, if there are any; then intra
//! blocks, flat ones at once as slopes; then vertical edges; then horizontal ones. There is a barrier only where one group needs another.
pub mod chooser;
pub mod colour;
mod parts;
pub mod read;
mod samples;

pub use bink_core::{Error, Layout, Setup, Views, ViewsMut};
pub use chooser::{Chooser, Way};

use bink_core::chroma;
use bink_core::syntax::{self, FrameFlags, Kind};
use gpu_plan::{At, Groups, Kernel, Place, Program, Step};
use parts::Part;
use read::{Grid, Records};
use std::sync::Mutex;

pub const SOURCE: &str = include_str!("kernels.metal");

/// Threads of a group in all kernels.
const GROUP: usize = 32;
const LISTS: usize = 5;
/// Room for coefficients, for each block of the picture on average. A frame with more goes to the CPU ([`Planned::OnCpu`]).
const LEVELS_A_BLOCK: usize = 20;

/// Bytes of a packet for each thread that reads it: waking one costs time too.
const A_THREAD: usize = 6000;
/// More threads than these gain nothing that is worth their cost.
const MOST_THREADS: usize = 3;
/// Macroblocks from which the two chroma planes of Hybrid get a thread each (a little under 1280x720).
const LARGE: usize = 900;

// The own buffers.
const PLANES: usize = 0;
const WORDS: usize = 1;
const DCS: usize = 2;
const AVERAGES: usize = 3;
const INDEX: usize = 4;
const LEVELS: usize = 5;
const MACROBLOCKS: usize = 6;
const VECTORS: usize = 7;
const MARKS: usize = 8;

/// As `Plane` in kernels.metal.
#[repr(C, align(16))]
#[derive(Clone, Copy, Default)]
struct PlaneData {
    cols: u32,
    rows: u32,
    drawn: u32,
    mb_cols: u32,
    mbs: u32,
    pitch: u32,
    old_pitch: u32,
    levels: u32,
    limit: i32,
    flags: u32,
    lim_x: i32,
    lim_y: i32,
    copies: u32,
    motions: u32,
    residuals: u32,
    intras: u32,
    marks_down: u32,
    value: u32,
    slices: u32,
    spare: u32,
    slice: [[u32; 4]; 8],
}
const PLANE_ROOM: usize = 256;
const _: () = assert!(size_of::<PlaneData>() == 208 && size_of::<PlaneData>() <= PLANE_ROOM);

/// Kernels: name, blocks a side (0 = no constants), filter. `Program::kernels` in this order.
const KERNELS: [(&str, u32, u32); 17] = [
    ("copy", 4, 0),
    ("copy", 2, 0),
    ("motion", 4, 0),
    ("motion", 2, 0),
    ("residual", 4, 0),
    ("residual", 2, 0),
    ("residual", 4, 1),
    ("residual", 2, 1),
    ("solve", 4, 0),
    ("solve", 2, 0),
    ("intra", 4, 0),
    ("intra", 2, 0),
    ("across", 4, 0),
    ("across", 2, 0),
    ("down", 4, 0),
    ("down", 2, 0),
    ("fill", 4, 0),
];
const COPY: usize = 0;
const MOTION: usize = 2;
const RESIDUAL: usize = 4;
const RESIDUAL_FILTERED: usize = 6;
const SOLVE: usize = 8;
const INTRA: usize = 10;
const ACROSS: usize = 12;
const DOWN: usize = 14;
const FILL: usize = 16;

/// Where the records of each plane begin in the own buffers, counted in values.
#[derive(Clone, Copy, Default)]
struct Room {
    words: usize,
    words_len: usize,
    blocks: usize,
    blocks_len: usize,
}
/// So that every start is at a multiple of 256 bytes, whatever the size of a value.
fn up(n: usize) -> usize {
    n.next_multiple_of(256)
}

struct Rooms {
    planes: [Room; 5],
    words: usize,
    blocks: usize,
    levels: usize,
    marks_down: usize,
}
impl Rooms {
    fn new(l: &Layout, exists: [bool; 5]) -> Rooms {
        let mut r = Rooms { planes: Default::default(), words: 0, blocks: 0, levels: 0, marks_down: up(4 * l.mb_cols) };
        for p in (0..5).filter(|&p| exists[p]) {
            let n = 4 >> chroma(p);
            let (cols, rows) = (n * l.mb_cols, n * l.mb_rows);
            let (words, blocks) = ((cols + 2) * (rows + 2), cols * rows);
            r.planes[p] = Room { words: r.words, words_len: words, blocks: r.blocks, blocks_len: blocks };
            r.words += up(words);
            r.blocks += up(blocks);
        }
        // An index has 26 bits for the place.
        r.levels = (r.blocks * LEVELS_A_BLOCK).clamp(1 << 16, (1 << 26) - 64);
        r
    }
}

fn existing(s: &Setup) -> [bool; 5] {
    [true, true, true, s.alpha, s.hdr]
}

/// What to compile and which buffers to have for a file.
pub fn program(setup: &Setup) -> Result<Program, Error> {
    let l = Layout::new(setup)?;
    let r = Rooms::new(&l, existing(setup));
    let mbs = l.mb_cols * l.mb_rows;
    let kernels = KERNELS.iter().map(|&(name, n, filter)| Kernel { name, constants: vec![(0, n), (1, filter)] }).collect();
    Ok(Program {
        source: SOURCE,
        kernels,
        own_buffers: vec![
            5 * PLANE_ROOM,
            2 * r.words,
            2 * r.blocks,
            2 * r.blocks,
            4 * r.blocks,
            4 * r.levels,
            4 * LISTS * mbs,
            16 * mbs,
            r.marks_down + 4 * l.mb_rows,
        ],
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Planned {
    /// Run the steps; the number is the serial of the picture, as from [`Decoder::decode`].
    Steps(u32),
    /// The packet is in order as far as it was read, but holds more than the buffers do: decode it with [`Decoder::decode`].
    OnCpu,
}

/// Records of the chroma planes that stay on the CPU.
#[derive(Default)]
struct Kept {
    words: Vec<u16>,
    dcs: Vec<i16>,
    index: Vec<u32>,
    changed: Vec<u32>,
}

/// One video. The four ways share one count of pictures.
pub struct Decoder {
    setup: Setup,
    layout: Layout,
    exists: [bool; 5],
    core: bink_core::Decoder,
    rooms: Rooms,
    grid: Grid,
    kept: [Kept; 2],
    /// The levels of both chroma planes.
    kept_levels: Vec<u32>,
    /// The packet whose chroma is still to be drawn: flags, key mark, and `chroma_unknown` before it.
    waiting: Option<(FrameFlags, bool, u32)>,
    /// All pictures after this one had their chroma from [`Decoder::chroma`].
    chroma_unknown: u32,
    serial: u32,
    /// `bink_core` knows all pictures after this one, and its serials are ours less `ahead`.
    unknown: u32,
    ahead: u32,
    parts: Vec<Part>,
    /// Bytes from row to row of the pictures that the GPU draws.
    pitches: [usize; 5],
}

impl Decoder {
    pub fn new(setup: Setup) -> Result<Decoder, Error> {
        let core = bink_core::Decoder::new(setup)?;
        let layout = core.layout().clone();
        let exists = existing(&setup);
        Ok(Decoder {
            exists,
            rooms: Rooms::new(&layout, exists),
            grid: Grid::new(&layout),
            kept: Default::default(),
            kept_levels: vec![],
            waiting: None,
            chroma_unknown: 0,
            serial: 0,
            unknown: 0,
            ahead: 0,
            parts: parts::parts(&layout, exists),
            pitches: std::array::from_fn(|p| layout.good_pitch(p)),
            setup,
            layout,
            core,
        })
    }
    pub fn layout(&self) -> &Layout {
        &self.layout
    }
    /// The rows of the pictures lie so far apart, in the old and in the new one. `Layout::good_pitch` at the start.
    pub fn set_pitches(&mut self, pitches: [usize; 5]) {
        self.pitches = pitches;
    }
    fn next_serial(&mut self) -> u32 {
        if self.serial == u32::MAX {
            // A `held` from before the turn is larger than any serial for a long time, and so not believed.
            self.serial = 0;
            self.unknown = 0;
            self.chroma_unknown = 0;
            self.kept.iter_mut().for_each(|k| k.changed.fill(0));
        }
        self.serial += 1;
        self.serial
    }

    /// Mode Cpu: as `bink_core::Decoder::decode`. `held` may come from any of the ways.
    pub fn decode(&mut self, packet: &[u8], key: bool, from: Views, to: ViewsMut, held: Option<u32>) -> Result<u32, Error> {
        self.waiting = None;
        let serial = self.next_serial();
        self.chroma_unknown = serial;
        let known = held.filter(|&h| h > self.unknown && h < serial).and_then(|h| h.checked_sub(self.ahead));
        match self.core.decode(packet, key, from, to, known) {
            Ok(own) => {
                // The core counts from 1 again after 2^32 pictures; then nothing from before is believed.
                match serial.checked_sub(own) {
                    Some(ahead) if ahead == self.ahead || self.unknown + 1 == serial => self.ahead = ahead,
                    ahead => {
                        self.ahead = ahead.unwrap_or(0);
                        self.unknown = serial - u32::from(ahead.is_some());
                    }
                }
                Ok(serial)
            }
            Err(e) => {
                self.unknown = serial;
                Err(e)
            }
        }
    }

    /// Modes Metal4 and Hybrid: reads the whole packet, fills `own` (the buffers of [`program`]) and gives the steps. Reads no samples.
    /// After an error nothing is to be run, and the picture before stays the reference.
    /// With `chroma_on_cpu`, [`Decoder::chroma`] must follow before the next packet.
    pub fn plan(&mut self, packet: &[u8], key: bool, chroma_on_cpu: bool, own: &mut [&mut [u8]], steps: &mut Vec<Step>) -> Result<Planned, Error> {
        steps.clear();
        self.waiting = None;
        // Whatever comes, `bink_core` does not see this picture.
        let serial = self.next_serial();
        self.unknown = serial;
        let chroma_unknown = std::mem::replace(&mut self.chroma_unknown, serial);
        let (flags, slices) = syntax::head(&self.layout, packet)?;
        let l = &self.layout;
        let constant = flags.constant_alpha().filter(|_| self.setup.alpha);
        let planes: Vec<usize> = (0..5).filter(|&p| self.exists[p] && !(p == 3 && constant.is_some())).collect();

        let [data, words, dcs, _averages, index, levels, lists, vectors, marks] = own else { return Err(Error::Plane) };
        let (data, words, dcs, index) = (cast::<PlaneRoom>(data)?, cast::<u16>(words)?, cast::<i16>(dcs)?, cast::<u32>(index)?);
        let (levels, lists, vectors) = (cast::<u32>(levels)?, cast::<u32>(lists)?, cast::<[syntax::Vector; 4]>(vectors)?);
        let (r, mbs) = (&self.rooms, l.mb_cols * l.mb_rows);
        if data.len() < 5
            || words.len() < r.words
            || dcs.len().min(index.len()) < r.blocks
            || levels.len() < r.levels
            || lists.len() < LISTS * mbs
            || vectors.len() < mbs
            || marks.len() < r.marks_down + 4 * l.mb_rows
        {
            return Err(Error::Plane);
        }

        let mut records: [Records; 5] = std::array::from_fn(|_| Records { words: &mut [], dcs: &mut [], index: &mut [] });
        let (mut words, mut dcs, mut index) = (&mut words[..], &mut dcs[..], &mut index[..]);
        for p in (0..5).filter(|&p| self.exists[p]) {
            let room = r.planes[p];
            let (a, rest) = std::mem::take(&mut words).split_at_mut(up(room.words_len));
            words = rest;
            let (b, rest) = std::mem::take(&mut dcs).split_at_mut(up(room.blocks_len));
            dcs = rest;
            let (c, rest) = std::mem::take(&mut index).split_at_mut(up(room.blocks_len));
            index = rest;
            records[p] = Records { words: &mut a[..room.words_len], dcs: &mut b[..room.blocks_len], index: &mut c[..room.blocks_len] };
        }
        if chroma_on_cpu {
            for (p, k) in [1, 2].into_iter().zip(&mut self.kept) {
                let room = r.planes[p];
                k.words.resize(room.words_len, 0);
                k.dcs.resize(room.blocks_len, 0);
                k.index.resize(room.blocks_len, 0);
                k.changed.resize(mbs, 0);
                records[p] = Records { words: &mut k.words, dcs: &mut k.dcs, index: &mut k.index };
            }
            self.kept_levels.resize(r.levels / 3, 0);
        }
        let c = usize::from(chroma_on_cpu);
        let packet =
            parts::Packet { flags, key, planes: &planes, slices: &slices, store: [0, c, c, 0, 0], threads: (packet.len() / A_THREAD).clamp(1, MOST_THREADS) };
        let used = match parts::read(&mut self.parts, &packet, &mut self.grid, &mut records, [&mut levels[..r.levels], &mut self.kept_levels])? {
            parts::Read::Done(used) => used,
            parts::Read::Full => return Ok(Planned::OnCpu),
        };

        // ---- Lists and sizes
        let g = &self.grid;
        let mut counts = [0u32; LISTS];
        let mut slice = [[0u32; 4]; 8];
        {
            let mut add = |list: usize, v: u32| {
                lists[list * mbs + counts[list] as usize] = v;
                counts[list] += 1;
                counts[list]
            };
            for (k, &(first, rows)) in l.slices.iter().enumerate() {
                for mb in first * l.mb_cols..(first + rows) * l.mb_cols {
                    let (v, wanted) = (mb as u32, u32::from(!key && g.wanted[mb]) << 31);
                    match g.kinds[mb] {
                        Kind::Skip if wanted == 0 => {
                            add(0, v);
                        }
                        // Still ones too, when their averages are asked for: vectors (0, 0).
                        Kind::Skip | Kind::Motion => {
                            add(1, v | wanted);
                        }
                        Kind::MotionResidual => {
                            add(2, v | wanted);
                        }
                        Kind::Intra => {
                            add(3, v);
                            if g.open[mb] {
                                let n = add(4, v);
                                slice[k][1] += 1;
                                slice[k][0] = n - slice[k][1];
                            }
                        }
                    }
                }
                slice[k][2] = first as u32;
            }
        }
        if !key {
            vectors[..mbs].copy_from_slice(&g.vectors);
        }
        for (to, &from) in marks.iter_mut().zip(&g.marked[0]) {
            *to = u8::from(from);
        }
        for (to, &from) in marks[r.marks_down..].iter_mut().zip(&g.marked[1]) {
            *to = u8::from(from);
        }
        for p in (0..5).filter(|&p| self.exists[p]) {
            let n = 4 >> chroma(p);
            data[p].0 = PlaneData {
                cols: (n * l.mb_cols) as u32,
                rows: (n * l.mb_rows) as u32,
                drawn: (l.drawn_height >> (3 + chroma(p))) as u32,
                mb_cols: l.mb_cols as u32,
                mbs: mbs as u32,
                pitch: self.pitches[p] as u32,
                old_pitch: self.pitches[p] as u32,
                levels: used as u32,
                limit: i32::from(flags.slope_limit()),
                flags: u32::from(flags.vertical_edges()) | u32::from(flags.horizontal_edges()) << 1 | u32::from(flags.signed_limits()) << 2,
                lim_x: 2 * l.drawn_width as i32,
                lim_y: 2 * l.drawn_height as i32,
                copies: counts[0],
                motions: counts[1],
                residuals: counts[2],
                intras: counts[3],
                marks_down: r.marks_down as u32,
                value: u32::from(constant.unwrap_or(0)),
                slices: l.slices.len() as u32,
                spare: 0,
                slice,
            };
        }

        // ---- Steps
        let here: Vec<usize> = planes.iter().copied().filter(|&p| !(chroma_on_cpu && chroma(p) == 1)).collect();
        let mut group = |kernel: usize, planes: &mut dyn Iterator<Item = usize>, old: bool, threads: [usize; 3], groups: &dyn Fn(usize) -> [usize; 3]| {
            let mut wait = !steps.is_empty();
            for p in planes {
                let room = r.planes[p];
                let own = |i: usize, at: usize| At(Place::Own(i), at);
                let mut buffers = vec![
                    own(PLANES, p * PLANE_ROOM),
                    own(WORDS, 2 * room.words),
                    own(DCS, 2 * room.blocks),
                    own(AVERAGES, 2 * room.blocks),
                    own(INDEX, 4 * room.blocks),
                    own(LEVELS, 0),
                    own(MACROBLOCKS, 0),
                    own(VECTORS, 0),
                    own(MARKS, 0),
                ];
                // A key frame has no picture before it.
                buffers.push(if old { At(Place::Old(p), 0) } else { At(Place::New(p), 0) });
                buffers.push(At(Place::New(p), 0));
                steps.push(Step {
                    kernel: kernel + if kernel == FILL { 0 } else { chroma(p) },
                    buffers,
                    threadgroup_memory: vec![],
                    groups: Groups::Fixed(groups(p)),
                    threads_per_group: threads,
                    after_earlier: std::mem::take(&mut wait),
                });
            }
        };
        let blocks = |count: u32| move |p: usize| [(count as usize * (16 >> (2 * chroma(p)))).div_ceil(GROUP), 1, 1];
        let line = [GROUP, 1, 1];
        let filtered = !flags.wide_dc() && (flags.vertical_edges() || flags.horizontal_edges());
        let mut together: Vec<Step> = vec![];
        // These do not wait for each other.
        if constant.is_some() {
            group(FILL, &mut std::iter::once(3), false, [8, 4, 1], &|_| [(2 * l.mb_cols).div_ceil(8), l.drawn_height.div_ceil(4), 1]);
        }
        if counts[0] > 0 {
            group(COPY, &mut here.iter().copied(), true, line, &|p| [(counts[0] as usize * (32 >> chroma(p))).div_ceil(GROUP), 1, 1]);
        }
        if counts[1] > 0 {
            group(MOTION, &mut here.iter().copied(), true, line, &blocks(counts[1]));
        }
        if counts[2] > 0 {
            group(if filtered { RESIDUAL_FILTERED } else { RESIDUAL }, &mut here.iter().copied(), true, line, &blocks(counts[2]));
        }
        let solving = counts[4] > 0;
        if solving {
            group(SOLVE, &mut here.iter().copied(), false, [1, 1, 1], &|_| [l.slices.len(), 1, 1]);
        }
        if counts[3] > 0 {
            group(INTRA, &mut here.iter().copied(), false, line, &blocks(counts[3]));
        }
        let grid = |p: usize| [(4 * l.mb_cols >> chroma(p)).div_ceil(8), (l.drawn_height >> (3 + chroma(p))).div_ceil(4), 1];
        for (allowed, kernel) in [(flags.vertical_edges(), ACROSS), (flags.horizontal_edges(), DOWN)] {
            if allowed {
                group(kernel, &mut here.iter().copied().filter(|&p| p < 3), false, [8, 4, 1], &grid);
            }
        }
        together.append(steps);
        // `group` puts a barrier before each group; it is needed only before those that read what others wrote.
        for s in &mut together {
            let free = s.kernel < SOLVE || s.kernel == FILL || (s.kernel == INTRA || s.kernel == INTRA + 1) && !solving;
            s.after_earlier &= !free;
        }
        *steps = together;
        if chroma_on_cpu {
            self.waiting = Some((flags, key, chroma_unknown));
        }
        Ok(Planned::Steps(serial))
    }

    /// Hybrid: draws both chroma planes of the packet that [`Decoder::plan`] read last. `from` must be finished; the GPU may be at work on the
    /// other planes. Planes 0, 3 and 4 of the views are not looked at. `held`: the serial of the picture that `to` holds, from any of the
    /// ways, if nothing else was written there since; its unchanged blocks are then left alone. `None` is always right.
    pub fn chroma(&mut self, from: Views, to: ViewsMut, held: Option<u32>) -> Result<(), Error> {
        let Some((flags, key, unknown)) = self.waiting.take() else { return Ok(()) };
        let l = &self.layout;
        let [_, a, b, ..] = to.planes;
        let fits = |p: usize, len: usize, pitch: usize| pitch >= l.columns(p) && len >= pitch * (l.rows(p) - 1) + l.columns(p);
        if [(1, a.len()), (2, b.len())].iter().any(|&(p, n)| !fits(p, n, to.pitch[p]) || !(key || fits(p, from.planes[p].len(), from.pitch[p]))) {
            return Err(Error::Plane);
        }
        let levels = &self.kept_levels[..];
        // `changed` speaks about a picture when all after it were drawn here.
        let serial = self.serial;
        let held = held.filter(|&h| h >= unknown && h < serial);
        let [ka, kb] = &mut self.kept;
        let planes = [(1, a, ka), (2, b, kb)].map(|(p, to_plane, k)| {
            Mutex::new(colour::Plane {
                to: to_plane,
                pitch: to.pitch[p],
                from: from.planes[p],
                from_pitch: from.pitch[p],
                words: &mut k.words,
                dcs: &k.dcs,
                index: &k.index,
                levels,
                changed: &mut k.changed,
                serial,
                held,
            })
        });
        let draw = |i: usize| colour::draw(l, flags, key, &self.grid, &mut planes[i].lock().unwrap_or_else(|e| e.into_inner()));
        if self.grid.kinds.len() >= LARGE {
            parts::at_once(2, draw)
        } else {
            (0..2).for_each(draw)
        }
        self.chroma_unknown = unknown;
        Ok(())
    }
}

#[repr(C, align(256))]
#[derive(Clone, Copy)]
struct PlaneRoom(PlaneData);

/// Marks the types that any bytes are a value of.
///
/// # Safety
/// Every pattern of bits must be allowed, and padding must not matter.
unsafe trait Plain: Copy {}
unsafe impl Plain for u16 {}
unsafe impl Plain for i16 {}
unsafe impl Plain for u32 {}
unsafe impl Plain for [syntax::Vector; 4] {}
unsafe impl Plain for PlaneRoom {}

/// The bytes of a shared buffer as values. An error when the buffer does not start at a fitting address.
fn cast<T: Plain>(b: &mut [u8]) -> Result<&mut [T], Error> {
    // SAFETY: `Plain` says that all bytes are fine.
    let (before, values, _) = unsafe { b.align_to_mut::<T>() };
    if before.is_empty() {
        Ok(values)
    } else {
        Err(Error::Plane)
    }
}

/// 1 for the chroma planes, which have half the size, else 0.
pub fn chroma_shift(plane: usize) -> usize {
    chroma(plane)
}

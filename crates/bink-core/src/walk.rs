// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The order of work: one walk over the macroblock rows that reads, predicts, transforms and writes, with the smoothing one block row
//! behind it.
//!
//! The lag has two reasons. A slope needs the DC values of the row below. And the lowest block row of a macroblock row stays unfiltered until
//! the next one is read, so that an intra block can take the averages of its neighbours (03, 3.4) from the picture.
use crate::bits::{Bits, Tail};
use crate::clock;
use crate::lanes::Lanes;
use crate::motion::{self, Around};
use crate::pool::Pool;
use crate::smooth::{self, ALL, FLAT, INTRA};
use crate::syntax::{self, FrameFlags, KINDS_AT_ROW_START, Kind, Pattern, Reading, Vector};
use crate::transform;
use crate::{Error, Layout, Setup, Views, ViewsMut, chroma};

/// Block i of a plane of a macroblock: column and row (02, 2.3).
pub(crate) const PLACES: [(usize, usize); 16] = [
    (0, 0),
    (1, 0),
    (0, 1),
    (1, 1),
    (2, 0),
    (3, 0),
    (2, 1),
    (3, 1),
    (0, 2),
    (1, 2),
    (0, 3),
    (1, 3),
    (2, 2),
    (3, 2),
    (2, 3),
    (3, 3),
];

pub struct Decoder {
    setup: Setup,
    layout: Layout,
    /// A word a block (see `smooth`), with a border of zeros all around.
    words: [Vec<u16>; 5],
    kinds: Vec<Kind>,
    /// A vector a quarter, with a row of zeros above and four columns on both sides.
    vectors: Vec<Vector>,
    /// The two quantisers of each macroblock: intra, residual.
    quantisers: Vec<[i8; 2]>,
    /// The serial of the last picture in which a sample of the macroblock changed.
    changed: Vec<u32>,
    /// A bit a quarter, a row of words for each row of quarters: the edge to the left, or above, lies between two different vectors.
    left_edges: Vec<u64>,
    top_edges: Vec<u64>,
    /// A bit a quarter, for each macroblock row: intra.
    intra: Vec<u64>,
    intra_rows: Vec<bool>,
    /// Edges at 8 i that are not filtered: across x, across y.
    marked: [Vec<bool>; 2],
    serial: u32,
    /// Pictures before this one are not described by `changed`.
    oldest: u32,
    /// The alpha plane is this constant since this picture.
    constant: Option<(u8, u32)>,
    /// Where a slice goes on when its string comes near the end of the packet; one each.
    tails: Vec<Tail>,
    pool: Option<Pool>,
}

/// One plane of the frame in work. Pointers are to the first sample or block.
#[derive(Clone, Copy)]
struct Plane {
    to: *mut u8,
    pitch: isize,
    from: *const u8,
    from_pitch: isize,
    words: *mut u16,
    /// Words from one block row to the next.
    row: isize,
    /// Alpha and HDR have slopes but no edge filter (06, 6.5).
    edges: bool,
    /// Blocks a side in a macroblock: 4, or 2 for chroma.
    n: usize,
    /// 1 for chroma.
    c: usize,
    cols: usize,
    /// Block rows that are drawn.
    drawn: usize,
}
// SAFETY: samples and words are shared between slices as `Table` says.
unsafe impl Sync for Plane {}
impl Plane {
    #[inline(always)]
    fn at(&self, x: usize, y: usize) -> *mut u8 {
        self.to.wrapping_offset(8 * y as isize * self.pitch + 8 * x as isize)
    }
    #[inline(always)]
    fn word(&self, x: usize, y: usize) -> *mut u16 {
        self.words.wrapping_offset(y as isize * self.row + x as isize)
    }
}

/// Numbers that the slices share. Each slice writes only those of its own rows, and reads others only of rows above in its own slice, so
/// threads never meet; what goes over the border of two slices is done after them.
struct Table<T> {
    first: *mut T,
    len: usize,
}
// SAFETY: see above.
unsafe impl<T: Send> Sync for Table<T> {}
impl<T: Copy> Table<T> {
    fn new(v: &mut [T]) -> Table<T> {
        Table { first: v.as_mut_ptr(), len: v.len() }
    }
    #[inline(always)]
    fn put(&self, i: usize, v: T) {
        assert!(i < self.len);
        // SAFETY: inside; nobody else has this one now.
        unsafe { self.first.add(i).write(v) }
    }
    /// The one entry, to be changed.
    ///
    /// # Safety
    /// Only one caller at a time for each `i`.
    #[allow(clippy::mut_from_ref)]
    unsafe fn own(&self, i: usize) -> &mut T {
        assert!(i < self.len);
        unsafe { &mut *self.first.add(i) }
    }
    #[inline(always)]
    fn as_ptr(&self) -> *const T {
        self.first
    }
}
impl<T> std::ops::Index<usize> for Table<T> {
    type Output = T;
    #[inline(always)]
    fn index(&self, i: usize) -> &T {
        assert!(i < self.len);
        // SAFETY: inside; nobody writes this one now.
        unsafe { &*self.first.add(i) }
    }
}

struct Frame<'a> {
    planes: [Plane; 5],
    count: usize,
    /// The alpha plane while it is constant and so not among the others: its words must follow the kinds all the same.
    resting: Option<Plane>,
    flags: FrameFlags,
    key: bool,
    serial: u32,
    /// The picture that the target holds, when `changed` can speak about it.
    held: Option<u32>,
    cols: usize,
    rows: usize,
    size: (i32, i32),
    kinds: Table<Kind>,
    vectors: Table<Vector>,
    quantisers: Table<[i8; 2]>,
    changed: Table<u32>,
    left_edges: Table<u64>,
    top_edges: Table<u64>,
    intra: Table<u64>,
    intra_rows: Table<bool>,
    marked: &'a [Vec<bool>; 2],
    /// `marked` can hold a true.
    lists: bool,
    /// Slices are decoded on several threads: nothing may be touched across their borders before `finish_borders`.
    apart: bool,
    /// First macroblock row and number of rows of each slice.
    starts: &'a [(usize, usize)],
}

impl Decoder {
    pub fn new(setup: Setup) -> Result<Decoder, Error> {
        let layout = Layout::new(&setup)?;
        let (w, h) = (layout.mb_cols, layout.mb_rows);
        let lanes = (2 * w).div_ceil(64);
        Ok(Decoder {
            words: std::array::from_fn(|p| {
                if p < 3 || (p == 3 && setup.alpha) || (p == 4 && setup.hdr) {
                    let n = 4 >> chroma(p);
                    vec![0; (n * w + 2) * (n * h + 2)]
                } else {
                    vec![]
                }
            }),
            kinds: vec![Kind::Skip; w * h],
            vectors: vec![Vector::default(); (2 * w + 8) * (2 * h + 1)],
            quantisers: vec![[16; 2]; w * h],
            changed: vec![0; w * h],
            left_edges: vec![0; lanes * 2 * h],
            top_edges: vec![0; lanes * 2 * h],
            intra: vec![0; lanes * h],
            intra_rows: vec![false; h],
            marked: [vec![false; 4 * w], vec![false; 4 * h]],
            serial: 0,
            oldest: 1,
            constant: None,
            tails: vec![[0; _]; layout.slices.len()],
            pool: None,
            setup,
            layout,
        })
    }
    /// Decodes the slices of a frame side by side on up to `threads` threads, this one included; 1 is the start value. The picture comes sooner;
    /// the work gets a little more, not less.
    pub fn set_threads(&mut self, threads: usize) {
        let helpers = threads.min(self.layout.slices.len()).saturating_sub(1);
        if self.pool.as_ref().map_or(0, Pool::helpers) != helpers {
            self.pool = (helpers > 0).then(|| Pool::new(helpers));
        }
    }
    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    /// Decodes one packet into `to`. `from` is the picture of the packet before (for a key frame it may be empty).
    ///
    /// `held`: the serial that this function returned when it last wrote into the buffer `to`, if nothing else was written there since.
    /// Macroblocks that did not change from that picture to this one are then not touched. `None` is always right.
    ///
    /// After an error the target holds an unfinished picture; decoding can go on with any packet.
    pub fn decode(&mut self, packet: &[u8], key: bool, from: Views, to: ViewsMut, held: Option<u32>) -> Result<u32, Error> {
        let (flags, slices) = syntax::head(&self.layout, packet)?;
        let l = &self.layout;
        let exists = [true, true, true, self.setup.alpha, self.setup.hdr];
        for p in (0..5).filter(|&p| exists[p]) {
            let fits = |len: usize, pitch: usize| pitch >= l.columns(p) && pitch % 16 == 0 && len >= pitch * (l.rows(p) - 1) + l.columns(p);
            if !fits(to.planes[p].len(), to.pitch[p]) || !(key && from.planes[p].is_empty() || fits(from.planes[p].len(), from.pitch[p])) {
                return Err(Error::Plane);
            }
        }
        if self.serial == u32::MAX {
            self.changed.fill(0);
            (self.serial, self.oldest, self.constant) = (0, 1, None);
        }
        self.serial += 1;
        let serial = self.serial;
        let held = held.filter(|&s| s >= self.oldest && s < serial);

        // Planes in the order in which their data stand in the stream.
        let ViewsMut { planes: mut targets, pitch } = to;
        let all: [Plane; 5] = std::array::from_fn(|p| {
            let c = chroma(p);
            let n = 4 >> c;
            let row = n * l.mb_cols + 2;
            Plane {
                to: targets[p].as_mut_ptr(),
                pitch: pitch[p] as isize,
                from: from.planes[p].as_ptr(),
                from_pitch: from.pitch[p] as isize,
                words: self.words[p].as_mut_ptr().wrapping_add(row + 1),
                row: row as isize,
                edges: p < 3,
                n,
                c,
                cols: n * l.mb_cols,
                drawn: l.drawn_height >> (3 + c),
            }
        });
        let (mut planes, mut count) = (all, 0);
        let constant = flags.constant_alpha().filter(|_| self.setup.alpha);
        for p in (0..5).filter(|&p| exists[p] && !(p == 3 && constant.is_some())) {
            planes[count] = all[p];
            count += 1;
        }
        match constant {
            None => self.constant = None,
            Some(v) => {
                if self.constant.is_none_or(|(old, _)| old != v) {
                    self.constant = Some((v, serial));
                }
                let since = self.constant.map_or(serial, |c| c.1);
                if held.is_none_or(|s| s < since) {
                    targets[3].chunks_mut(pitch[3]).take(l.drawn_height).for_each(|r| r[..l.drawn_width].fill(v));
                }
                self.oldest = self.oldest.max(since);
            }
        }

        self.marked.iter_mut().for_each(|m| m.fill(false));
        // The lists stand before the first slice's macroblocks, which begin at any bit after them.
        let mut lists_end = 0;
        if flags.edge_lists() {
            let mut b = Bits::new(slices[0], &mut self.tails[0]);
            b.room()?;
            if flags.horizontal_edges() {
                syntax::edge_list(&mut b, &mut self.marked[1][1..l.drawn_height / 8]);
            }
            b.room()?;
            if flags.vertical_edges() {
                syntax::edge_list(&mut b, &mut self.marked[0][1..l.drawn_width / 8]);
            }
            lists_end = b.used();
        }

        let pool = self.pool.as_ref().filter(|_| l.slices.iter().filter(|s| s.1 > 0).count() > 1);
        let f = Frame {
            planes,
            count,
            resting: constant.map(|_| all[3]),
            flags,
            key,
            serial,
            held,
            cols: l.mb_cols,
            rows: l.mb_rows,
            size: (l.drawn_width as i32, l.drawn_height as i32),
            kinds: Table::new(&mut self.kinds),
            vectors: Table::new(&mut self.vectors),
            quantisers: Table::new(&mut self.quantisers),
            changed: Table::new(&mut self.changed),
            left_edges: Table::new(&mut self.left_edges),
            top_edges: Table::new(&mut self.top_edges),
            intra: Table::new(&mut self.intra),
            intra_rows: Table::new(&mut self.intra_rows),
            marked: &self.marked,
            lists: flags.edge_lists(),
            apart: pool.is_some(),
            starts: &l.slices,
        };
        let tails = Table::new(&mut self.tails[..]);
        let slice = |k: usize| -> Result<(), Error> {
            let (first, rows) = l.slices[k];
            if rows == 0 {
                return Ok(());
            }
            // SAFETY: one tail for each slice.
            let mut b = Bits::new(slices[k], unsafe { tails.own(k) });
            if k == 0 && lists_end > 0 {
                b.skip(lists_end)?;
            }
            clock::lap(0);
            for r in first..first + rows {
                // SAFETY: plane sizes were checked above; all positions below come from the grid or from limited vectors.
                unsafe {
                    if key { f.row::<true>(&mut b, r, r == first)? } else { f.row::<false>(&mut b, r, r == first)? }
                    f.finish(r, r == first);
                }
            }
            b.room()
        };
        let result = match pool {
            None => (0..l.slices.len()).try_for_each(slice),
            Some(pool) => {
                let error = std::sync::Mutex::new(None);
                pool.run(l.slices.len(), &|k| {
                    if let Err(e) = slice(k) {
                        // The first slice with an error counts, whichever thread is first.
                        let mut error = error.lock().unwrap();
                        if error.is_none_or(|(other, _)| k < other) {
                            *error = Some((k, e));
                        }
                    }
                });
                let error = error.into_inner().unwrap();
                if error.is_none() {
                    // SAFETY: as above; the threads are done.
                    unsafe { f.finish_borders() };
                }
                error.map_or(Ok(()), |e| Err(e.1))
            }
        };
        if let Err(e) = result {
            self.oldest = serial + 1;
            self.constant = None;
            return Err(e);
        }
        Ok(serial)
    }
}

impl Frame<'_> {
    #[inline(always)]
    fn planes(&self) -> std::slice::Iter<'_, Plane> {
        self.planes[..self.count].iter()
    }
    /// Index of a quarter's vector.
    #[inline(always)]
    fn quarter(&self, x: usize, y: usize) -> usize {
        (y + 1) * (2 * self.cols + 8) + 4 + x
    }

    unsafe fn row<const KEY: bool>(&self, b: &mut Bits, r: usize, first: bool) -> Result<(), Error> {
        let mut list = KINDS_AT_ROW_START;
        // The last pattern sent in this row: intra, residual; by plane (02, 2.2).
        let mut seen = [[Pattern::default(); 5]; 2];
        let mut any_intra = false;
        // Macroblocks to be copied: first and one past the last.
        let mut still = (0, 0);
        let mut m = 0;
        while m < self.cols {
            b.room()?;
            b.fill();
            let mut kind = Kind::Intra;
            if !KEY {
                if list[0] == Kind::Skip && b.acc & 1 == 1 {
                    // Skip is in front: each further one is a single 1.
                    let n = (b.count(true, 56) as usize).min(self.cols - m);
                    clock::add(2, n);
                    b.drop(n as u32);
                    for m in m..m + n {
                        unsafe { self.skip(r, m, first, &mut still) };
                    }
                    m += n;
                    continue;
                }
                kind = syntax::kind(b, &mut list);
            }
            clock::add(kind as usize, 1);
            if kind == Kind::Skip {
                unsafe { self.skip(r, m, first, &mut still) };
                m += 1;
                continue;
            }
            let here = r * self.cols + m;
            let mut q = self.predicted_quantisers(r, m, first);
            unsafe { self.set_kind(r, m, kind) };
            if kind == Kind::Intra {
                any_intra = true;
                self.changed.put(here, self.serial);
                if !KEY {
                    unsafe { self.copy_still(r, &mut still) };
                    let v = motion::vectors(&self.around(r, m, first), false, &[Vector::default(); 4]);
                    self.set_vectors(r, m, &v);
                }
                q[0] = syntax::quantiser(b, q[0])?;
                self.quantisers.put(here, q);
                clock::lap(clock::HEADS);
                for i in 0..self.count {
                    unsafe { self.intra_plane::<KEY>(b, i, r, m, first, q[0], &mut seen[0][i])? };
                }
            } else {
                let (one, d) = syntax::vectors(b)?;
                let v = if !first && m > 0 {
                    let at = self.quarter(2 * m, 2 * r);
                    unsafe { motion::vectors_inside(self.vectors.as_ptr().add(at), 2 * self.cols + 8, one, &d) }
                } else {
                    motion::vectors(&self.around(r, m, first), one, &d)
                };
                self.set_vectors(r, m, &v);
                let residual = kind == Kind::MotionResidual;
                if !residual && v == [Vector::default(); 4] {
                    unsafe { self.add_still(r, m, &mut still) };
                } else {
                    self.changed.put(here, self.serial);
                    clock::lap(clock::HEADS);
                    unsafe { self.predict(r, m, &v) };
                }
                if residual {
                    q[1] = syntax::quantiser(b, q[1])?;
                    unsafe { self.residual_plane(b, 0, r, m, q[1], &mut seen[1][0])? };
                    b.room()?;
                    b.fill();
                    if b.flag() {
                        for i in 1..3 {
                            unsafe { self.residual_plane(b, i, r, m, q[1], &mut seen[1][i])? };
                        }
                    } else {
                        (seen[1][1], seen[1][2]) = Default::default();
                    }
                    for i in 3..self.count {
                        unsafe { self.residual_plane(b, i, r, m, q[1], &mut seen[1][i])? };
                    }
                }
                self.quantisers.put(here, q);
            }
            m += 1;
        }
        clock::lap(clock::HEADS);
        self.intra_rows.put(r, any_intra);
        if !KEY {
            unsafe { self.copy_still(r, &mut still) };
            unsafe { self.motion_edges(r, any_intra, 2 * r + usize::from(first && self.apart)) };
            clock::lap(clock::EDGES);
        }
        Ok(())
    }

    #[inline(always)]
    unsafe fn skip(&self, r: usize, m: usize, first: bool, still: &mut (usize, usize)) {
        self.quantisers.put(r * self.cols + m, self.predicted_quantisers(r, m, first));
        self.set_vectors(r, m, &[Vector::default(); 4]);
        unsafe {
            self.set_kind(r, m, Kind::Skip);
            self.add_still(r, m, still);
        }
    }
    /// The macroblock equals the one before. It is copied later in one run with its neighbours, or not at all when the target already
    /// holds the same samples.
    #[inline(always)]
    unsafe fn add_still(&self, r: usize, m: usize, still: &mut (usize, usize)) {
        if self.held.is_some_and(|s| self.changed[r * self.cols + m] <= s) {
            clock::add(5, 1);
            return;
        }
        if still.1 != m {
            unsafe { self.copy_still(r, still) };
            still.0 = m;
        }
        still.1 = m + 1;
    }
    unsafe fn copy_still(&self, r: usize, still: &mut (usize, usize)) {
        let (from, to) = std::mem::take(still);
        if from == to {
            return;
        }
        clock::lap(clock::HEADS);
        clock::add(4, to - from);
        for p in self.planes() {
            let side = 32 >> p.c;
            let rows = side.min(8 * p.drawn - side * r) as isize;
            unsafe {
                let source = p.from.offset((side * r) as isize * p.from_pitch).add(side * from);
                motion::copy(source, p.from_pitch, p.at(p.n * from, p.n * r), p.pitch, side * (to - from), rows);
            }
        }
        clock::lap(clock::COPY);
    }

    /// (02, 2.1)
    #[inline(always)]
    fn predicted_quantisers(&self, r: usize, m: usize, first: bool) -> [i8; 2] {
        let at = r * self.cols + m;
        let q = &self.quantisers;
        match (first, m) {
            (true, 0) => [16; 2],
            (true, _) => q[at - 1],
            (false, 0) => q[at - self.cols],
            _ => {
                let (l, a, c) = (q[at - 1], q[at - self.cols], q[at - self.cols - 1]);
                if l == a {
                    return l;
                }
                let median = |i: usize| l[i].min(a[i]).max(l[i].max(a[i]).min(c[i]));
                [median(0), median(1)]
            }
        }
    }
    /// Keeps the kind, and takes back the words of an intra block that was here.
    #[inline(always)]
    unsafe fn set_kind(&self, r: usize, m: usize, kind: Kind) {
        let old = self.kinds[r * self.cols + m];
        self.kinds.put(r * self.cols + m, kind);
        if old == Kind::Intra && kind != Kind::Intra {
            for p in self.planes().chain(&self.resting) {
                for y in 0..p.n {
                    unsafe { std::slice::from_raw_parts_mut(p.word(p.n * m, p.n * r + y), p.n).fill(0) };
                }
            }
        }
    }
    #[inline(always)]
    fn set_vectors(&self, r: usize, m: usize, v: &[Vector; 4]) {
        let (a, b) = (self.quarter(2 * m, 2 * r), self.quarter(2 * m, 2 * r + 1));
        (self.vectors.put(a, v[0]), self.vectors.put(a + 1, v[1]));
        (self.vectors.put(b, v[2]), self.vectors.put(b + 1, v[3]));
    }
    #[inline(always)]
    fn around(&self, r: usize, m: usize, first: bool) -> Around {
        let of = |r: usize, m: usize| {
            let (a, b) = (self.quarter(2 * m, 2 * r), self.quarter(2 * m, 2 * r + 1));
            [self.vectors[a], self.vectors[a + 1], self.vectors[b], self.vectors[b + 1]]
        };
        Around {
            above: (!first).then(|| of(r - 1, m)),
            left: (m > 0).then(|| of(r, m - 1)),
            corner: if !first && m > 0 { of(r - 1, m - 1)[3] } else { Vector::default() },
        }
    }

    /// Draws the prediction of a macroblock in all planes (04, 4.3 to 4.5), also in the undrawn half of the last row, where the averages of
    /// 03, 3.5 are taken from it.
    unsafe fn predict(&self, r: usize, m: usize, v: &[Vector; 4]) {
        // How far a vector may go in any direction from here without coming near a side, for both rules of 04, 4.3.
        let (x, y, w, h) = (64 * m as i32, 64 * r as i32, 2 * self.size.0, 2 * self.size.1);
        let room = (x - 5).min(w - 71 - x).min(y - 5).min(h - 71 - y);
        let (at, whole): ([(i32, i32); 4], bool);
        if motion::longest(v) <= room {
            at = std::array::from_fn(|i| (x + 32 * (i as i32 & 1) + i32::from(v[i].x), y + 32 * (i as i32 >> 1) + i32::from(v[i].y)));
            whole = v[0] == v[1] && v[0] == v[2] && v[0] == v[3];
        } else {
            at = std::array::from_fn(|i| {
                let place = |v: i16, corner: i32, half: usize| i32::from(v) + corner + 32 * half as i32;
                (motion::limit(place(v[i].x, x, i & 1), self.size.0, self.flags), motion::limit(place(v[i].y, y, i >> 1), self.size.1, self.flags))
            });
            whole = (1..4).all(|i| at[i] == (at[0].0 + 32 * (i as i32 & 1), at[0].1 + 32 * (i as i32 >> 1)));
        }
        let [p, first, second, ..] = &self.planes;
        // The next macroblock most often looks to the right of this one.
        let ahead = p.from.wrapping_offset((at[0].1 >> 1) as isize * p.from_pitch + (at[0].0 >> 1) as isize + 32);
        (0..36).for_each(|y| motion::prefetch(ahead.wrapping_offset(y * p.from_pitch)));
        clock::add(if whole { 6 } else { 7 }, 1);
        let quarters = &at[..if whole { 1 } else { 4 }];
        for &(x, y) in quarters {
            let n = if whole { 4 } else { 1 };
            clock::add(8 + (x & 1) as usize + 2 * (y & 1) as usize, n);
            clock::add(12 + usize::from((x | y) & 3 != 0), n);
        }
        for p in std::iter::once(p).chain(&self.planes[3..self.count.max(3)]) {
            for (i, &(x, y)) in quarters.iter().enumerate() {
                unsafe { motion::luma(p.from, p.from_pitch, x, y, p.at(4 * m + (i & 1) * 2, 4 * r + (i >> 1) * 2), p.pitch, if whole { 32 } else { 16 }) };
            }
        }
        clock::lap(clock::LUMA);
        for (i, &(x, y)) in quarters.iter().enumerate() {
            // The same filter for both planes.
            let filter = motion::chroma(x, y, whole);
            for p in [first, second] {
                let from = p.from.wrapping_offset((y >> 2) as isize * p.from_pitch + (x >> 2) as isize);
                unsafe { filter(from, p.from_pitch, p.at(2 * m + (i & 1), 2 * r + (i >> 1)), p.pitch) };
            }
        }
        clock::lap(clock::CHROMA);
    }

    /// The DC of a block that is already decoded, or the average of its samples when it is not intra (03, 3.3).
    unsafe fn dc_of(&self, p: &Plane, x: usize, mut y: usize) -> i32 {
        let (m, r) = (x / p.n, y / p.n);
        let kind = self.kinds[r * self.cols + m];
        if kind == Kind::Intra {
            return i32::from(unsafe { *p.word(x, y) } & 0x1fff);
        }
        if y >= p.drawn && (kind == Kind::Skip || (kind == Kind::Motion && self.around(r, m + 1, true).left == Some([Vector::default(); 4]))) {
            // A still macroblock is not drawn there: the upper half stands for it (03, 3.5).
            y -= p.n / 2;
        }
        unsafe { transform::average(p.at(x, y), p.pitch) }
    }

    #[inline(always)]
    unsafe fn intra_plane<const KEY: bool>(&self, b: &mut Bits, i: usize, r: usize, m: usize, first: bool, q: i8, seen: &mut Pattern) -> Result<(), Error> {
        if self.planes[i].n == 4 {
            unsafe { self.intra_blocks::<KEY, 4>(b, i, r, m, first, q, seen) }
        } else {
            unsafe { self.intra_blocks::<KEY, 2>(b, i, r, m, first, q, seen) }
        }
    }
    unsafe fn intra_blocks<const KEY: bool, const N: usize>(
        &self, b: &mut Bits, i: usize, r: usize, m: usize, first: bool, q: i8, seen: &mut Pattern,
    ) -> Result<(), Error> {
        let p = &self.planes[i];
        b.room()?;
        *seen = if N == 4 { syntax::pattern16(b, *seen, self.flags.wide_dc()) } else { syntax::pattern4(b, *seen) };
        let mut d = [0; 16];
        syntax::dc_differences::<N>(b, q, &mut d);
        // Known values around: row and column 0 are the neighbours.
        let mut g = [[0; 5]; 5];
        let (x0, y0) = (N * m, N * r);
        let known = |x: usize, y: usize| unsafe { if KEY { i32::from(*p.word(x, y) & 0x1fff) } else { self.dc_of(p, x, y) } };
        if !first {
            (0..N).for_each(|x| g[0][x + 1] = known(x0 + x, y0 - 1));
        }
        if m > 0 {
            (0..N).for_each(|y| g[y + 1][0] = known(x0 - 1, y0 + y));
            if !first {
                g[0][0] = known(x0 - 1, y0 - 1);
            }
        }
        let dc = match (!first, m > 0) {
            (true, true) => dc_values::<N, true, true>(&mut g, &d, (0, 2047), 1024),
            (true, false) => dc_values::<N, true, false>(&mut g, &d, (0, 2047), 1024),
            (false, true) => dc_values::<N, false, true>(&mut g, &d, (0, 2047), 1024),
            (false, false) => dc_values::<N, false, false>(&mut g, &d, (0, 2047), 1024),
        };
        // Flat until levels come. A block without levels is drawn by its slope.
        for y in 0..N {
            for x in 0..N {
                unsafe { *p.word(x0 + x, y0 + y) = FLAT | g[y + 1][x + 1] as u16 };
            }
        }
        clock::lap(clock::BITS);
        let reading = Reading::new(*seen, p.c, q);
        let mut c = std::mem::MaybeUninit::<Block>::uninit();
        let mut coded = seen.coded;
        while coded != 0 {
            let i = coded.trailing_zeros() as usize & 15;
            let (x, y) = PLACES[i];
            coded &= coded - 1;
            b.room()?;
            let (levels, last) = syntax::coefficients(b, &reading, unsafe { &mut *c.as_mut_ptr().cast() });
            clock::add(14, 1);
            clock::add(15, levels as usize);
            clock::add(18, usize::from(last <= transform::CORNER_4));
            clock::lap(clock::BITS);
            if levels > 0 {
                let dc = i32::from(dc[i]);
                unsafe { *p.word(x0 + x, y0 + y) = INTRA | smooth::class(levels) << 13 | dc as u16 };
                if y0 + y < p.drawn {
                    // SAFETY: the reader has written the whole block.
                    let c = unsafe { c.assume_init_mut() };
                    c.0[0] = (8 * dc + 32) as i16;
                    unsafe { transform::store(&transform::inverse(&c.0, last), p.at(x0 + x, y0 + y), p.pitch) };
                }
            }
            clock::lap(clock::TRANSFORM);
        }
        Ok(())
    }

    #[inline(always)]
    unsafe fn residual_plane(&self, b: &mut Bits, i: usize, r: usize, m: usize, q: i8, seen: &mut Pattern) -> Result<(), Error> {
        if self.planes[i].n == 4 {
            unsafe { self.residual_blocks::<4>(b, i, r, m, q, seen) }
        } else {
            unsafe { self.residual_blocks::<2>(b, i, r, m, q, seen) }
        }
    }
    unsafe fn residual_blocks<const N: usize>(&self, b: &mut Bits, i: usize, r: usize, m: usize, q: i8, seen: &mut Pattern) -> Result<(), Error> {
        let p = &self.planes[i];
        let wide = self.flags.wide_dc();
        b.room()?;
        *seen = if N == 4 { syntax::pattern16(b, *seen, wide) } else { syntax::pattern4(b, *seen) };
        let mut d = [0; 16];
        let mut dc = [0i16; 16];
        let sent = syntax::dc_differences::<N>(b, q, &mut d);
        if sent {
            let most = if wide { 2047 } else { 1023 };
            dc = dc_values::<N, false, false>(&mut [[0; 5]; 5], &d, (-most, most), 0);
        } else if seen.coded == 0 {
            clock::add(17, 1);
            clock::lap(clock::BITS);
            return Ok(());
        }
        let reading = Reading::new(*seen, 2, q);
        let mut c = std::mem::MaybeUninit::<Block>::uninit();
        let to = |i: usize| p.at(N * m + PLACES[i & 15].0, N * r + PLACES[i & 15].1);
        let mut coded = seen.coded;
        if wide || !(self.flags.vertical_edges() || self.flags.horizontal_edges()) {
            if sent {
                // A coded block adds its own later. When one difference is there most blocks have a value, so a 0 is added like any other.
                let flat = transform::Flat::new(&dc, coded);
                for i in (0..N * N).step_by(if N == 4 { 8 } else { 4 }) {
                    // Blocks 0, 1, 4, 5 stand side by side, below them 2, 3, 6, 7; in a chroma plane 0, 1 and 2, 3.
                    for i in [i, i + 2] {
                        unsafe { flat.add::<N>(i, to(i), p.pitch) };
                        clock::add(16, N / 2);
                    }
                }
                clock::lap(clock::TRANSFORM);
            }
            while coded != 0 {
                let i = coded.trailing_zeros() as usize;
                coded &= coded - 1;
                b.room()?;
                let (_levels, last) = syntax::coefficients(b, &reading, unsafe { &mut *c.as_mut_ptr().cast() });
                clock::add(14, 1);
                clock::add(15, _levels as usize);
                clock::add(18, usize::from(last <= transform::CORNER_4));
                clock::lap(clock::BITS);
                // SAFETY: the reader has written the whole block.
                let c = unsafe { c.assume_init_mut() };
                c.0[0] = 8 * dc[i & 15] + 32;
                unsafe { transform::add(&transform::inverse(&c.0, last), to(i), p.pitch) };
                clock::lap(clock::TRANSFORM);
            }
            return Ok(());
        }
        // The residual is filtered before it is added (06, 6.4), so it needs a square of its own.
        let mut square = Square([0; 1024]);
        let (mut classes, mut by_place) = ([0u8; 16], [0; 16]);
        for (i, &(x, y)) in PLACES[..N * N].iter().enumerate() {
            let mut levels = 0;
            // SAFETY: block (x, y) of the N x N blocks of the square.
            unsafe {
                let at = square.0.as_mut_ptr().add(8 * N * 8 * y + 8 * x);
                if coded >> i & 1 == 1 {
                    b.room()?;
                    let last;
                    (levels, last) = syntax::coefficients(b, &reading, &mut *c.as_mut_ptr().cast());
                    let c = c.assume_init_mut();
                    c.0[0] = 8 * dc[i] + 32;
                    let rows = transform::inverse(&c.0, last);
                    rows.iter().enumerate().for_each(|(k, v)| v.store(at.add(8 * N * k)));
                } else {
                    (0..8).for_each(|k| Lanes::all((dc[i] + 4) >> 3).store(at.add(8 * N * k)));
                }
            }
            classes[4 * y + x] = smooth::class(levels) as u8;
            by_place[4 * y + x] = i32::from(dc[i]);
        }
        smooth::residual(&mut square.0, N, &classes, &by_place, self.flags.vertical_edges(), self.flags.horizontal_edges());
        unsafe { transform::add_square(square.0.as_ptr(), to(0), p.pitch, 8 * N) };
        clock::lap(clock::RESIDUAL);
        Ok(())
    }

    /// Finds the edges between different vectors of a macroblock row and to the row above it (06, 6.5).
    unsafe fn motion_edges(&self, r: usize, any_intra: bool, top_from: usize) {
        let quarters = 2 * self.cols;
        let lanes = quarters.div_ceil(64);
        for lane in 0..lanes {
            let mut bits = 0;
            if any_intra {
                for m in 32 * lane..self.cols.min(32 * lane + 32) {
                    bits |= u64::from(self.kinds[r * self.cols + m] == Kind::Intra) * 3 << (2 * (m & 31));
                }
            }
            self.intra.put(r * lanes + lane, bits);
        }
        for y in 2 * r..2 * r + 2 {
            for lane in 0..lanes {
                let n = (quarters - 64 * lane).min(64);
                let own = self.intra[r * lanes + lane];
                let here = self.quarter(64 * lane, y);
                let v = self.vectors.as_ptr();
                let mut left = 0;
                if self.flags.vertical_edges() {
                    let before = if lane > 0 { self.intra[r * lanes + lane - 1] >> 63 } else { 1 };
                    left = unsafe { motion::apart(v.add(here), v.add(here - 1), n) } & !(own | own << 1 | before);
                }
                let mut rest = left;
                while rest != 0 {
                    let x = 64 * lane + rest.trailing_zeros() as usize;
                    if self.marked[0][2 * x] {
                        left &= !(rest & rest.wrapping_neg());
                    } else {
                        self.changed.put(r * self.cols + x / 2, self.serial);
                        self.changed.put(r * self.cols + (x - 1) / 2, self.serial);
                    }
                    rest &= rest - 1;
                }
                self.left_edges.put(y * lanes + lane, left);
            }
            if y >= top_from {
                unsafe { self.top_motion_edges(y) };
            }
        }
    }
    /// The edges above a row of quarters.
    unsafe fn top_motion_edges(&self, y: usize) {
        let (r, quarters) = (y / 2, 2 * self.cols);
        let lanes = quarters.div_ceil(64);
        for lane in 0..lanes {
            let mut top = 0;
            if self.flags.horizontal_edges() && y > 0 && !self.marked[1][2 * y] {
                let n = (quarters - 64 * lane).min(64);
                let above = if y & 1 == 0 { self.intra[(r - 1) * lanes + lane] } else { 0 };
                let here = unsafe { self.vectors.as_ptr().add(self.quarter(64 * lane, y)) };
                top = unsafe { motion::apart(here, here.sub(2 * self.cols + 8), n) } & !(self.intra[r * lanes + lane] | above);
            }
            let mut rest = top;
            while rest != 0 {
                let x = 64 * lane + rest.trailing_zeros() as usize;
                self.changed.put(r * self.cols + x / 2, self.serial);
                self.changed.put((y - 1) / 2 * self.cols + x / 2, self.serial);
                rest &= rest - 1;
            }
            self.top_edges.put(y * lanes + lane, top);
        }
    }

    /// Everything of part 06 that can be done once macroblock row r is drawn: all block rows but its last. With slices apart, the first row of a
    /// slice leaves out what `finish_borders` does.
    unsafe fn finish(&self, r: usize, first: bool) {
        let wait = self.apart && first && r > 0;
        for p in self.planes() {
            let from = if wait { p.n * r + 1 } else { (p.n * r).saturating_sub(1) };
            let to = if r + 1 == self.rows { p.drawn } else { p.n * (r + 1) - 1 };
            for y in from..to {
                unsafe {
                    self.slopes_and_vertical(p, y);
                    clock::lap(clock::VERTICAL);
                    // The edge above block row 1 of a slice waits for the vertical edges of row 0.
                    if !(self.apart && self.border(p, y - y.min(1))) {
                        self.horizontal(p, y);
                    }
                    clock::lap(clock::HORIZONTAL);
                }
            }
        }
    }
    /// Is this block row the first of a slice other than the first one?
    fn border(&self, p: &Plane, y: usize) -> bool {
        y > 0 && y % p.n == 0 && self.starts.iter().any(|s| s.0 == y / p.n && s.1 > 0)
    }
    /// What slices that were decoded apart have left: around each border the last block row above and the first one below, and the three
    /// edges beside and between them. All vertical edges come before the horizontal ones.
    unsafe fn finish_borders(&self) {
        let borders = || self.starts.iter().filter(|s| s.0 > 0 && s.1 > 0).map(|s| s.0);
        if !self.key {
            borders().for_each(|r| unsafe { self.top_motion_edges(2 * r) });
        }
        for p in self.planes() {
            for y in borders().flat_map(|r| [p.n * r - 1, p.n * r]).filter(|&y| y < p.drawn) {
                unsafe { self.slopes_and_vertical(p, y) };
            }
            // Slices of one row have borders so close that an edge could come twice in a chroma plane.
            let mut done = 0;
            for y in borders().flat_map(|r| [p.n * r - 1, p.n * r, p.n * r + 1]).filter(|&y| y < p.drawn) {
                if y > done {
                    unsafe { self.horizontal(p, y) };
                    done = y;
                }
            }
        }
    }
    /// Runs of macroblocks that are intra in one of two rows: first and one past the last.
    #[inline(always)]
    fn intra_runs(&self, r: usize, other: usize, mut each: impl FnMut(usize, usize)) {
        if self.key {
            return each(0, self.cols);
        }
        let lanes = (2 * self.cols).div_ceil(64);
        for i in 0..lanes {
            let mut bits = self.intra[r * lanes + i] | self.intra[other * lanes + i];
            while bits != 0 {
                let from = bits.trailing_zeros();
                let n = (!(bits >> from)).trailing_zeros().min(64 - from);
                each(32 * i + from as usize / 2, 32 * i + (from + n) as usize / 2);
                bits &= if from + n == 64 { 0 } else { !0 << (from + n) };
            }
        }
    }
    fn lane(&self, edges: &Table<u64>, y: usize, mut each: impl FnMut(usize)) {
        let lanes = (2 * self.cols).div_ceil(64);
        for i in 0..lanes {
            let mut bits = edges[y * lanes + i];
            while bits != 0 {
                each(64 * i + bits.trailing_zeros() as usize);
                bits &= bits - 1;
            }
        }
    }
    unsafe fn slopes_and_vertical(&self, p: &Plane, y: usize) {
        if self.intra_rows[y / p.n] {
            // SAFETY: a row of words has a border on both sides.
            let words = unsafe { std::slice::from_raw_parts(p.word(0, y), p.cols) };
            let limit = self.flags.slope_limit();
            self.intra_runs(y / p.n, y / p.n, |from, to| {
                for (x, &w) in (p.n * from..).zip(&words[p.n * from..p.n * to]) {
                    if w < FLAT {
                        continue;
                    }
                    unsafe { smooth::slope(p.word(x, y), p.row, limit, p.at(x, y), p.pitch) };
                    clock::add(21, 1);
                }
            });
            if p.edges && self.flags.vertical_edges() {
                self.intra_runs(y / p.n, y / p.n, |from, to| {
                    // The edge after the run belongs to it when what follows is not intra.
                    let after = to < self.cols && self.kinds[y / p.n * self.cols + to] != Kind::Intra;
                    for x in (p.n * from).max(1)..p.n * to + usize::from(after) {
                        let mask = smooth::picture_edge(words[x - 1], words[x]);
                        if mask != 0 && !(self.lists && self.marked[0][x << p.c]) {
                            unsafe { smooth::vertical(p.at(x, y), p.pitch, mask) };
                            clock::add(19, 1);
                        }
                    }
                });
            }
        }
        if !self.key && p.edges {
            // A quarter is two luma blocks wide, one chroma block.
            let wide = p.n / 2;
            self.lane(&self.left_edges, y / wide, |x| unsafe {
                smooth::vertical(p.at(x * wide, y), p.pitch, ALL);
                clock::add(19, 1)
            });
        }
    }
    unsafe fn horizontal(&self, p: &Plane, y: usize) {
        if y == 0 || !p.edges || !self.flags.horizontal_edges() || self.marked[1][y << p.c] {
            return;
        }
        if self.intra_rows[y / p.n] || self.intra_rows[(y - 1) / p.n] {
            self.intra_runs(y / p.n, (y - 1) / p.n, |from, to| {
                for x in (p.n * from..p.n * to).step_by(2) {
                    let mask = |x: usize| unsafe { smooth::picture_edge(*p.word(x, y - 1), *p.word(x, y)) };
                    let (l, r) = (mask(x), mask(x + 1));
                    if l | r != 0 {
                        unsafe { smooth::horizontal16(p.at(x, y), p.pitch, l, r) };
                        clock::add(20, 1);
                    }
                }
            });
        }
        if !self.key {
            if p.c == 1 {
                self.lane(&self.top_edges, y, |x| unsafe { smooth::horizontal8(p.at(x, y), p.pitch) });
            } else if y % 2 == 0 {
                self.lane(&self.top_edges, y / 2, |x| unsafe {
                    smooth::horizontal16(p.at(2 * x, y), p.pitch, ALL, ALL);
                    clock::add(20, 1)
                });
            }
        }
    }
}

#[derive(Clone, Copy)]
#[repr(align(64))]
struct Block([i16; 64]);
#[repr(align(64))]
struct Square([i16; 1024]);

/// DC values from differences (03, 3.2), block by block in the order of the stream. `g[y + 1][x + 1]` is block (x, y); row 0 and column 0
/// hold the neighbours, as far as `ABOVE` and `LEFT` say that they are known.
#[inline(always)]
fn dc_values<const N: usize, const ABOVE: bool, const LEFT: bool>(g: &mut [[i32; 5]; 5], d: &[i32; 16], range: (i32, i32), start: i32) -> [i16; 16] {
    let mut out = [0; 16];
    // Written out, because which rule holds is known for each place.
    macro_rules! blocks {
        ($($i:literal)*) => { $(out[$i] = dc_value::<$i, ABOVE, LEFT>(g, d, range, start);)* };
    }
    blocks!(0 1 2 3);
    if N == 4 {
        blocks!(4 5 6 7 8 9 10 11 12 13 14 15);
    }
    out
}
#[inline(always)]
fn dc_value<const I: usize, const ABOVE: bool, const LEFT: bool>(g: &mut [[i32; 5]; 5], d: &[i32; 16], range: (i32, i32), start: i32) -> i16 {
    let (x, y) = const { PLACES[I] };
    let (a, l) = (g[y][x + 1], g[y + 1][x]);
    // From a value and the next one further away along the edge.
    let line = |a: i32, b: i32| (2 * a - b).max(a.min(b)).min(a.max(b));
    let p = match (y > 0 || ABOVE, x > 0 || LEFT) {
        (true, true) => {
            let c = g[y][x];
            (a + l - c).max(a.min(l).min(c)).min(a.max(l).max(c))
        }
        (true, false) => line(a, g[y][(x + 2) % 5]),
        (false, true) if x % 2 == 0 => line(l, g[(y + 2) % 5][x]),
        (false, true) => l,
        (false, false) => start,
    };
    let v = (p + d[I]).max(range.0).min(range.1);
    g[y + 1][x + 1] = v;
    v as i16
}

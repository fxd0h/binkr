// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Reads the slices of a packet at the same time. Nothing in a slice needs another one for reading (01, 1.3), so each is read as a
//! small picture of its own, and the pieces are put together afterwards.
use crate::read::{Grid, Levels, Reader, Records};
use bink_core::bits::Tail;
use bink_core::syntax::{FrameFlags, Kind};
use bink_core::{chroma, Error, Layout};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;

// Grand Central Dispatch, part of the system.
extern "C" {
    fn dispatch_apply_f(count: usize, queue: *const c_void, context: *mut c_void, work: extern "C" fn(*mut c_void, usize));
}

/// Calls `work` for 0 to `count - 1`, on this thread and on those that the system has free, and returns when all are done.
pub fn at_once<F: Fn(usize) + Sync>(count: usize, work: F) {
    extern "C" fn call<F: Fn(usize) + Sync>(context: *mut c_void, i: usize) {
        // SAFETY: `context` is the closure below, which lives until `dispatch_apply_f` returns, and may be shared. A panic ends the
        // program here, since it cannot leave an `extern "C"` function.
        unsafe { (*context.cast_const().cast::<F>())(i) }
    }
    if count < 2 {
        (0..count).for_each(work);
    } else {
        // SAFETY: a null queue is DISPATCH_APPLY_AUTO; the function fits the context.
        unsafe { dispatch_apply_f(count, std::ptr::null(), (&raw const work).cast_mut().cast(), call::<F>) }
    }
}

/// One slice as a picture of its own: its rows count from 0.
pub struct Part {
    layout: Layout,
    /// First macroblock row in the picture, and which string of the packet.
    first: usize,
    string: usize,
    grid: Grid,
    /// With a border, as in [`Records`].
    words: [Vec<u16>; 5],
    tail: Box<Tail>,
}

/// What one part writes in the shared records: its own stretch of each.
struct Work<'a> {
    part: &'a mut Part,
    dcs: [&'a mut [i16]; 5],
    index: [&'a mut [u32]; 5],
    levels: [Levels<'a>; 2],
    /// Where the stretches of the levels start.
    start: [usize; 2],
    result: Result<(), Error>,
}

pub struct Packet<'a> {
    pub flags: FrameFlags,
    pub key: bool,
    pub planes: &'a [usize],
    pub slices: &'a [&'a [u8]],
    pub store: [usize; 5],
    /// Threads that read, this one included.
    pub threads: usize,
}

pub enum Read {
    /// The levels lie in the store up to this place.
    Done(usize),
    /// More levels than there is room for.
    Full,
}

pub fn parts(l: &Layout, exists: [bool; 5]) -> Vec<Part> {
    let slices = l.slices.iter().enumerate().filter(|(_, s)| s.1 > 0);
    slices
        .enumerate()
        .map(|(i, (string, &(first, rows)))| {
            let layout = Layout { mb_rows: rows, slices: vec![(0, rows)], ..l.clone() };
            let mut grid = Grid::new(&layout);
            if i == 0 {
                // The lists of edges stand in the first slice, for the whole picture.
                grid.marked[1] = vec![false; 4 * l.mb_rows];
            }
            let words = std::array::from_fn(|p| {
                let n = 4 >> chroma(p);
                if exists[p] {
                    vec![0; (n * l.mb_cols + 2) * (n * rows + 2)]
                } else {
                    vec![]
                }
            });
            Part { layout, first, string, grid, words, tail: Box::new([0; std::mem::size_of::<Tail>()]) }
        })
        .collect()
}

/// Reads all parts into `records` and `grid`.
pub fn read(parts: &mut [Part], packet: &Packet, grid: &mut Grid, records: &mut [Records; 5], stores: [&mut [u32]; 2]) -> Result<Read, Error> {
    // The first slice can have no rows, in a low picture of an old revision; the lists of edges stand in it all the same.
    let lists_apart = parts[0].string != 0;
    if lists_apart {
        let part = &mut parts[0];
        let mut reader = Reader {
            l: &Layout { slices: vec![], mb_rows: grid.marked[1].len() / 4, ..part.layout.clone() },
            flags: packet.flags,
            key: packet.key,
            planes: packet.planes,
            grid: &mut *grid,
            records: std::array::from_fn(|_| Records { words: &mut [], dcs: &mut [], index: &mut [] }),
            store: packet.store,
            levels: [0; 2].map(|_| Levels { data: &mut [], used: 0, full: false }),
        };
        reader.packet(&packet.slices[..1], &mut part.tail)?;
    }
    let rows: usize = parts.iter().map(|p| p.layout.mb_rows).sum();
    let room = [stores[0].len() / rows, stores[1].len() / rows];
    let mut rest_levels = stores;
    let mut start = [0; 2];
    let (mut rest_dcs, mut rest_index): (Vec<_>, Vec<_>) = records.iter_mut().map(|r| (&mut *r.dcs, &mut *r.index)).unzip();
    let work: Vec<Mutex<Work>> = parts
        .iter_mut()
        .map(|part| {
            let blocks = |p: usize| (16 >> (2 * chroma(p))) * part.layout.mb_cols * part.layout.mb_rows;
            let mut taken = |p: usize| {
                // Planes that do not exist have no records.
                let n = blocks(p).min(rest_dcs[p].len());
                (cut(&mut rest_dcs[p], n), cut(&mut rest_index[p], n))
            };
            let pieces: [_; 5] = std::array::from_fn(&mut taken);
            let (mut dcs, mut index): ([&mut [i16]; 5], [&mut [u32]; 5]) = Default::default();
            for (p, (a, b)) in pieces.into_iter().enumerate() {
                (dcs[p], index[p]) = (a, b);
            }
            let size = room.map(|r| r * part.layout.mb_rows);
            let levels = [0, 1].map(|i| Levels { data: cut(&mut rest_levels[i], size[i]), used: 0, full: false });
            let at = start;
            (0..2).for_each(|i| start[i] += size[i]);
            Mutex::new(Work { part, dcs, index, levels, start: at, result: Ok(()) })
        })
        .collect();

    let one = |i: usize| {
        // Each is locked once, so nobody waits.
        let mut w = work[i].lock().unwrap_or_else(|e| e.into_inner());
        w.read(packet);
    };
    // Whoever is free takes the next slice.
    let next = AtomicUsize::new(0);
    at_once(packet.threads.min(work.len()), |_| {
        (0..work.len()).map_while(|_| Some(next.fetch_add(1, Relaxed)).filter(|&i| i < work.len())).for_each(one);
    });

    let mut used = 0;
    let mut result = Ok(());
    let mut full = false;
    for w in work {
        let w = w.into_inner().unwrap_or_else(|e| e.into_inner());
        if w.levels[0].used > 0 {
            used = w.start[0] + w.levels[0].used;
        }
        full |= w.levels.iter().any(|l| l.full);
        result = result.and(w.result);
    }
    if full {
        return Ok(Read::Full);
    }
    result?;
    for (i, part) in parts.iter().enumerate() {
        let (cols, first) = (part.layout.mb_cols, part.first);
        let here = first * cols..(first + part.layout.mb_rows) * cols;
        grid.kinds[here.clone()].copy_from_slice(&part.grid.kinds);
        grid.vectors[here.clone()].copy_from_slice(&part.grid.vectors);
        grid.open[here.clone()].copy_from_slice(&part.grid.open);
        grid.wanted[here].copy_from_slice(&part.grid.wanted);
        if i == 0 && !lists_apart {
            grid.marked.clone_from(&part.grid.marked);
        }
        for &p in packet.planes {
            let n = 4 >> chroma(p);
            let (row, count) = (n * cols + 2, n * part.layout.mb_rows);
            let to = (n * first + 1) * row;
            records[p].words[to..to + count * row].copy_from_slice(&part.words[p][row..(count + 1) * row]);
        }
    }
    Ok(Read::Done(used))
}

fn cut<'a, T>(rest: &mut &'a mut [T], n: usize) -> &'a mut [T] {
    let (a, b) = std::mem::take(rest).split_at_mut(n);
    *rest = b;
    a
}

impl Work<'_> {
    fn read(&mut self, packet: &Packet) {
        let part = &mut *self.part;
        if !packet.key {
            packet.planes.iter().for_each(|&p| part.words[p].fill(0));
        }
        let [a, b, c, d, e] = &mut part.words;
        let mut words = [a, b, c, d, e].into_iter();
        let mut dcs = self.dcs.iter_mut();
        let mut index = self.index.iter_mut();
        let records = std::array::from_fn(|_| match (words.next(), dcs.next(), index.next()) {
            (Some(words), Some(dcs), Some(index)) => Records { words, dcs, index },
            _ => Records { words: &mut [], dcs: &mut [], index: &mut [] },
        });
        let [own, kept] = &mut self.levels;
        let mut reader = Reader {
            l: &part.layout,
            // The lists of edges are only in the first slice.
            flags: if part.string == 0 { packet.flags } else { FrameFlags(packet.flags.0 & !(1 << 16)) },
            key: packet.key,
            planes: packet.planes,
            grid: &mut part.grid,
            records,
            store: packet.store,
            levels: [own, kept].map(|l| Levels { data: &mut *l.data, used: 0, full: false }),
        };
        self.result = reader.packet(&[packet.slices[part.string]], &mut part.tail);
        let after = reader.levels.each_ref().map(|l| (l.used, l.full));
        for (l, (used, full)) in self.levels.iter_mut().zip(after) {
            (l.used, l.full) = (used, full);
        }
        if self.result.is_err() {
            return;
        }
        // Places in the stretch become places in the store. Entries of macroblocks without levels are old and never read.
        for &p in packet.planes {
            let by = (self.start[packet.store[p]] as u32) << 6;
            if by != 0 {
                let n = 4 >> chroma(p);
                let row = n * part.layout.mb_cols;
                for (r, kinds) in part.grid.kinds.chunks(part.layout.mb_cols).enumerate() {
                    if kinds.iter().any(|&k| k == Kind::Intra || k == Kind::MotionResidual) {
                        self.index[p][r * n * row..(r + 1) * n * row].iter_mut().for_each(|v| *v = v.wrapping_add(by));
                    }
                }
            }
        }
    }
}

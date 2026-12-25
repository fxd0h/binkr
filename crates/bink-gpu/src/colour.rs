// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Hybrid: both chroma planes on the CPU, from the records that the reader left, while the GPU draws the luma.
use crate::read::{dc_values, place, Grid};
use crate::samples;
use bink_core::motion;
use bink_core::smooth::{self, FLAT, INTRA};
use bink_core::syntax::{FrameFlags, Kind, Vector};
use bink_core::Layout;

/// One chroma plane. Its blocks: `cols` x `rows`, of which `drawn` rows show.
pub struct Plane<'a> {
    pub to: &'a mut [u8],
    pub pitch: usize,
    pub from: &'a [u8],
    pub from_pitch: usize,
    pub words: &'a mut [u16],
    pub dcs: &'a [i16],
    pub index: &'a [u32],
    pub levels: &'a [u32],
    /// The serial of the last picture in which a sample of the macroblock changed.
    pub changed: &'a mut [u32],
    /// The serial of this picture, and of the one that `to` holds, when `changed` can speak about it.
    pub serial: u32,
    pub held: Option<u32>,
}

/// Macroblocks that need no look at their inner edges.
const MIXED: u8 = 0;
const ONE_VECTOR: u8 = 1;
const STILL: u8 = 2;

#[repr(align(16))]
struct Aligned<T>(T);

/// The coefficients of a block as `samples::inverse` wants them.
fn spread(levels: &[u32], index: u32, dc: i32, c: &mut [i16; 64]) {
    *c = [0; 64];
    for &w in &levels[(index >> 6) as usize..][..(index & 63) as usize] {
        c[(w >> 16 & 63) as usize] = w as i16;
    }
    c[0] = (8 * dc + 32) as i16;
}

pub fn draw(l: &Layout, flags: FrameFlags, key: bool, grid: &Grid, p: &mut Plane) {
    let (cols, rows, drawn) = (2 * l.mb_cols, 2 * l.mb_rows, l.drawn_height / 16);
    // All positions below lie in these.
    assert!(p.to.len() >= p.pitch * (8 * rows - 1) + 8 * cols && p.pitch >= 8 * cols);
    assert!(key || p.from.len() >= p.from_pitch * (8 * rows - 1) + 8 * cols && p.from_pitch >= 8 * cols);
    assert!(p.words.len() >= (cols + 2) * (rows + 2));
    let (pitch, from_pitch) = (p.pitch as isize, p.from_pitch as isize);
    let to = p.to.as_mut_ptr();
    // SAFETY, for all pointers of this function: block (x, y) with x < cols and y < rows is inside the plane, by the assertions above.
    let bytes = p.pitch;
    let at = move |x: usize, y: usize| to.wrapping_add(8 * (y * bytes + x));
    let word = |x: usize, y: usize| (y + 1) * (cols + 2) + x + 1;
    let filter = !flags.wide_dc() && (flags.vertical_edges() || flags.horizontal_edges());
    let mut c = Aligned([0i16; 64]);
    let quiet: Vec<u8> = (grid.kinds.iter().zip(&grid.vectors))
        .map(|(&k, v)| match k {
            Kind::Intra => MIXED,
            _ if *v == [Vector::default(); 4] => STILL,
            _ if v[1..].iter().all(|w| *w == v[0]) => ONE_VECTOR,
            _ => MIXED,
        })
        .collect();

    for r in 0..l.mb_rows {
        let first = l.slices.iter().any(|s| s.0 == r && s.1 > 0);
        let still = |m: usize| match grid.kinds[r * l.mb_cols + m] {
            Kind::Skip => true,
            Kind::Motion => grid.vectors[r * l.mb_cols + m] == [Vector::default(); 4],
            _ => false,
        };
        let mut next = 0;
        while next < l.mb_cols {
            let m = next;
            let kept = |m: usize| p.held.is_some_and(|h| p.changed[r * l.mb_cols + m] <= h);
            let run = (m..l.mb_cols).take_while(|&k| still(k) && kept(k) == kept(m)).count();
            if run > 0 {
                next += run;
                // What the target already holds stays as it is. The undrawn half is always written: nothing is known about it.
                if 2 * r + 1 < drawn && kept(m) {
                    continue;
                }
                // The undrawn half shows the drawn one (03, 3.5).
                for y in 0..2 {
                    let from = if 2 * r + y < drawn { 2 * r + y } else { 2 * r };
                    unsafe { motion::copy(p.from.as_ptr().add(8 * (from * p.from_pitch + 2 * m)), from_pitch, at(2 * m, 2 * r + y), pitch, 16 * run, 8) };
                }
                continue;
            }
            next += 1;
            let here = r * l.mb_cols + m;
            p.changed[here] = p.serial;
            let (x0, y0) = (2 * m, 2 * r);
            let block = |i: usize| (y0 + (i >> 1)) * cols + x0 + (i & 1);
            match grid.kinds[here] {
                Kind::Skip => {}
                Kind::Motion | Kind::MotionResidual => {
                    let limit = |v: i16, corner: usize, size: usize| motion::limit(i32::from(v) + 32 * corner as i32, size as i32, flags);
                    let v = &grid.vectors[here];
                    let from: [(i32, i32); 4] =
                        std::array::from_fn(|i| (limit(v[i].x, x0 + (i & 1), l.drawn_width), limit(v[i].y, y0 + (i >> 1), l.drawn_height)));
                    // One square when all four lie side by side also after the limit.
                    let whole = (1..4).all(|i| from[i] == (from[0].0 + 32 * (i as i32 & 1), from[0].1 + 32 * (i as i32 >> 1)));
                    for (i, &(x, y)) in from[..if whole { 1 } else { 4 }].iter().enumerate() {
                        let from = p.from.as_ptr().wrapping_offset((y >> 2) as isize * from_pitch + (x >> 2) as isize);
                        unsafe { motion::chroma(x, y, whole)(from, from_pitch, at(x0 + (i & 1), y0 + (i >> 1)), pitch) };
                    }
                    if grid.kinds[here] == Kind::MotionResidual {
                        if filter {
                            let mut square = Aligned([0i16; 1024]);
                            let (mut classes, mut dcs) = ([0u8; 16], [0i32; 16]);
                            for i in 0..4 {
                                let (index, dc) = (p.index[block(i)], i32::from(p.dcs[block(i)]));
                                let slot = 4 * (i >> 1) + (i & 1);
                                classes[slot] = smooth::class(index & 63) as u8;
                                dcs[slot] = dc;
                                spread(p.levels, index, dc, &mut c.0);
                                for (k, v) in samples::inverse(&c.0).into_iter().enumerate() {
                                    let base = 128 * (i >> 1) + 16 * k + 8 * (i & 1);
                                    // SAFETY: inside the 16 x 16 values.
                                    unsafe { std::arch::aarch64::vst1q_s16(square.0[base..base + 8].as_mut_ptr(), v) };
                                }
                            }
                            smooth::residual(&mut square.0, 2, &classes, &dcs, flags.vertical_edges(), flags.horizontal_edges());
                            for i in 0..4 {
                                let base = 128 * (i >> 1) + 8 * (i & 1);
                                // SAFETY: inside the 16 x 16 values.
                                let rows = std::array::from_fn(|k| unsafe { std::arch::aarch64::vld1q_s16(square.0[base + 16 * k..][..8].as_ptr()) });
                                unsafe { samples::add(&rows, at(x0 + (i & 1), y0 + (i >> 1)), pitch) };
                            }
                        } else {
                            for i in 0..4 {
                                let (index, dc) = (p.index[block(i)], i32::from(p.dcs[block(i)]));
                                if index & 63 == 0 {
                                    // (8 DC + 32) >> 6 for all samples.
                                    if (dc + 4) >> 3 != 0 {
                                        unsafe { samples::add_flat(((dc + 4) >> 3) as i16, at(x0 + (i & 1), y0 + (i >> 1)), pitch) };
                                    }
                                } else {
                                    spread(p.levels, index, dc, &mut c.0);
                                    unsafe { samples::add(&samples::inverse(&c.0), at(x0 + (i & 1), y0 + (i >> 1)), pitch) };
                                }
                            }
                        }
                    }
                }
                Kind::Intra => {
                    if grid.open[here] {
                        let known = |x: usize, y: usize| match p.words[word(x, y)] {
                            0 => unsafe { samples::average(at(x, y), pitch) },
                            w => i32::from(w & 0x1fff),
                        };
                        let mut g = [[0; 5]; 5];
                        for i in 0..2 {
                            if !first {
                                g[0][i + 1] = known(x0 + i, y0 - 1);
                            }
                            if m > 0 {
                                g[i + 1][0] = known(x0 - 1, y0 + i);
                            }
                        }
                        if !first && m > 0 {
                            g[0][0] = known(x0 - 1, y0 - 1);
                        }
                        let mut d = [0; 16];
                        (0..4).for_each(|i| d[i] = i32::from(p.dcs[block(i)]));
                        dc_values(2, !first, m > 0, &mut g, &d, (0, 2047), 1024);
                        for i in 0..4 {
                            let (x, y) = place(i);
                            let w = &mut p.words[word(x0 + x, y0 + y)];
                            *w = *w & FLAT | g[y + 1][x + 1] as u16;
                        }
                    }
                    for i in 0..4 {
                        let (x, y) = (x0 + (i & 1), y0 + (i >> 1));
                        let w = p.words[word(x, y)];
                        if w & FLAT != FLAT && y < drawn {
                            spread(p.levels, p.index[block(i)], i32::from(w & 0x1fff), &mut c.0);
                            unsafe { samples::store(&samples::inverse(&c.0), at(x, y), pitch) };
                        }
                    }
                }
            }
        }
        // One block row behind: slopes need the DC values of the row below, and averages (03, 3.4) are taken from unfiltered samples.
        let end = if r + 1 == l.mb_rows { drawn } else { 2 * r + 1 };
        for y in (2 * r).saturating_sub(1)..end {
            finish(l, flags, grid, p, &quiet, y);
        }
    }
}

/// Slopes and edges of block row y; its lower edge comes with the next row.
fn finish(l: &Layout, flags: FrameFlags, grid: &Grid, p: &mut Plane, quiet: &[u8], y: usize) {
    let (to, pitch, words, serial) = (p.to.as_mut_ptr(), p.pitch, &*p.words, p.serial);
    let changed = &mut *p.changed;
    let (cols, r) = (2 * l.mb_cols, y / 2);
    let at = |x: usize| to.wrapping_add(8 * (y * pitch + x));
    let row = cols + 2;
    // Words of this row and the one above, from column -1 on.
    let (above, own) = (&words[y * row..][..row], &words[(y + 1) * row..][..row]);
    let kinds = &grid.kinds[r * l.mb_cols..][..l.mb_cols];
    let vectors = &grid.vectors[r * l.mb_cols..][..l.mb_cols];
    let apart = |a: Vector, b: Vector| (i32::from(a.x) - i32::from(b.x)).abs() > 1 || (i32::from(a.y) - i32::from(b.y)).abs() > 1;
    // SAFETY, for this function: `draw` checked the plane and the words; every block (x, y) here is drawn, and an edge is only
    // filtered where a block lies before it.
    for (m, _) in kinds.iter().enumerate().filter(|k| *k.1 == Kind::Intra) {
        for x in [2 * m, 2 * m + 1] {
            if own[x + 1] & FLAT == FLAT {
                unsafe { smooth::slope(words.as_ptr().add((y + 1) * row + x + 1), row as isize, flags.slope_limit(), at(x), pitch as isize) };
            }
        }
    }
    let quiet_row = &quiet[r * l.mb_cols..][..l.mb_cols];
    let low = 2 * (y & 1);
    if flags.vertical_edges() {
        for m in 0..l.mb_cols {
            let calm = quiet_row[m] != MIXED;
            for x in [2 * m, 2 * m + 1] {
                // No edge inside a macroblock of one vector, nor between two that stand still.
                if x == 0 || calm && (x & 1 == 1 || quiet_row[m] == STILL && quiet_row[m - 1] == STILL) || grid.marked[0][2 * x] {
                    continue;
                }
                let (a, b) = (own[x], own[x + 1]);
                let k = if (a | b) & INTRA != 0 {
                    smooth::picture_edge(a, b)
                } else {
                    let before = if x & 1 == 1 { vectors[m][low] } else { vectors[m - 1][low + 1] };
                    if apart(before, vectors[m][low + (x & 1)]) {
                        smooth::ALL
                    } else {
                        0
                    }
                };
                if k != 0 {
                    changed[r * l.mb_cols + m] = serial;
                    changed[r * l.mb_cols + (x - 1) / 2] = serial;
                    unsafe { smooth::vertical(at(x), pitch as isize, k) };
                }
            }
        }
    }
    if flags.horizontal_edges() && y > 0 && !grid.marked[1][2 * y] {
        let inside = y & 1 == 1;
        let r2 = (y - 1) / 2;
        for m in 0..l.mb_cols {
            let calm = quiet_row[m] != MIXED;
            if calm && (inside || quiet_row[m] == STILL && quiet[r2 * l.mb_cols + m] == STILL) {
                continue;
            }
            let k = [0, 1].map(|i| {
                let (a, b) = (above[2 * m + i + 1], own[2 * m + i + 1]);
                if (a | b) & INTRA != 0 {
                    smooth::picture_edge(a, b)
                } else {
                    let before = if inside { vectors[m][i] } else { grid.vectors[r2 * l.mb_cols + m][2 + i] };
                    if apart(before, vectors[m][low + i]) {
                        smooth::ALL
                    } else {
                        0
                    }
                }
            });
            if k != [0; 2] {
                changed[r * l.mb_cols + m] = serial;
                changed[r2 * l.mb_cols + m] = serial;
                unsafe { smooth::horizontal16(at(2 * m), pitch as isize, k[0], k[1]) };
            }
        }
    }
}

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
}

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
    let at = |x: usize, y: usize| to.wrapping_add(8 * (y * p.pitch + x));
    let word = |x: usize, y: usize| (y + 1) * (cols + 2) + x + 1;
    let filter = !flags.wide_dc() && (flags.vertical_edges() || flags.horizontal_edges());
    let mut c = Aligned([0i16; 64]);

    for r in 0..l.mb_rows {
        let first = l.slices.iter().any(|s| s.0 == r && s.1 > 0);
        for m in 0..l.mb_cols {
            let here = r * l.mb_cols + m;
            let (x0, y0) = (2 * m, 2 * r);
            let block = |i: usize| (y0 + (i >> 1)) * cols + x0 + (i & 1);
            match grid.kinds[here] {
                Kind::Skip => {
                    // The undrawn half shows the drawn one (03, 3.5).
                    for y in 0..2 {
                        let from = if y0 + y < drawn { y0 + y } else { y0 };
                        unsafe { motion::copy(p.from.as_ptr().add(8 * (from * p.from_pitch + x0)), from_pitch, at(x0, y0 + y), pitch, 16, 8) };
                    }
                }
                Kind::Motion | Kind::MotionResidual => {
                    for (i, v) in grid.vectors[here].iter().enumerate() {
                        let limit = |v: i16, corner: usize, size: usize| motion::limit(i32::from(v) + 32 * corner as i32, size as i32, flags);
                        let (x, y) = (limit(v.x, x0 + (i & 1), l.drawn_width), limit(v.y, y0 + (i >> 1), l.drawn_height));
                        let from = p.from.as_ptr().wrapping_offset((y >> 2) as isize * from_pitch + (x >> 2) as isize);
                        unsafe { motion::chroma(x, y, false)(from, from_pitch, at(x0 + (i & 1), y0 + (i >> 1)), pitch) };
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
                                if index & 63 != 0 || dc != 0 {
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
    }

    for y in 0..drawn {
        for x in 0..cols {
            if p.words[word(x, y)] & FLAT == FLAT {
                unsafe { smooth::slope(p.words.as_ptr().add(word(x, y)), cols as isize + 2, flags.slope_limit(), at(x, y), pitch) };
            }
        }
    }
    // The mask of the edge between block (x, y) and the one `back` words before it, which lies in quarter `other`.
    let vector = |x: usize, y: usize| grid.vectors[y / 2 * l.mb_cols + x / 2][2 * (y & 1) + (x & 1)];
    let apart = |a: Vector, b: Vector| (i32::from(a.x) - i32::from(b.x)).abs() > 1 || (i32::from(a.y) - i32::from(b.y)).abs() > 1;
    let mask = |x: usize, y: usize, (ox, oy): (usize, usize)| {
        let (a, b) = (p.words[word(ox, oy)], p.words[word(x, y)]);
        match (a | b) & INTRA {
            0 if apart(vector(ox, oy), vector(x, y)) => smooth::ALL,
            0 => 0,
            _ => smooth::picture_edge(a, b),
        }
    };
    if flags.vertical_edges() {
        for y in 0..drawn {
            for x in (1..cols).filter(|x| !grid.marked[0][2 * x]) {
                let k = mask(x, y, (x - 1, y));
                if k != 0 {
                    unsafe { smooth::vertical(at(x, y), pitch, k) };
                }
            }
        }
    }
    if flags.horizontal_edges() {
        for y in (1..drawn).filter(|y| !grid.marked[1][2 * y]) {
            for x in (0..cols).step_by(2) {
                let k = [x, x + 1].map(|x| mask(x, y, (x, y - 1)));
                if k != [0; 2] {
                    unsafe { smooth::horizontal16(at(x, y), pitch, k[0], k[1]) };
                }
            }
        }
    }
}

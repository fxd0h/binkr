// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! From coefficients to samples (05).
use crate::lanes::{Lanes, butterfly, turn};
use std::arch::aarch64::*;

/// Eight frequencies to eight samples, for eight lines at once (05, 5.2).
#[inline(always)]
fn samples(s: [Lanes; 8]) -> [Lanes; 8] {
    // The factors 5/4, 11/16 and 19/16; each shift rounds down by itself.
    let a = |v: Lanes| v + v.shr::<2>();
    let c = |v: Lanes| v - v.shr::<2>() - v.shr::<4>();
    let d = |v: Lanes| a(v) - v.shr::<4>();
    // Even frequencies.
    let (outer, inner) = butterfly(s[0], s[4]);
    let (e0, e3) = butterfly(outer, a(s[2]) + s[6].shr::<1>());
    let (e1, e2) = butterfly(inner, s[2].shr::<1>() - a(s[6]));
    // Odd ones.
    let (sum, dif) = butterfly(s[3], s[5]);
    let ((m, j), (n, r)) = (butterfly(s[1], sum), butterfly(dif, s[7]));
    // Sample k and its mirror image.
    let (t0, t7) = butterfly(e0, d(m) + n.shr::<2>());
    let (t1, t6) = butterfly(e1, j + c(r));
    let (t2, t5) = butterfly(e2, c(j) - r);
    let (t3, t4) = butterfly(e3, m.shr::<2>() - d(n));
    [t0, t1, t2, t3, t4, t5, t6, t7]
}

/// The eight rows of samples of a block (05, 5.3). Place 0 of `c` must hold 8 DC + 32. `last`: no level stands after this place in stream
/// order; so the first places tell which frequencies can only be zero.
#[inline(always)]
pub fn inverse(c: &[i16; 64], last: u32) -> [Lanes; 8] {
    if last <= CORNER_2 {
        corner_of::<2>(c)
    } else if last <= CORNER_4 {
        corner_of::<4>(c)
    } else {
        corner_of::<8>(c)
    }
}
/// The transform of a block with nothing outside the first K x K frequencies.
#[inline(always)]
fn corner_of<const K: usize>(c: &[i16; 64]) -> [Lanes; 8] {
    let mut f = [Lanes::all(0); 8];
    for (f, c) in f[..K].iter_mut().zip(c.chunks_exact(8)) {
        // SAFETY: a chunk of eight.
        *f = unsafe { Lanes::load(c.as_ptr()) };
    }
    // The rows of storage are the horizontal frequencies: they go first.
    samples(turn::<K>(samples(f))).map(|v| v.shr::<6>())
}
/// The last place in stream order up to which all places lie in the corner of 2x2, or 4x4, lowest frequencies.
pub const CORNER_2: u32 = corner(2);
pub const CORNER_4: u32 = corner(4);
const fn corner(side: u8) -> u32 {
    let mut n = 0;
    while crate::tables::SCAN[n + 1] >> 3 < side && crate::tables::SCAN[n + 1] & 7 < side {
        n += 1;
    }
    n as u32
}

/// Eight rows as they are, limited to a byte.
///
/// # Safety
/// Eight rows of eight bytes at `dst` must be writable (in the next two functions also readable).
#[inline(always)]
pub unsafe fn store(rows: &[Lanes; 8], dst: *mut u8, pitch: isize) {
    for (y, r) in rows.iter().enumerate() {
        unsafe { vst1_u8(dst.offset(y as isize * pitch), vqmovun_s16(r.0)) };
    }
}
/// Eight rows added to what is there.
///
/// # Safety
/// See [`store`].
#[inline(always)]
pub unsafe fn add(rows: &[Lanes; 8], dst: *mut u8, pitch: isize) {
    for (y, r) in rows.iter().enumerate() {
        unsafe {
            let p = dst.offset(y as isize * pitch);
            vst1_u8(p, vqmovun_s16(vreinterpretq_s16_u16(vaddw_u8(vreinterpretq_u16_s16(r.0), vld1_u8(p)))));
        }
    }
}
/// One value added to each of two neighbour blocks: residuals without levels.
///
/// # Safety
/// Eight rows of sixteen bytes at `dst` must be valid.
#[inline(always)]
pub unsafe fn add_flat_pair(v: [i32; 2], dst: *mut u8, pitch: isize) {
    // Adding 255 or more to a byte is the same as adding 255 when the sum is limited, so bytes do: one part up, one part down.
    let (up, down) = unsafe {
        let v = vcombine_s16(vdup_n_s16(v[0] as i16), vdup_n_s16(v[1] as i16));
        let wide = |n: uint8x8_t| vzip1q_u8(vcombine_u8(n, n), vcombine_u8(n, n));
        (wide(vqmovun_s16(v)), wide(vqmovun_s16(vnegq_s16(v))))
    };
    for y in 0..8 {
        unsafe {
            let p = dst.offset(y * pitch);
            vst1q_u8(p, vqsubq_u8(vqaddq_u8(vld1q_u8(p), up), down));
        }
    }
}
/// A square of residual, rows of `size` (16 or 32) values one after another, added to the picture.
///
/// # Safety
/// `size` rows of `size` bytes at `dst` must be valid, and the values at `residual`.
pub unsafe fn add_square(residual: *const i16, dst: *mut u8, pitch: isize, size: usize) {
    for y in (0..size).step_by(8) {
        for x in (0..size).step_by(8) {
            unsafe { add(&std::array::from_fn(|i| Lanes::load(residual.add((y + i) * size + x))), dst.offset(y as isize * pitch).add(x), pitch) };
        }
    }
}

/// The average of a block of the picture (03, 3.4), 0 to 2040.
///
/// # Safety
/// Eight rows of eight bytes at `p` must be readable.
pub unsafe fn average(p: *const u8, pitch: isize) -> i32 {
    unsafe {
        let r = |y: isize| vld1_u8(p.offset(y * pitch));
        let a = |a, b| vrhadd_u8(a, b);
        let m = a(a(a(r(0), r(1)), a(r(2), r(3))), a(a(r(4), r(5)), a(r(6), r(7))));
        i32::from(vaddlv_u8(m))
    }
}

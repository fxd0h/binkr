// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Slopes of flat blocks, edge filters, residual filter (06).
//!
//! A block of the picture is known by one word: 0 for a block that is not intra or not there; else bit 15, the class in bits 13 and 14
//! (06, 6.1), the DC in bits 0 to 10.
use crate::lanes::{Lanes, turn};
use std::arch::aarch64::*;

pub const INTRA: u16 = 0x8000;
pub const FLAT: u16 = 0xe000;
/// Class from the number of levels (06, 6.1).
#[inline(always)]
pub fn class(levels: u32) -> u16 {
    u16::from(levels < 1) + u16::from(levels < 4) + u16::from(levels < 8)
}

/// Which samples p1 p0 q0 q1 an edge between classes p and q changes, a byte each (06, 6.6); index 4p + q.
pub static EDGE_MASKS: [u32; 16] = {
    let mut t = [0; 16];
    let mut i = 0;
    while i < 16 {
        let (p, q) = (i >> 2, i & 3);
        if !(p == q && (p == 0 || p == 3)) {
            t[i] = on(p >= 2, 0) | on(p >= 1, 8) | on(q >= 1, 16) | on(q >= 2, 24);
        }
        i += 1;
    }
    t
};
const fn on(b: bool, at: u32) -> u32 {
    if b { 0xff << at } else { 0 }
}
pub const ALL: u32 = u32::MAX;

/// The mask of the edge between two block words of the picture.
#[inline(always)]
pub fn picture_edge(p: u16, q: u16) -> u32 {
    EDGE_MASKS[usize::from((p >> 11 & 12) | (q >> 13 & 3))]
}

/// Eight rows across a vertical edge; `q0` is the first sample right of it (06, 6.6).
///
/// The differences are halved in 8 bits, rounded down: ((d >> 1) + 1) >> 1 = (d + 2) >> 2 and ((d >> 1) + 2) >> 2 = (d + 4) >> 3, exactly.
///
/// # Safety
/// Eight rows of the bytes -2 to 1 at `q0` must be valid.
#[inline(always)]
pub unsafe fn vertical(q0: *mut u8, pitch: isize, mask: u32) {
    unsafe {
        let p0s = vreinterpretq_u8_u32(vdupq_n_u32(0x0101_0101));
        let step = vreinterpretq_u8_u32(vld1q_u32([0u32, 0x0404_0404, 0x0808_0808, 0x0c0c_0c0c].as_ptr()));
        let p0s = vaddq_u8(p0s, step);
        let q0s = vaddq_u8(p0s, vdupq_n_u8(1));
        // Shifts and signs of p1 p0 q0 q1.
        let shift = vreinterpretq_s8_u32(vdupq_n_u32(0xfeff_fffe));
        let minus = vreinterpretq_s8_u32(vdupq_n_u32(0xffff_0000));
        let mask = vreinterpretq_s8_u32(vdupq_n_u32(mask));
        let at = |y: isize| q0.offset(y * pitch).sub(2).cast::<u32>();
        for y in [0, 4] {
            let v = vld1q_lane_u32::<0>(at(y), vdupq_n_u32(0));
            let v = vld1q_lane_u32::<1>(at(y + 1), v);
            let v = vld1q_lane_u32::<2>(at(y + 2), v);
            let v = vreinterpretq_u8_u32(vld1q_lane_u32::<3>(at(y + 3), v));
            let half = vreinterpretq_s8_u8(vhsubq_u8(vqtbl1q_u8(v, q0s), vqtbl1q_u8(v, p0s)));
            let by = vandq_s8(vrshlq_s8(half, shift), mask);
            let by = vsubq_s8(veorq_s8(by, minus), minus);
            let o = vreinterpretq_u32_u8(vsqaddq_u8(v, by));
            vst1q_lane_u32::<0>(at(y), o);
            vst1q_lane_u32::<1>(at(y + 1), o);
            vst1q_lane_u32::<2>(at(y + 2), o);
            vst1q_lane_u32::<3>(at(y + 3), o);
        }
    }
}

/// Sixteen columns across a horizontal edge; `q0` is the first sample below it. A mask for each eight columns.
///
/// # Safety
/// Sixteen bytes of the rows -2 to 1 at `q0` must be valid.
#[inline(always)]
pub unsafe fn horizontal16(q0: *mut u8, pitch: isize, left: u32, right: u32) {
    unsafe {
        let masks = vreinterpretq_u8_u64(vdupq_n_u64(u64::from(left) | u64::from(right) << 32));
        let pick = |i: u8| vreinterpretq_s8_u8(vqtbl1q_u8(masks, vcombine_u8(vdup_n_u8(i), vdup_n_u8(i + 4))));
        let row = |y: isize| q0.offset(y * pitch);
        let r = [vld1q_u8(row(-2)), vld1q_u8(row(-1)), vld1q_u8(row(0)), vld1q_u8(row(1))];
        let half = vreinterpretq_s8_u8(vhsubq_u8(r[2], r[1]));
        let (inner, outer) = (vrshrq_n_s8::<1>(half), vrshrq_n_s8::<2>(half));
        vst1q_u8(row(-2), vsqaddq_u8(r[0], vandq_s8(outer, pick(0))));
        vst1q_u8(row(-1), vsqaddq_u8(r[1], vandq_s8(inner, pick(1))));
        vst1q_u8(row(0), vsqaddq_u8(r[2], vnegq_s8(vandq_s8(inner, pick(2)))));
        vst1q_u8(row(1), vsqaddq_u8(r[3], vnegq_s8(vandq_s8(outer, pick(3)))));
    }
}
/// Eight columns, all four samples: the edge between two vectors in a chroma plane.
///
/// # Safety
/// As [`horizontal16`], eight bytes.
#[inline(always)]
pub unsafe fn horizontal8(q0: *mut u8, pitch: isize) {
    unsafe {
        let row = |y: isize| q0.offset(y * pitch);
        let r = [vld1_u8(row(-2)), vld1_u8(row(-1)), vld1_u8(row(0)), vld1_u8(row(1))];
        let half = vreinterpret_s8_u8(vhsub_u8(r[2], r[1]));
        let (inner, outer) = (vrshr_n_s8::<1>(half), vrshr_n_s8::<2>(half));
        vst1_u8(row(-2), vsqadd_u8(r[0], outer));
        vst1_u8(row(-1), vsqadd_u8(r[1], inner));
        vst1_u8(row(0), vsqadd_u8(r[2], vneg_s8(inner)));
        vst1_u8(row(1), vsqadd_u8(r[3], vneg_s8(outer)));
    }
}

/// Draws a flat block as a slope (06, 6.3). `words` points at the block's word, `row` words from one block row to the next.
///
/// # Safety
/// The words from that above left to that below right must be readable, eight rows of eight bytes at `dst` writable.
#[inline(always)]
pub unsafe fn slope(words: *const u16, row: isize, limit: i16, dst: *mut u8, pitch: isize) {
    unsafe {
        // A row of three blocks: left, middle, right.
        let three = |dy: isize| vreinterpret_s16_u16(vld1_u16(words.offset(dy * row - 1)));
        let here = three(0);
        // Loads of four words. In the row below the odd one is that before, not that after: so nothing behind the last word of a plane is read.
        let below = vreinterpret_s16_u16(vld1_u16(words.offset(row - 2)));
        let below = vext_s16::<1>(below, below);
        let own = vdup_lane_s16::<1>(here);
        let limit = vdup_n_s16(limit);
        // Only a flat intra word is nearer than 0x1801 to another one, and a limit is at most 2040.
        let near = |v: int16x4_t, other: int16x4_t| vbsl_s16(vcgt_s16(limit, vabd_s16(v, own)), v, other);
        // The sides fall back to the own word; the rows above and below to the row of the sides, which has just the right word in each place.
        let sides = near(here, own);
        let dc = |v: int16x4_t| vand_s16(v, vdup_n_s16(0x1fff));
        // The factors are halved, since the high multiply doubles. Far side: shifts 7, 5, 4 and none at the first step.
        let strong = vld1q_s16([13312i16, 9216, 6144, 3584, 3584, 6144, 9216, 13312].as_ptr());
        let weak = vld1q_s16([0i16, -7, -5, -4, -4, -5, -7, 0].as_ptr());
        let there = vld1q_s16([0i16, -1, -1, -1, -1, -1, -1, 0].as_ptr());
        let line = |v: int16x4_t| {
            let v = dc(v);
            let from = vsub_s16(v, vdup_lane_s16::<1>(v));
            let ends = vcombine_s16(vdup_lane_s16::<0>(from), vdup_lane_s16::<2>(from));
            let far = vandq_s16(vshlq_s16(vextq_s16::<4>(ends, ends), weak), there);
            vaddq_s16(vaddq_s16(vaddq_s16(vdupq_lane_s16::<1>(v), vdupq_n_s16(4)), vqdmulhq_s16(ends, strong)), far)
        };
        let (top, mid, low) = (line(near(three(-1), sides)), line(sides), line(near(below, sides)));
        let (a, z) = (vsubq_s16(top, mid), vsubq_s16(low, mid));
        let k = vget_low_s16(strong);
        let put = |y: isize, near: int16x8_t| vst1_u8(dst.offset(y * pitch), vqshrun_n_s16::<3>(near));
        put(0, vaddq_s16(mid, vqdmulhq_lane_s16::<0>(a, k)));
        put(1, vsraq_n_s16::<7>(vaddq_s16(mid, vqdmulhq_lane_s16::<1>(a, k)), z));
        put(2, vsraq_n_s16::<5>(vaddq_s16(mid, vqdmulhq_lane_s16::<2>(a, k)), z));
        put(3, vsraq_n_s16::<4>(vaddq_s16(mid, vqdmulhq_lane_s16::<3>(a, k)), z));
        put(4, vsraq_n_s16::<4>(vaddq_s16(mid, vqdmulhq_lane_s16::<3>(z, k)), a));
        put(5, vsraq_n_s16::<5>(vaddq_s16(mid, vqdmulhq_lane_s16::<2>(z, k)), a));
        put(6, vsraq_n_s16::<7>(vaddq_s16(mid, vqdmulhq_lane_s16::<1>(z, k)), a));
        put(7, vaddq_s16(mid, vqdmulhq_lane_s16::<0>(z, k)));
    }
}

/// The residual filter inside the plane of one macroblock (06, 6.4). `r`: rows of 8 `n` values; class and DC by row and column of
/// blocks, four to a row.
pub fn residual(r: &mut [i16; 1024], n: usize, class: &[u8; 16], dc: &[i32; 16], vertical: bool, horizontal: bool) {
    let mask = |p: usize, q: usize| {
        let (p1, q1) = (class[p], class[q]);
        if p1 == 3 && q1 == 3 {
            if ((dc[p] & 0xfff) - (dc[q] & 0xfff)).abs() > 32 { ALL } else { 0 }
        } else {
            EDGE_MASKS[usize::from(4 * p1 + q1)]
        }
    };
    let row = 8 * n;
    assert!(n == 2 || n == 4);
    // SAFETY: all blocks lie inside the 8n x 8n values.
    unsafe {
        let on = |v: Lanes, m: u32| Lanes(vandq_s16(v.0, vdupq_n_s16(m as u8 as i8 as i16)));
        let filter = |v: [Lanes; 4], m: u32| {
            let d = v[2] - v[1];
            let (outer, inner) = (d.round::<3>(), d.round::<2>());
            [v[0] + on(outer, m), v[1] + on(inner, m >> 8), v[2] - on(inner, m >> 16), v[3] - on(outer, m >> 24)]
        };
        let base = r.as_mut_ptr();
        if vertical {
            for y in 0..n {
                for x in 1..n {
                    let m = mask(4 * y + x - 1, 4 * y + x);
                    if m != 0 {
                        // Four samples each side come along, so that a whole transpose does it.
                        let p = base.add(8 * y * row + 8 * x - 4);
                        let mut c = turn::<8>(std::array::from_fn(|i| Lanes::load(p.add(i * row))));
                        [c[2], c[3], c[4], c[5]] = filter([c[2], c[3], c[4], c[5]], m);
                        for (i, v) in turn::<8>(c).into_iter().enumerate() {
                            v.store(p.add(i * row));
                        }
                    }
                }
            }
        }
        if horizontal {
            for y in 1..n {
                for x in 0..n {
                    let m = mask(4 * y + x - 4, 4 * y + x);
                    if m != 0 {
                        let p = base.add((8 * y - 2) * row + 8 * x);
                        let o = filter(std::array::from_fn(|i| Lanes::load(p.add(i * row))), m);
                        for (i, v) in o.into_iter().enumerate() {
                            v.store(p.add(i * row));
                        }
                    }
                }
            }
        }
    }
}

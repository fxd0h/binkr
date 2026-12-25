// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Inverse transform for the chroma that the CPU draws (05).
use std::arch::aarch64::*;

type Eight = [int16x8_t; 8];

/// Eight lines of eight frequencies at once (05, 5.2): `s[k]` holds frequency k of all lines. 16 bits that wrap.
#[inline(always)]
fn lines(s: Eight) -> Eight {
    // SAFETY: NEON is always there on this target.
    unsafe {
        let five_quarters = |v| vsraq_n_s16::<2>(v, v);
        let c = |v| vsubq_s16(vsubq_s16(v, vshrq_n_s16::<2>(v)), vshrq_n_s16::<4>(v));
        let d = |v| vsubq_s16(five_quarters(v), vshrq_n_s16::<4>(v));
        let (sum, dif) = (vaddq_s16(s[0], s[4]), vsubq_s16(s[0], s[4]));
        let big = vsraq_n_s16::<1>(five_quarters(s[2]), s[6]);
        let small = vsubq_s16(vshrq_n_s16::<1>(s[2]), five_quarters(s[6]));
        let even = [vaddq_s16(sum, big), vaddq_s16(dif, small), vsubq_s16(dif, small), vsubq_s16(sum, big)];
        let (p, t) = (vaddq_s16(s[3], s[5]), vsubq_s16(s[3], s[5]));
        let (m, j, n, r) = (vaddq_s16(s[1], p), vsubq_s16(s[1], p), vaddq_s16(t, s[7]), vsubq_s16(t, s[7]));
        let odd = [vsraq_n_s16::<2>(d(m), n), vaddq_s16(j, c(r)), vsubq_s16(c(j), r), vsubq_s16(vshrq_n_s16::<2>(m), d(n))];
        std::array::from_fn(|k| if k < 4 { vaddq_s16(even[k], odd[k]) } else { vsubq_s16(even[7 - k], odd[7 - k]) })
    }
}
#[inline(always)]
fn turned(r: Eight) -> Eight {
    // SAFETY: as above.
    unsafe {
        let shuffle =
            |r: Eight| -> Eight { std::array::from_fn(|i| if i & 1 == 0 { vzip1q_s16(r[i / 2], r[i / 2 + 4]) } else { vzip2q_s16(r[i / 2], r[i / 2 + 4]) }) };
        shuffle(shuffle(shuffle(r)))
    }
}
/// The rows of samples of a block; `c[8 h + v]` = horizontal frequency h, vertical v, and `c[0]` = 8 DC + 32.
#[inline]
pub fn inverse(c: &[i16; 64]) -> Eight {
    // SAFETY: eight loads of eight values inside the block.
    let rows: Eight = std::array::from_fn(|h| unsafe { vld1q_s16(c[8 * h..8 * h + 8].as_ptr()) });
    lines(turned(lines(rows))).map(|v| unsafe { vshrq_n_s16::<6>(v) })
}
/// # Safety
/// Eight rows of eight bytes at `to` must be writable.
#[inline]
pub unsafe fn store(rows: &Eight, to: *mut u8, pitch: isize) {
    for (y, &r) in rows.iter().enumerate() {
        vst1_u8(to.offset(y as isize * pitch), vqmovun_s16(r));
    }
}
/// # Safety
/// As [`store`], also readable.
#[inline]
pub unsafe fn add(rows: &Eight, to: *mut u8, pitch: isize) {
    for (y, &r) in rows.iter().enumerate() {
        let p = to.offset(y as isize * pitch);
        vst1_u8(p, vqmovun_s16(vreinterpretq_s16_u16(vaddw_u8(vreinterpretq_u16_s16(r), vld1_u8(p)))));
    }
}
/// Adds one value to all samples.
///
/// # Safety
/// As [`add`].
#[inline]
pub unsafe fn add_flat(v: i16, to: *mut u8, pitch: isize) {
    add(&[vdupq_n_s16(v); 8], to, pitch);
}
/// The average of a block (03, 3.4).
///
/// # Safety
/// Eight rows of eight bytes at `p` must be readable.
pub unsafe fn average(p: *const u8, pitch: isize) -> i32 {
    let r: [uint8x8_t; 8] = std::array::from_fn(|y| unsafe { vld1_u8(p.offset(y as isize * pitch)) });
    let pair = |i: usize| unsafe { vrhadd_u8(vrhadd_u8(r[i], r[i + 1]), vrhadd_u8(r[i + 2], r[i + 3])) };
    i32::from(vaddlv_u8(vrhadd_u8(pair(0), pair(4))))
}

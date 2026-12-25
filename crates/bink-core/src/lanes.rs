// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Eight 16-bit numbers that are added, subtracted and shifted like one, so that the formulas of the format can be written as they stand.
//! Everything wraps; the compiler joins shifts and sums into single instructions.
use std::arch::aarch64::*;
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy)]
pub struct Lanes(pub int16x8_t);

// SAFETY (all of this file): NEON belongs to every aarch64 target; the one load and the one store say what they need.
impl Add for Lanes {
    type Output = Lanes;
    #[inline(always)]
    fn add(self, other: Lanes) -> Lanes {
        Lanes(unsafe { vaddq_s16(self.0, other.0) })
    }
}
impl Sub for Lanes {
    type Output = Lanes;
    #[inline(always)]
    fn sub(self, other: Lanes) -> Lanes {
        Lanes(unsafe { vsubq_s16(self.0, other.0) })
    }
}
impl Mul<i16> for Lanes {
    type Output = Lanes;
    #[inline(always)]
    fn mul(self, factor: i16) -> Lanes {
        Lanes(unsafe { vmulq_n_s16(self.0, factor) })
    }
}
impl Lanes {
    #[inline(always)]
    pub fn all(v: i16) -> Lanes {
        Lanes(unsafe { vdupq_n_s16(v) })
    }
    /// Shift right, rounded down.
    #[inline(always)]
    pub fn shr<const N: i32>(self) -> Lanes {
        Lanes(unsafe { vshrq_n_s16::<N>(self.0) })
    }
    /// Shift right, rounded to the nearest.
    #[inline(always)]
    pub fn round<const N: i32>(self) -> Lanes {
        Lanes(unsafe { vrshrq_n_s16::<N>(self.0) })
    }
    /// # Safety
    /// Eight values must be readable.
    #[inline(always)]
    pub unsafe fn load(from: *const i16) -> Lanes {
        Lanes(unsafe { vld1q_s16(from) })
    }
    /// # Safety
    /// Eight values must be writable.
    #[inline(always)]
    pub unsafe fn store(self, to: *mut i16) {
        unsafe { vst1q_s16(to, self.0) }
    }
}
/// Sum and difference.
#[inline(always)]
pub fn butterfly(a: Lanes, b: Lanes) -> (Lanes, Lanes) {
    (a + b, a - b)
}

macro_rules! pairs {
    ($name:ident, $one:ident, $two:ident, $to:ident, $back:ident) => {
        #[inline(always)]
        fn $name(a: Lanes, b: Lanes) -> (Lanes, Lanes) {
            unsafe {
                let (a, b) = ($to(a.0), $to(b.0));
                (Lanes($back($one(a, b))), Lanes($back($two(a, b))))
            }
        }
    };
}
#[inline(always)]
unsafe fn same(v: int16x8_t) -> int16x8_t {
    v
}
pairs!(zip16, vzip1q_s16, vzip2q_s16, same, same);
pairs!(zip32, vzip1q_s32, vzip2q_s32, vreinterpretq_s32_s16, vreinterpretq_s16_s32);
pairs!(halves, vzip1q_s64, vzip2q_s64, vreinterpretq_s64_s16, vreinterpretq_s16_s64);

/// Rows become columns, but only the first `K` (2, 4 or 8) columns of the input are looked at; the other rows of the result are 0.
#[inline(always)]
pub fn turn<const K: usize>(r: [Lanes; 8]) -> [Lanes; 8] {
    let mut out = [Lanes::all(0); 8];
    // Columns 0 to 3 stand in the low halves, 4 to 7 in the high ones.
    let (a, b, c, d) = (zip16(r[0], r[1]), zip16(r[2], r[3]), zip16(r[4], r[5]), zip16(r[6], r[7]));
    let (low, high) = (zip32(a.0, b.0), zip32(c.0, d.0));
    (out[0], out[1]) = halves(low.0, high.0);
    if K > 2 {
        (out[2], out[3]) = halves(low.1, high.1);
    }
    if K > 4 {
        let (low, high) = (zip32(a.1, b.1), zip32(c.1, d.1));
        (out[4], out[5]) = halves(low.0, high.0);
        (out[6], out[7]) = halves(low.1, high.1);
    }
    out
}

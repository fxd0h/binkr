// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Where the time goes: only with the feature `clock`, else nothing of this is in the program.
//!
//! `lap(part)` gives the time since the lap before to `part`. `add(count, n)` counts events.
pub const PARTS: [&str; 11] = ["other", "heads", "predict luma", "predict chroma", "copy", "bits", "transform+add", "residual filter", "motion edges", "slopes+vertical", "horizontal"];
pub const HEADS: usize = 1;
pub const LUMA: usize = 2;
pub const CHROMA: usize = 3;
pub const COPY: usize = 4;
pub const BITS: usize = 5;
pub const TRANSFORM: usize = 6;
pub const RESIDUAL: usize = 7;
pub const EDGES: usize = 8;
pub const VERTICAL: usize = 9;
pub const HORIZONTAL: usize = 10;

pub const COUNTS: [&str; 23] = [
    "motion", "motion+residual", "skip", "intra", "copied", "untouched", "one 32x32", "four 16x16", "whole", "half x", "half y", "half both", "chroma whole", "chroma fraction",
    "coded blocks", "levels", "flat residual blocks", "empty residual planes", "blocks 4x4 corner", "vertical edges", "horizontal edges (16)", "slopes", "level slopes",
];
#[cfg(feature = "clock")]
pub mod live {
    pub static mut TIME: [u64; 11] = [0; 11];
    pub static mut COUNT: [u64; 23] = [0; 23];
    pub static mut LAST: u64 = 0;
}
#[inline(always)]
pub fn lap(_part: usize) {
    #[cfg(feature = "clock")]
    // SAFETY: the clock is for one thread.
    unsafe {
        let now: u64;
        std::arch::asm!("mrs {}, cntvct_el0", out(reg) now, options(nomem, nostack));
        live::TIME[_part] += now - live::LAST;
        live::LAST = now;
    }
}
#[inline(always)]
pub fn add(_count: usize, _n: usize) {
    #[cfg(feature = "clock")]
    // SAFETY: as in `lap`.
    unsafe {
        live::COUNT[_count] += _n as u64;
    }
}

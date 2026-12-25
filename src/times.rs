// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! What decoding costs beyond the thread that calls: for programs that compare the modes.
use std::sync::atomic::Ordering;

use bink_core::pool::{COUNT_TIME, HELPER_TIME};

/// Sums since the start of the program, over all decoders, in nanoseconds. They grow only while [`count_times`] is on.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Times {
    /// CPU time of the library's own threads. That of the calling thread is not in it.
    pub helpers: u64,
    /// Time the GPU worked, from its reports. A report comes a little after its picture.
    pub gpu: u64,
}

/// Turns the counting on or off. It is off at the start.
pub fn count_times(on: bool) {
    COUNT_TIME.store(on, Ordering::Relaxed);
}

pub fn times() -> Times {
    Times { helpers: HELPER_TIME.load(Ordering::Relaxed), gpu: crate::metal4::gpu_time::TOTAL.load(Ordering::Relaxed) }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `binkr`: Bink 2 video and Bink Audio decoder for Apple Silicon.
//!
//! A Rust API ([`Decoder`], [`BackendMode`], [`FrameView`], [`FrameTicket`]) and a small C API (`binkr_*`, in
//! `include/binkr.h`). The video core is the crate `bink-core`, the sound decoder the crate `bink-audio`; both
//! are parts of this repository.

#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
compile_error!("binkr is for macOS on Apple Silicon");

pub mod api;
pub mod c_api;
mod io;
pub mod metal4;
mod subtitles;
mod times;
pub mod types;

pub use api::Decoder;
pub use io::{file_length, Reader};
pub use metal4::ycbcr_metal4_shader;
pub use times::{count_times, times, Times};
pub use types::*;

/// Compiles the example in the README.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

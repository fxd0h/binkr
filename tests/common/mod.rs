// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Checks that the tests share. The made-up files come from `clip`.
#![allow(dead_code, unused_imports)]
mod clip;
use bink_core::chroma;
use binkr::{Decoder, FrameView, PlaneView};
pub use clip::*;

impl Clip {
    /// The same clip as a file in the build folder. It stays there and is written anew each time.
    pub fn file(&self, name: &str) -> std::path::PathBuf {
        let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::write(&path, &self.bytes).unwrap();
        path
    }
    /// Every sample of every plane that is shown.
    pub fn check(&self, frame: &FrameView, index: usize) {
        assert_eq!(frame.frame_index as usize, index);
        assert_eq!(frame.is_keyframe, index.is_multiple_of(self.wish.key_every));
        for (p, view) in planes(frame).into_iter().enumerate() {
            let there = p < 3 || (p == 3 && self.wish.alpha) || (p == 4 && self.wish.hdr);
            assert_eq!(view.is_some(), there, "plane {p}");
            let Some(view) = view else { continue };
            let size = |n: usize| (n + chroma(p)) >> chroma(p);
            assert_eq!((view.width as usize, view.height as usize), (size(self.wish.width), size(self.wish.height)));
            assert_eq!(view.data.len(), view.pitch * view.height as usize);
            let want = &self.pictures[index];
            let rows = view.data.chunks(view.pitch).zip(want.planes[p].chunks(want.pitch[p]));
            for (y, (a, b)) in rows.enumerate() {
                let w = view.width as usize;
                assert!(a[..w] == b[..w], "{:?}: frame {index} plane {p} row {y}", self.wish);
            }
        }
    }
    pub fn check_all(&self, decoder: &mut Decoder) {
        (0..self.wish.frames).for_each(|i| self.check(&decoder.decode_next_frame().unwrap(), i));
    }
}

/// Only if the caller says that there is no Metal 4 here are its tests left out; without that they fail.
pub fn no_metal() -> bool {
    let left_out = std::env::var_os("BINKR_TEST_NO_METAL").is_some();
    if left_out {
        eprintln!("LEFT OUT: BINKR_TEST_NO_METAL is set");
    }
    left_out
}

pub fn planes<'a, 'b>(f: &'b FrameView<'a>) -> [Option<&'b PlaneView<'a>>; 5] {
    [Some(&f.y), Some(&f.cr), Some(&f.cb), f.alpha.as_ref(), f.hdr.as_ref()]
}

/// FNV-1a of the shown samples, row by row.
pub fn hash(mut h: u64, view: &PlaneView) -> u64 {
    for row in view.data.chunks(view.pitch) {
        for &v in &row[..view.width as usize] {
            h = (h ^ u64::from(v)).wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}
pub const HASH_START: u64 = 0xcbf2_9ce4_8422_2325;

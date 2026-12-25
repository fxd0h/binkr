// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Just enough of the file (01, 1.1) to walk through the video packets.
use crate::Setup;

pub struct File<'a> {
    data: &'a [u8],
    pub setup: Setup,
    tracks: usize,
    /// Position and key mark of each frame, and the end.
    frames: Vec<u32>,
}
impl<'a> File<'a> {
    pub fn new(data: &'a [u8]) -> Option<File<'a>> {
        let word = |at: usize| Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?));
        if data.get(..3)? != b"KB2" {
            return None;
        }
        let revision = data[3];
        let (frames, width, height, flags, tracks) = (word(8)? as usize, word(20)?, word(24)?, word(36)?, word(40)? as usize);
        let table = 44 + if matches!(revision, b'j'..=b'n') { 4 } else { 0 } + tracks.checked_mul(12)?;
        let frames = (0..frames.checked_add(1)?).map(|i| word(table + 4 * i)).collect::<Option<_>>()?;
        let setup = Setup { width: width as usize, height: height as usize, revision, flags, alpha: flags >> 20 & 1 == 1, hdr: false };
        Some(File { data, setup, tracks, frames })
    }
    pub fn len(&self) -> usize {
        self.frames.len() - 1
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The video packet of a frame, and whether it is a key frame. The audio stands before it.
    pub fn video(&self, i: usize) -> Option<(&'a [u8], bool)> {
        let (from, to) = (self.frames[i], self.frames[i + 1]);
        let mut frame = self.data.get((from & !1) as usize..(to & !1) as usize)?;
        for _ in 0..self.tracks {
            let n = u32::from_le_bytes(frame.get(..4)?.try_into().ok()?) as usize;
            frame = frame.get(4..)?.get(n..)?;
        }
        Some((frame, from & 1 == 1))
    }
}

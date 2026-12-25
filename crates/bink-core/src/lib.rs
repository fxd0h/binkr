// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! A Bink 2 video decoder core (revisions f to n) for Apple Silicon. See `DESIGN.md`; "(04, 4.3)" in a comment names a part and
//! section of the format contract that the code was written from.
//!
//! Proven against real files by the contract's authors: revisions j and n, 4 or 8 slices, frame flag bits 13, 17 and 18 set, alpha. Written from
//! the contract but never seen in a file, tested here only against `plain`: HDR, 1 to 3 slices, revisions f to i and k to m, bit 17 = 0, and bit 18 = 0
//! with its residual filter and narrow DC range.
pub mod bits;
pub mod clock;
pub mod container;
pub mod lanes;
pub mod maker;
pub mod motion;
pub mod plain;
pub mod pool;
pub mod smooth;
pub mod syntax;
pub mod tables;
pub mod transform;
pub mod walk;

pub use walk::Decoder;

/// What the file header says about the video.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    pub width: usize,
    pub height: usize,
    /// The revision letter, `b'n'`.
    pub revision: u8,
    /// The header's flags; the two lowest bits choose the number of slices.
    pub flags: u32,
    pub alpha: bool,
    pub hdr: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The size or the revision is not supported.
    Setup,
    /// A plane is smaller than `Layout` asks for.
    Plane,
    /// The packet is shorter than its head.
    Short,
    /// Frame flag bit 13 is 0 (01, 1.4).
    Refused,
    SlicePosition,
    Quantiser,
    Vector,
    /// The data go on after the end of the packet.
    PastEnd,
}

/// Sizes that follow from the header, and what the core asks of the buffers.
#[derive(Clone, Debug)]
pub struct Layout {
    pub mb_cols: usize,
    pub mb_rows: usize,
    /// Size of the drawn luma: the width a multiple of 32, the height of 16 (01, 1.3).
    pub drawn_width: usize,
    pub drawn_height: usize,
    /// First macroblock row and number of rows of each slice. Slices without rows can exist in low pictures.
    pub slices: Vec<(usize, usize)>,
    pub planes: usize,
}

impl Layout {
    pub fn new(s: &Setup) -> Result<Layout, Error> {
        // A picture of one drawn row of quarters has no place for the vertical filter (04, 4.3).
        if s.width == 0 || s.height <= 16 || s.width > 16384 || s.height > 16384 || !(b'f'..=b'n').contains(&s.revision) {
            return Err(Error::Setup);
        }
        let (mb_cols, mb_rows) = (s.width.div_ceil(32), s.height.div_ceil(32));
        let full = 32 * mb_rows;
        // (01, 1.3)
        let slices = match s.revision {
            b'f' | b'g' => {
                let first = if s.revision == b'g' { full / 2 } else { s.height.div_ceil(2) + 16 } / 32;
                let first = first.min(mb_rows);
                if s.revision == b'g' && full < 128 { vec![(0, mb_rows)] } else { vec![(0, first), (first, mb_rows - first)] }
            }
            _ => {
                let n = if full < 128 { 1 } else { [2, 3, 4, 8][s.flags as usize & 3] };
                let mut at = 0;
                (0..n)
                    .map(|i| {
                        let (rest, k) = (full - 32 * at, n - i);
                        let rows = if k == 1 { rest / 32 } else { (rest + 32 * k - 1) / k / 32 };
                        at += rows;
                        (at - rows, rows)
                    })
                    .collect()
            }
        };
        Ok(Layout { mb_cols, mb_rows, drawn_width: 32 * mb_cols, drawn_height: s.height.next_multiple_of(16), slices, planes: if s.hdr { 5 } else if s.alpha { 4 } else { 3 } })
    }
    /// Bytes before the data of the first slice (01, 1.2).
    pub fn head(&self) -> usize {
        4 * self.slices.len().max(2)
    }
    /// Rows a plane must have. More than are drawn: averages of undrawn blocks are taken there (03, 3.5).
    pub fn rows(&self, plane: usize) -> usize {
        32 * self.mb_rows >> chroma(plane)
    }
    /// The smallest pitch; it must be a multiple of 64 (chroma: 16).
    pub fn columns(&self, plane: usize) -> usize {
        self.drawn_width >> chroma(plane)
    }
    /// A pitch that keeps the rows of two pictures out of the same cache sets.
    pub fn good_pitch(&self, plane: usize) -> usize {
        let p = self.columns(plane).next_multiple_of(64);
        if p % 1024 == 0 { p + 64 } else { p }
    }
}

/// 1 for the two chroma planes, which have half the size: the shift from luma to plane positions.
pub fn chroma(plane: usize) -> usize {
    usize::from(plane == 1 || plane == 2)
}

/// Planes in the order of the file: luma, first chroma, second chroma, alpha, HDR. Planes that do not exist are empty.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Picture {
    pub planes: [Vec<u8>; 5],
    pub pitch: [usize; 5],
}
impl Picture {
    pub fn new(l: &Layout, s: &Setup) -> Picture {
        let mut p = Picture::default();
        for i in 0..5 {
            if i < 3 || (i == 3 && s.alpha) || (i == 4 && s.hdr) {
                p.pitch[i] = l.good_pitch(i);
                p.planes[i] = vec![0; p.pitch[i] * l.rows(i)];
            }
        }
        p
    }
    pub fn views(&self) -> Views<'_> {
        Views { planes: std::array::from_fn(|i| &self.planes[i][..]), pitch: self.pitch }
    }
    pub fn views_mut(&mut self) -> ViewsMut<'_> {
        ViewsMut { planes: self.planes.each_mut().map(|p| &mut p[..]), pitch: self.pitch }
    }
}
/// The picture before, read only.
#[derive(Clone, Copy)]
pub struct Views<'a> {
    pub planes: [&'a [u8]; 5],
    pub pitch: [usize; 5],
}
/// The picture that is written.
pub struct ViewsMut<'a> {
    pub planes: [&'a mut [u8]; 5],
    pub pitch: [usize; 5],
}

/// FNV-1a over rows, eight bytes at a time: the hash that `judge` prints and the tests compare.
pub fn hash_plane(data: &[u8], pitch: usize, width: usize, height: usize) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for row in data.chunks(pitch).take(height) {
        for c in row[..width].chunks(8) {
            let mut b = [0; 8];
            b[..c.len()].copy_from_slice(c);
            h = (h ^ u64::from_le_bytes(b)).wrapping_mul(0x100_0000_01b3);
            h ^= h >> 32;
        }
    }
    h
}

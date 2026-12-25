// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Where the bytes come from: a file, memory, or a reader of the caller.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use crate::types::BinkrError;

/// Gives the bytes of a file that lies somewhere else: in an archive, behind a network, in pieces.
pub trait Reader: Send {
    /// Fills `into` from position `at` on and says how many bytes it gave. Fewer than asked for are fine, then the rest is
    /// asked for; 0 is the end.
    fn read_at(&mut self, at: u64, into: &mut [u8]) -> std::io::Result<usize>;
}

/// Memory of the caller, used in place.
pub struct Lent(*const u8, usize);
// SAFETY: only read, and the caller promised that nobody writes there (`DataSource::lent`).
unsafe impl Send for Lent {}

pub enum DataSource {
    File(File),
    Memory(Vec<u8>),
    Lent(Lent),
    Reader(Box<dyn Reader>),
}

/// Bytes at the start of a file that tell its length.
pub const LENGTH_HEAD: usize = 8;

/// The length of a whole file by its first bytes. `None` if there are fewer than eight, or if they are not those of a Bink 2 file.
pub fn file_length(first: &[u8]) -> Option<u64> {
    let (head, _) = first.split_first_chunk::<LENGTH_HEAD>()?;
    let [b'K', b'B', b'2', _, a, b, c, d] = *head else { return None };
    Some(u64::from(u32::from_le_bytes([a, b, c, d])) + LENGTH_HEAD as u64)
}

fn io(e: std::io::Error) -> BinkrError {
    BinkrError::Io(e.to_string())
}

fn truncated() -> BinkrError {
    BinkrError::Io("truncated read".to_string())
}

fn fill(reader: &mut dyn Reader, mut at: u64, mut into: &mut [u8]) -> Result<(), BinkrError> {
    while !into.is_empty() {
        match reader.read_at(at, into).map_err(io)? {
            0 => return Err(truncated()),
            n => {
                // One that claims more than it was asked for has filled it.
                let n = n.min(into.len());
                into = &mut into[n..];
                at += n as u64;
            }
        }
    }
    Ok(())
}

impl DataSource {
    /// Opens a file, or with `preload` reads all of it at once. Also gives the size.
    pub fn open_file(path: &Path, preload: bool) -> Result<(Self, u64), BinkrError> {
        let mut file = File::open(path).map_err(io)?;
        if preload {
            let mut data = Vec::new();
            file.read_to_end(&mut data).map_err(io)?;
            return Ok(Self::from_bytes(data));
        }
        let size = file.metadata().map_err(io)?.len();
        Ok((Self::File(file), size))
    }

    pub fn from_bytes(data: Vec<u8>) -> (Self, u64) {
        let size = data.len() as u64;
        (Self::Memory(data), size)
    }

    /// # Safety
    /// `len` bytes at `data` can be read, and nobody writes to them, as long as the source lives.
    pub unsafe fn lent(data: *const u8, len: usize) -> (Self, u64) {
        (Self::Lent(Lent(data, len)), len as u64)
    }

    /// The size is taken from the first bytes.
    pub fn reader(mut reader: Box<dyn Reader>) -> Result<(Self, u64), BinkrError> {
        let mut head = [0; LENGTH_HEAD];
        fill(&mut *reader, 0, &mut head)?;
        let size = file_length(&head).ok_or(BinkrError::UnsupportedFormat)?;
        Ok((Self::Reader(reader), size))
    }

    /// The whole of what lies in memory.
    fn memory(&self) -> Option<&[u8]> {
        match self {
            Self::File(_) | Self::Reader(_) => None,
            Self::Memory(data) => Some(data),
            // SAFETY: promised to `lent`.
            Self::Lent(Lent(data, len)) => Some(unsafe { std::slice::from_raw_parts(*data, *len) }),
        }
    }

    /// Makes the bytes of `range` ready for [`DataSource::bytes`]. `buf` is the room for those of a file.
    pub fn load(&mut self, range: &Range<u64>, buf: &mut Vec<u8>) -> Result<(), BinkrError> {
        match self {
            Self::File(f) => {
                buf.resize((range.end - range.start) as usize, 0);
                f.seek(SeekFrom::Start(range.start)).map_err(io)?;
                f.read_exact(buf).map_err(|e| match e.kind() {
                    std::io::ErrorKind::UnexpectedEof => truncated(),
                    _ => io(e),
                })
            }
            Self::Reader(r) => {
                buf.resize((range.end - range.start) as usize, 0);
                fill(&mut **r, range.start, buf)
            }
            _ if self.memory().is_none_or(|data| range.end > data.len() as u64) => Err(truncated()),
            _ => Ok(()),
        }
    }

    /// The bytes that the last `load` made ready, with the same arguments.
    pub fn bytes<'a>(&'a self, range: &Range<u64>, buf: &'a [u8]) -> &'a [u8] {
        match self.memory() {
            None => buf,
            Some(data) => data.get(range.start as usize..range.end as usize).unwrap_or(&[]),
        }
    }
}

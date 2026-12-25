//! Where the bytes come from: a file, or memory.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use crate::types::BinkrError;

pub enum DataSource {
    File(File),
    Memory(Vec<u8>),
}

fn io(e: std::io::Error) -> BinkrError {
    BinkrError::Io(e.to_string())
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

    /// Makes the bytes of `range` ready for [`DataSource::bytes`]. `buf` is the room for those of a file.
    pub fn load(&mut self, range: &Range<u64>, buf: &mut Vec<u8>) -> Result<(), BinkrError> {
        let truncated = || BinkrError::Io("truncated read".to_string());
        match self {
            Self::File(f) => {
                buf.resize((range.end - range.start) as usize, 0);
                f.seek(SeekFrom::Start(range.start)).map_err(io)?;
                f.read_exact(buf).map_err(|e| match e.kind() {
                    std::io::ErrorKind::UnexpectedEof => truncated(),
                    _ => io(e),
                })
            }
            Self::Memory(data) if range.end > data.len() as u64 => Err(truncated()),
            Self::Memory(_) => Ok(()),
        }
    }

    /// The bytes that the last `load` made ready, with the same arguments.
    pub fn bytes<'a>(&'a self, range: &Range<u64>, buf: &'a [u8]) -> &'a [u8] {
        match self {
            Self::File(_) => buf,
            Self::Memory(data) => data.get(range.start as usize..range.end as usize).unwrap_or(&[]),
        }
    }
}

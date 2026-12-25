// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Input for the judge and a hash that others can check with `shasum -a 256`.
//!
//! A *packet file* is this crate's own plain list: the text `PKTAUDIO`, then little-endian
//! 32-bit numbers: rate, channels, packet count, and per packet its length followed by its bytes.

use crate::format::{Revision, Setup};

pub struct Track {
    pub setup: Setup,
    /// Byte ranges in the file.
    pub packets: Vec<std::ops::Range<usize>>,
}

fn number(file: &[u8], at: usize) -> Result<usize, String> {
    let b = file.get(at..).and_then(|b| b.first_chunk::<4>()).ok_or(format!("file ends at byte {at}"))?;
    Ok(u32::from_le_bytes(*b) as usize)
}

pub fn list(file: &[u8]) -> Result<Vec<Track>, String> {
    if file.starts_with(b"PKTAUDIO") {
        let setup = Setup::new(number(file, 8)? as u32, number(file, 12)? as u32);
        let count = number(file, 16)?;
        let mut packets = Vec::new();
        let mut at = 20;
        for _ in 0..count {
            let len = number(file, at)?;
            let end = (at + 4).checked_add(len).filter(|&e| e <= file.len()).ok_or("packet past the end")?;
            packets.push(at + 4..end);
            at = end;
        }
        return Ok(vec![Track { setup, packets }]);
    }
    if matches!(file.first_chunk::<4>(), Some(b"KB2n" | b"KB2j")) {
        return container(file);
    }
    Err("neither a packet file nor a container of a known revision".into())
}

/// Most output bytes of one packet that a container's track entry can allow.
const ENTRY_CAP: usize = 1 << 24;

/// The container of §10. Every offset and length is checked against its frame and the file.
fn container(file: &[u8]) -> Result<Vec<Track>, String> {
    let (frames, flags, count) = (number(file, 8)?, number(file, 36)?, number(file, 40)?);
    let index = 48 + 12 * count;
    if index + 4 * (frames + 1) > file.len() {
        return Err("header announces more than the file holds".into());
    }
    let mut tracks = Vec::with_capacity(count);
    for t in 0..count {
        let format = number(file, 48 + 4 * count + 4 * t)?;
        if format >> 28 & 1 == 0 {
            return Err(format!("track {t}: not a cosine transform track, not supported"));
        }
        let setup = Setup {
            rate: (format & 0xffff) as u32,
            channels: 1 + (format >> 29 & 1) as u32,
            revision: if flags >> 18 & 1 == 1 { Revision::Second } else { Revision::First },
            max_bytes: number(file, 48 + 4 * t)?.min(ENTRY_CAP),
        };
        tracks.push(Track { setup, packets: Vec::new() });
    }
    let mut start = number(file, index)? & !1;
    if start < index + 4 * (frames + 1) {
        return Err("first frame lies inside the index".into());
    }
    for f in 0..frames {
        let end = number(file, index + 4 * (f + 1))? & !1;
        if end < start || end > file.len() {
            return Err(format!("frame {f}: bad offset"));
        }
        let frame = &file[..end];
        let mut at = start;
        for (t, track) in tracks.iter_mut().enumerate() {
            let len = number(frame, at)?;
            at += 4;
            if len > end - at {
                return Err(format!("frame {f}, track {t}: packet past the frame's end"));
            }
            if len > 0 {
                track.packets.push(at..at + len);
            }
            at += len;
        }
        start = end;
    }
    Ok(tracks)
}

/// SHA-256 from the system library.
#[cfg(target_os = "macos")]
pub fn sha256(data: &[u8]) -> String {
    extern "C" {
        fn CC_SHA256_Init(c: *mut u64) -> i32;
        fn CC_SHA256_Update(c: *mut u64, data: *const u8, len: u32) -> i32;
        fn CC_SHA256_Final(md: *mut u8, c: *mut u64) -> i32;
    }
    let (mut state, mut sum) = ([0u64; 32], [0u8; 32]);
    // SAFETY: the state has more room than the library's context (104 bytes), the sum its 32.
    unsafe {
        CC_SHA256_Init(state.as_mut_ptr());
        for part in data.chunks(1 << 30) {
            CC_SHA256_Update(state.as_mut_ptr(), part.as_ptr(), part.len() as u32);
        }
        CC_SHA256_Final(sum.as_mut_ptr(), state.as_mut_ptr());
    }
    sum.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tracks, two frames; the second track has no packet in the second frame.
    fn clip() -> Vec<u8> {
        let mut f = b"KB2n".to_vec();
        let mut put = |v: u32| f.extend(v.to_le_bytes());
        [0, 2, 0, 2, 64, 64, 30, 1, 1 << 18, 2, 0].into_iter().for_each(&mut put);
        [7680, 3840, 0x7000 << 16 | 48_000, 0x1000 << 16 | 48_000, 0, 1].into_iter().for_each(&mut put);
        let first = 48 + 24 + 12;
        [first | 1, first + 28, first + 44].into_iter().for_each(&mut put);
        [4, 0x0101_0101, 8, 1, 2, 0xaaaa_aaaa, 0xbbbb_bbbb].into_iter().for_each(&mut put);
        [4, 0x0202_0202, 0, 0xcccc_cccc].into_iter().for_each(&mut put);
        f
    }

    #[test]
    fn container_packets() {
        let f = clip();
        let t = list(&f).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].setup.channels, t[0].setup.rate, t[0].setup.max_bytes), (2, 48_000, 7680));
        assert_eq!((t[1].setup.channels, t[1].setup.revision), (1, Revision::Second));
        assert_eq!(t[0].packets.iter().map(|r| &f[r.clone()]).collect::<Vec<_>>(), [&[1u8; 4], &[2u8; 4]]);
        assert_eq!(t[1].packets, [84 + 12..84 + 20]);
    }

    /// Cut anywhere, or with any byte set to 255: an error or a list, never a panic.
    #[test]
    fn damaged_containers() {
        let f = clip();
        for n in 0..f.len() {
            assert!(list(&f[..n]).is_err());
            let mut g = f.clone();
            g[n] = 255;
            if let Ok(tracks) = list(&g) {
                assert!(tracks.iter().flat_map(|t| &t.packets).all(|r| r.end <= g.len()));
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn known_hash() {
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! For programs that bring their own memory and files: planes, readers, key frames, colour, and the sound apart from the picture.
mod common;
use binkr::{file_length, BackendMode, BinkrError, ColourFactors, Decoder, OpenConfig, PlaneMut, PlanesMut, Reader};
use common::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const ALL: Wish = Wish { alpha: true, hdr: true, tracks: 2, ..PLAIN };
const FILL: u8 = 0xa5;

fn open(c: &Clip, config: OpenConfig) -> Decoder {
    Decoder::from_bytes(c.bytes.clone(), config).unwrap()
}

/// Planes of the caller that hold not one byte more than they must, with a pitch of its own for each.
struct Mine {
    bytes: Vec<Vec<u8>>,
    pitch: [usize; 5],
}

impl Mine {
    fn size(d: &Decoder, p: usize) -> (usize, usize) {
        let half = bink_core::chroma(p);
        (d.info().buf_width as usize >> half, d.info().buf_height as usize >> half)
    }
    fn new(d: &Decoder, spare: usize) -> Self {
        let pitch = std::array::from_fn(|p| Self::size(d, p).0 + spare * (p + 1));
        let bytes = (0..5).map(|p| vec![FILL; pitch[p] * (Self::size(d, p).1 - 1) + Self::size(d, p).0]).collect();
        Self { bytes, pitch }
    }
    fn planes(&mut self) -> PlanesMut<'_> {
        let mut all = self.bytes.iter_mut().zip(self.pitch).map(|(data, pitch)| PlaneMut { data, pitch });
        PlanesMut { planes: std::array::from_fn(|_| all.next()) }
    }
    /// The whole drawn size against the reference, and the bytes between the rows.
    fn check(&self, c: &Clip, d: &Decoder, index: usize, which: &[usize]) {
        for p in 0..5 {
            let (width, height) = Self::size(d, p);
            let want = &c.pictures[index];
            for y in 0..height {
                let row = &self.bytes[p][y * self.pitch[p]..];
                if !which.contains(&p) {
                    assert!(row[..width].iter().all(|&v| v == FILL), "plane {p} was written");
                    continue;
                }
                assert!(row[..width] == want.planes[p][y * want.pitch[p]..][..width], "frame {index} plane {p} row {y}");
                assert!(row[width..row.len().min(self.pitch[p])].iter().all(|&v| v == FILL), "plane {p} row {y}: written behind the row");
            }
        }
    }
}

#[test]
fn planes_of_the_caller() {
    let modes = if no_metal() { &[BackendMode::Cpu][..] } else { &[BackendMode::Cpu, BackendMode::Metal4, BackendMode::Hybrid, BackendMode::Adaptive] };
    for &backend in modes {
        for (width, height) in [(200, 136), (33, 40), (100, 48)] {
            let c = clip(Wish { width, height, ..ALL });
            let mut d = open(&c, OpenConfig { backend, ..Default::default() });
            for i in 0..c.wish.frames {
                // New memory each time, freed at once: the next picture must not need it.
                let mut mine = Mine::new(&d, i * 7);
                let ticket = d.decode_next_frame_into(&mut mine.planes()).unwrap();
                assert_eq!(ticket.frame_index as usize, i);
                mine.check(&c, &d, i, &[0, 1, 2, 3, 4]);
            }
        }
    }
}

#[test]
fn planes_that_are_missing_or_too_small() {
    let c = clip(ALL);
    let mut d = open(&c, OpenConfig::default());
    let mut mine = Mine::new(&d, 3);
    let ticket = d.submit_next_frame().unwrap();
    for p in 0..5 {
        for narrow in [false, true] {
            let mut to = mine.planes();
            let plane = to.planes[p].as_mut().unwrap();
            if narrow {
                plane.pitch = Mine::size(&d, p).0 - 1;
            } else {
                let short = plane.data.len() - 1;
                plane.data = &mut std::mem::take(&mut plane.data)[..short];
            }
            assert!(matches!(d.copy_frame(ticket, &mut to), Err(BinkrError::BadPlane)));
            mine.check(&c, &d, 0, &[]);
        }
    }
    let mut to = mine.planes();
    (to.planes[1], to.planes[4]) = (None, None);
    d.copy_frame(ticket, &mut to).unwrap();
    mine.check(&c, &d, 0, &[0, 2, 3]);
    // An old ticket.
    d.submit_next_frame().unwrap();
    d.submit_next_frame().unwrap();
    assert!(matches!(d.copy_frame(ticket, &mut mine.planes()), Err(BinkrError::DecodeFailed)));
}

#[test]
fn alpha_left_out() {
    let c = clip(Wish { hdr: false, ..ALL });
    let mut d = open(&c, OpenConfig { leave_out_alpha: true, ..Default::default() });
    assert!(!d.info().has_alpha);
    for i in 0..c.wish.frames {
        let mut mine = Mine::new(&d, 5);
        let ticket = d.decode_next_frame_into(&mut mine.planes()).unwrap();
        mine.check(&c, &d, i, &[0, 1, 2]);
        assert!(d.acquire_frame(ticket, true).unwrap().alpha.is_none());
    }
}

/// Gives a file in small pieces, and counts how many of its kind are alive and what was read.
struct Pieces {
    bytes: Vec<u8>,
    most: usize,
    read: Arc<AtomicUsize>,
    alive: Arc<AtomicUsize>,
}
impl Reader for Pieces {
    fn read_at(&mut self, at: u64, into: &mut [u8]) -> std::io::Result<usize> {
        let rest = self.bytes.get(at as usize..).unwrap_or(&[]);
        let n = into.len().min(rest.len()).min(self.most);
        into[..n].copy_from_slice(&rest[..n]);
        self.read.fetch_add(n, Ordering::Relaxed);
        Ok(n)
    }
}
impl Drop for Pieces {
    fn drop(&mut self) {
        self.alive.fetch_sub(1, Ordering::Relaxed);
    }
}

#[test]
fn a_reader() {
    let c = clip(ALL);
    let (read, alive) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let open = |bytes: &[u8], most| {
        alive.fetch_add(1, Ordering::Relaxed);
        let reader = Pieces { bytes: bytes.to_vec(), most, read: read.clone(), alive: alive.clone() };
        Decoder::from_reader(Box::new(reader), OpenConfig::default())
    };
    for most in [1000, usize::MAX] {
        // More behind the end does not matter: an archive goes on there.
        let longer = [&c.bytes[..], &[7; 99]].concat();
        c.check_all(&mut open(&longer, most).unwrap());
    }
    assert!(matches!(open(&c.bytes[..6], 99), Err(BinkrError::Io(_))));
    assert!(matches!(open(&c.bytes[..50], 99), Err(BinkrError::Io(_))));
    assert!(matches!(open(&[0; 100], 99), Err(BinkrError::UnsupportedFormat)));
    // A file that ends early: an error at the frame, the ones before it are good.
    let mut d = open(&c.bytes[..c.starts[2] + 9], 99).unwrap();
    c.check(&d.decode_next_frame().unwrap(), 0);
    c.check(&d.decode_next_frame().unwrap(), 1);
    assert!(matches!(d.decode_next_frame(), Err(BinkrError::Io(_))));
    drop(d);
    assert_eq!(alive.load(Ordering::Relaxed), 0, "every reader is dropped, also after a failed opening");

    // The sound alone reads the sound alone.
    let mut d = open(&c.bytes, usize::MAX).unwrap();
    read.store(0, Ordering::Relaxed);
    let samples = d.sound_samples(0, 1).unwrap();
    let mut pcm = vec![0; samples];
    assert_eq!(d.decode_sound(0, 1, &mut pcm).unwrap(), 2 * samples);
    assert_eq!(read.load(Ordering::Relaxed), 4 + 4 + c.sound[0][1].len());
}

#[test]
fn memory_in_place() {
    let c = clip(ALL);
    assert_eq!(file_length(&c.bytes), Some(c.bytes.len() as u64));
    assert_eq!((file_length(&c.bytes[..7]), file_length(b"KB3n\0\0\0\0")), (None, None));
    for len in [None, Some(c.bytes.len())] {
        // SAFETY: the clip outlives the decoder and does not change.
        c.check_all(&mut unsafe { Decoder::from_memory(c.bytes.as_ptr(), len, OpenConfig::default()) }.unwrap());
    }
    let short = unsafe { Decoder::from_memory(c.bytes.as_ptr(), Some(60), OpenConfig::default()) };
    assert!(matches!(short, Err(BinkrError::InvalidHeader)));
}

#[test]
fn key_frames() {
    let c = clip(Wish { frames: 11, key_every: 4, ..PLAIN });
    let d = open(&c, OpenConfig::default());
    let near = [0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8, 8, 8];
    for f in 0..13u32 {
        assert_eq!(d.is_key_frame(f), f < 11 && f % 4 == 0);
        assert_eq!(d.key_frame_before(f), Some(f.min(10) / 4 * 4));
        assert_eq!(d.nearest_key_frame(f), Some(near[f as usize]), "frame {f}");
    }
    // The mark of the first frame taken away: nothing before frame 4 can be started from.
    let mut bytes = c.bytes.clone();
    bytes[4 * 12] &= !1;
    let d = Decoder::from_bytes(bytes, OpenConfig::default()).unwrap();
    assert_eq!((d.key_frame_before(3), d.nearest_key_frame(0), d.nearest_key_frame(3)), (None, Some(4), Some(4)));
}

#[test]
fn colour() {
    let c = clip(PLAIN);
    for (flag, want) in [(0, ColourFactors::LIMITED), (0x10, ColourFactors::FULL)] {
        let mut bytes = c.bytes.clone();
        bytes[4 * 9] |= flag;
        let d = Decoder::from_bytes(bytes, OpenConfig::default()).unwrap();
        assert_eq!((d.colour_factors(), d.custom_colour()), (want, false));
    }
    // Black and white stay what they are.
    for (f, black, white) in [(ColourFactors::LIMITED, 16.0, 235.0), (ColourFactors::FULL, 0.0, 255.0)] {
        for i in 0..3 {
            let grey = |y: f32| f.luma[i] * y / 255.0 + (f.cr[i] + f.cb[i]) * 128.0 / 255.0 + f.add[i];
            assert!(grey(black).abs() < 0.005 && (grey(white) - 1.0).abs() < 0.005, "{} {}", grey(black), grey(white));
        }
    }
}

/// The sound as the picture brings it, all frames after another.
fn with_pictures(c: &Clip, track: usize) -> Vec<Vec<i16>> {
    let mut d = open(c, OpenConfig::default());
    let mut pcm = vec![0; 1 << 17];
    let mut one = |_| {
        d.submit_next_frame().unwrap();
        let n = d.decode_audio_track(track, &mut pcm).unwrap();
        pcm[..n / 2].to_vec()
    };
    (0..c.wish.frames).map(&mut one).collect()
}

fn sound(d: &mut Decoder, frame: usize, track: usize) -> Vec<i16> {
    let mut pcm = vec![0; d.sound_samples(frame as u32, track).unwrap()];
    assert_eq!(d.decode_sound(frame as u32, track, &mut pcm).unwrap(), 2 * pcm.len());
    pcm
}

#[test]
fn sound_apart_from_the_picture() {
    let c = clip(Wish { frames: 12, ..ALL });
    let want: Vec<_> = (0..2).map(|t| with_pictures(&c, t)).collect();
    assert!(want.iter().flatten().flatten().filter(|v| **v != 0).count() > 10_000);
    let mut d = open(&c, OpenConfig { separate_sound: true, looping: true, ..Default::default() });
    // The sound runs three frames ahead, while the picture seeks, loops and shows what it should.
    for i in 0..c.wish.frames {
        assert_eq!(sound(&mut d, i, 0), want[0][i], "frame {i}");
        if i >= 3 {
            let picture = (i - 3) * 5 % 12;
            d.seek_frame(picture as u32 / 4 * 4).unwrap();
            (picture / 4 * 4..=picture).for_each(|f| c.check(&d.decode_next_frame().unwrap(), f));
        }
        assert_eq!(sound(&mut d, i, 1), want[1][i], "frame {i}");
    }
    // Again from the start: the same samples only after a restart.
    d.restart_sound();
    assert!((0..12).all(|i| sound(&mut d, i, 0) == want[0][i]));
    assert!(matches!(d.sound_samples(12, 0), Err(BinkrError::EndOfStream)));
    assert!(matches!(d.sound_samples(0, 2), Err(BinkrError::InvalidTrack)));
}

#[test]
fn damaged_sound_lengths() {
    let c = clip(ALL);
    for length in [u32::MAX, 1 << 20, c.bytes.len() as u32] {
        let mut bytes = c.bytes.clone();
        bytes[c.starts[1]..][..4].copy_from_slice(&length.to_le_bytes());
        let mut d = Decoder::from_bytes(bytes, OpenConfig { separate_sound: true, ..Default::default() }).unwrap();
        assert!(d.sound_samples(0, 0).is_ok());
        assert!(d.sound_samples(1, 0).is_err() && d.decode_sound(1, 1, &mut [0; 8]).is_err());
        assert!(d.sound_samples(2, 0).is_ok());
    }
}

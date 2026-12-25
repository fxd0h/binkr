// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The Rust API on made-up files, pictures and sound in ordinary memory.
mod common;
use binkr::{BinkrError, Decoder, OpenConfig};
use common::*;

fn open(c: &Clip) -> Decoder {
    Decoder::from_bytes(c.bytes.clone(), OpenConfig::default()).unwrap()
}

#[test]
fn pictures_equal_the_reference() {
    let sizes = [(32, 17), (33, 31), (100, 48), (200, 136), (330, 300), (256, 128)];
    for (i, (width, height)) in sizes.into_iter().cycle().take(30).enumerate() {
        let revision = *b"njnnjnfghikm".get(i % 12).unwrap();
        let c =
            clip(Wish { revision, width, height, slices: i as u32 % 4, alpha: i % 3 == 1, hdr: i % 5 == 2, frames: 6, seed: i as u64, tracks: i % 3, ..PLAIN });
        let mut d = open(&c);
        let info = *d.info();
        assert_eq!((info.width, info.height, info.frame_count), (width as u32, height as u32, 6));
        assert_eq!((info.fps_num, info.fps_den, info.audio_track_count), (30, 1, i as u32 % 3));
        assert_eq!((info.max_hdr_nits, info.hdr_exposure), if c.wish.hdr { (1000.0, 1.5) } else { (0.0, 1.0) });
        c.check_all(&mut d);
        assert!(matches!(d.decode_next_frame(), Err(BinkrError::EndOfStream)));
    }
}

#[test]
fn file_and_preloaded_file() {
    let c = clip(Wish { tracks: 1, ..PLAIN });
    let path = c.file("api.bk2");
    for preload_all in [false, true] {
        c.check_all(&mut Decoder::open(&path, OpenConfig { preload_all, ..Default::default() }).unwrap());
    }
    assert!(matches!(Decoder::open(path.with_extension("missing"), OpenConfig::default()), Err(BinkrError::Io(_))));
}

#[test]
fn two_frames_in_flight() {
    let c = clip(PLAIN);
    let mut d = open(&c);
    let mut before = d.submit_next_frame().unwrap();
    for i in 1..c.wish.frames {
        let next = d.submit_next_frame().unwrap();
        c.check(&d.acquire_frame(before, true).unwrap(), i - 1);
        c.check(&d.acquire_frame(next, false).unwrap(), i);
        before = next;
    }
    // A ticket whose picture is gone, and one that never was.
    d.seek_frame(0).unwrap();
    let old = d.submit_next_frame().unwrap();
    d.submit_next_frame().unwrap();
    d.submit_next_frame().unwrap();
    assert!(d.acquire_frame(old, true).is_err());
    assert!(d.acquire_frame(binkr::FrameTicket { fb_slot: 7, ..old }, true).is_err());
}

#[test]
fn seek_and_loop() {
    let c = clip(PLAIN);
    let mut d = Decoder::from_bytes(c.bytes.clone(), OpenConfig { looping: true, ..Default::default() }).unwrap();
    for key in [4, 8, 0, 4] {
        d.seek_frame(key).unwrap();
        // Over the end: the first frame follows the last.
        for i in 0..12 {
            c.check(&d.decode_next_frame().unwrap(), (key as usize + i) % c.wish.frames);
        }
    }
    assert!(matches!(d.seek_frame(c.wish.frames as u32), Err(BinkrError::EndOfStream)));
}

/// The sound of one track from frame `first` on, by the slow decoder.
fn reference(c: &Clip, track: usize, first: usize) -> Vec<Vec<i16>> {
    let mut plain = packet_audio::plain::PlainDecoder::new(packet_audio::Setup::new(RATE, channels(track))).unwrap();
    let decode = |f: &Vec<Vec<u8>>| {
        let mut out = vec![];
        plain.decode(&f[track], &mut out).unwrap();
        out
    };
    c.sound[first..].iter().map(decode).collect()
}

#[test]
fn sound() {
    let c = clip(Wish { tracks: 3, frames: 12, ..PLAIN });
    let mut d = open(&c);
    let tracks = d.audio_tracks();
    assert_eq!(tracks.len(), 3);
    assert!(tracks.iter().enumerate().all(|(t, i)| i.id == t as u32 && i.sample_rate == RATE && u32::from(i.channels) == channels(t) && i.is_bink_audio2));
    let mut out = vec![0i16; packet_audio::DEFAULT_MAX_BYTES / 2];
    assert_eq!(d.decode_audio_track(0, &mut out).unwrap(), 0, "no frame yet");
    let mut heard = 0;
    for first in [0, 4] {
        d.seek_frame(first as u32).unwrap();
        let want: Vec<_> = (0..3).map(|t| reference(&c, t, first)).collect();
        for i in 0..c.wish.frames - first {
            d.submit_next_frame().unwrap();
            for (t, want) in want.iter().enumerate() {
                let n = d.decode_audio_track(t, &mut out).unwrap();
                assert_eq!(n, 2 * want[i].len());
                assert!(out.iter().zip(&want[i]).all(|(a, b)| a.abs_diff(*b) <= 1), "track {t} frame {i} from {first}");
                heard += want[i].iter().filter(|v| **v != 0).count();
            }
        }
    }
    assert!(heard > 10_000);
    assert!(matches!(d.decode_audio_track(3, &mut out), Err(BinkrError::InvalidTrack)));
    assert!(d.audio_track_info(3).is_none());
    // Too little room: as many samples as fit.
    d.seek_frame(0).unwrap();
    d.submit_next_frame().unwrap();
    let whole = d.decode_audio_track(0, &mut out).unwrap();
    d.seek_frame(0).unwrap();
    d.submit_next_frame().unwrap();
    let mut few = [0i16; 101];
    assert!(whole > 202);
    assert_eq!(d.decode_audio_track(0, &mut few).unwrap(), 202);
    assert_eq!(few, out[..101]);
}

#[test]
fn first_sound_coding_is_refused_but_the_pictures_come() {
    let mut c = clip(Wish { tracks: 1, ..PLAIN });
    c.bytes[38] &= !4; // bit 18 of the flags
    let mut d = open(&c);
    assert!(!d.audio_tracks()[0].is_bink_audio2);
    c.check(&d.decode_next_frame().unwrap(), 0);
    assert!(matches!(d.decode_audio_track(0, &mut [0; 64]), Err(BinkrError::UnsupportedFormat)));
}

#[test]
fn subtitles() {
    let mut d = open(&clip(PLAIN));
    assert_eq!((d.subtitle_at(1500), d.next_subtitle_change(0)), (None, None));
    let srt = "1\n00:00:01,000 --> 00:00:02,000\nHello\n";
    d.set_subtitles(srt);
    assert_eq!((d.subtitle_at(1500), d.next_subtitle_change(1500)), (Some("Hello"), Some(2000)));
    d.set_subtitles("");
    assert_eq!(d.subtitle_at(1500), None);
    let path = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("api.srt");
    std::fs::write(&path, srt).unwrap();
    d.load_subtitles(&path).unwrap();
    assert_eq!(d.subtitle_at(1500), Some("Hello"));
    assert!(d.load_subtitles(path.with_extension("missing")).is_err());
}

/// Header words that announce nothing, or far too much. None of them may take much memory or panic.
#[test]
fn zero_and_huge_sizes() {
    let c = clip(Wish { tracks: 1, ..PLAIN });
    let with = |at: usize, v: u32| {
        let mut b = c.bytes.clone();
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        Decoder::from_bytes(b, OpenConfig::default()).map(|_| ())
    };
    let (frames, width, height, tracks) = (8, 20, 24, 40);
    for at in [frames, width, height] {
        assert!(matches!(with(at, 0), Err(BinkrError::InvalidHeader)), "zero at {at}");
    }
    for (at, v) in [(height, 16), (height, 16385), (width, 16385), (width, u32::MAX), (height, u32::MAX)] {
        assert!(matches!(with(at, v), Err(BinkrError::UnsupportedFormat)), "{v} at {at}");
    }
    for (at, v) in [(frames, u32::MAX), (tracks, u32::MAX), (tracks, 1 << 30), (frames, c.bytes.len() as u32)] {
        assert!(matches!(with(at, v), Err(BinkrError::InvalidHeader)), "{v} at {at}");
    }
    assert!(matches!(with(0, u32::from_le_bytes(*b"KB2z")), Err(BinkrError::UnsupportedFormat)));
    assert!(matches!(with(0, u32::from_le_bytes(*b"BIKi")), Err(BinkrError::UnsupportedFormat)));
    // The largest picture, in a file with no data for it: opens, and the frame is refused.
    let mut b = c.bytes.clone();
    b[20..28].copy_from_slice(&[0, 64, 0, 0, 0, 64, 0, 0]);
    let mut d = Decoder::from_bytes(b, OpenConfig::default()).unwrap();
    assert!(d.decode_next_frame().is_err());
}

/// Walks through a file whatever comes, as a player would.
fn play(bytes: Vec<u8>, pcm: &mut [i16]) -> Option<usize> {
    let mut d = Decoder::from_bytes(bytes, OpenConfig::default()).ok()?;
    let (frames, tracks) = (d.info().frame_count.min(40), d.info().audio_track_count.min(8) as usize);
    let mut good = 0;
    for i in 0..frames {
        good += usize::from(d.decode_next_frame().is_ok());
        for t in 0..tracks {
            let _ = d.decode_audio_track(t, pcm);
        }
        if i + 1 < d.info().frame_count {
            d.seek_frame(i + 1).unwrap();
        }
    }
    Some(good)
}

#[test]
fn damaged_files() {
    let c = clip(Wish { tracks: 2, alpha: true, width: 64, height: 40, frames: 5, ..PLAIN });
    let mut pcm = vec![0i16; 1 << 16];
    assert_eq!(play(c.bytes.clone(), &mut pcm), Some(5));
    for cut in (0..c.starts[0]).chain((c.starts[0]..c.bytes.len()).step_by(97)) {
        play(c.bytes[..cut].to_vec(), &mut pcm);
    }
    // Every byte of the header, set to several values.
    for at in 0..c.starts[0] {
        for v in [0, 1, 127, 255] {
            let mut b = c.bytes.clone();
            b[at] = v;
            // Not the sizes: a huge picture takes its time. `zero_and_huge_sizes` has them.
            if !(20..28).contains(&at) {
                play(b, &mut pcm);
            }
        }
    }
    let mut random = bink_core::maker::Random(5);
    for _ in 0..600 {
        let mut b = c.bytes.clone();
        for _ in 0..1 + random.below(6) {
            let at = c.starts[0] + random.below((b.len() - c.starts[0]) as u32) as usize;
            b[at] = random.next() as u8;
        }
        play(b, &mut pcm);
    }
}

#[test]
fn a_damaged_frame_can_be_skipped() {
    let mut c = clip(PLAIN);
    c.bytes[c.starts[2] + 1] &= !0x20; // a frame flag that is always set
    let mut d = open(&c);
    (0..2).for_each(|i| c.check(&d.decode_next_frame().unwrap(), i));
    for _ in 0..2 {
        assert!(matches!(d.submit_next_frame(), Err(BinkrError::DecodeFailed)));
    }
    d.seek_frame(3).unwrap();
    d.submit_next_frame().unwrap();
    (4..c.wish.frames).for_each(|i| c.check(&d.decode_next_frame().unwrap(), i));
}

#[test]
fn many_decoders_in_threads() {
    let clips: Vec<_> = (0..4).map(|seed| clip(Wish { seed, tracks: 1, ..PLAIN })).collect();
    std::thread::scope(|s| {
        for c in clips.iter().chain(&clips) {
            s.spawn(move || {
                let mut d = open(c);
                c.check(&d.decode_next_frame().unwrap(), 0);
                // The rest in another thread.
                std::thread::scope(|s| s.spawn(move || (1..c.wish.frames).for_each(|i| c.check(&d.decode_next_frame().unwrap(), i))).join().unwrap());
            });
        }
    });
}

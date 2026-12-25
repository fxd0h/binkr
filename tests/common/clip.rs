// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Made-up files: random valid video and sound packets in a container, and the pictures and samples that they must give
//! by the slow reference decoders. Nothing here comes from a real file.
#![allow(dead_code)]
use bink_core::maker::{packet, Mix, Random};
use bink_core::{plain, Layout, Picture, Setup};
use packet_audio::compose;

#[derive(Clone, Copy, Debug)]
pub struct Wish {
    pub revision: u8,
    pub width: usize,
    pub height: usize,
    /// The two lowest header bits: 2, 3, 4 or 8 slices.
    pub slices: u32,
    pub alpha: bool,
    pub hdr: bool,
    pub frames: usize,
    /// A key frame every so many frames.
    pub key_every: usize,
    pub tracks: usize,
    pub seed: u64,
    /// Between the key frames nearly nothing moves, so that their packets are small.
    pub light: bool,
}

pub const PLAIN: Wish =
    Wish { revision: b'n', width: 200, height: 136, slices: 2, alpha: false, hdr: false, frames: 9, key_every: 4, tracks: 0, seed: 1, light: false };

pub struct Clip {
    pub wish: Wish,
    pub layout: Layout,
    pub bytes: Vec<u8>,
    /// Where each frame starts, and the end.
    pub starts: Vec<usize>,
    pub pictures: Vec<Picture>,
    /// The sound packets, by frame and track; empty where the frame has none.
    pub sound: Vec<Vec<Vec<u8>>>,
}

pub const RATE: u32 = 48_000;
pub fn channels(track: usize) -> u32 {
    2 - track as u32 % 2
}

pub fn clip(w: Wish) -> Clip {
    let flags = w.slices | u32::from(w.hdr) << 2 | 1 << 18 | u32::from(w.alpha) << 20;
    let setup = Setup { width: w.width, height: w.height, revision: w.revision, flags, alpha: w.alpha, hdr: w.hdr };
    let layout = Layout::new(&setup).expect("a size that the core takes");
    let mut random = Random(w.seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut dice = compose::Dice::new(w.seed + 1);
    let (mut frames, mut pictures, mut sound) = (vec![], vec![], vec![]);
    let mut last = Picture::new(&layout, &setup);
    for i in 0..w.frames {
        let key = i % w.key_every == 0;
        let wild = Mix::wild(&mut random);
        let mix = if w.light && !key { Mix { kinds: [0, 0, 1, 0], same_kind: 1000, flags: 3 << 17, ..Mix::STILL } } else { wild };
        let (video, _) = packet(&setup, key, &mix, &mut random);
        last = plain::decode(&setup, &video, key, &last).expect("a valid packet").0;
        pictures.push(last.clone());
        let tracks: Vec<Vec<u8>> = (0..w.tracks)
            .map(|t| {
                let format = packet_audio::format::Layout::new(RATE, channels(t)).unwrap();
                let blocks = if i == 0 { 3 } else { 1 };
                match (i + t) % 5 {
                    4 => vec![],
                    _ => compose::packet(&mut dice, &format, compose::Style::Music, blocks * format.block_bytes(), &mut Default::default()),
                }
            })
            .collect();
        let mut frame = vec![];
        for s in &tracks {
            frame.extend((s.len() as u32).to_le_bytes());
            frame.extend(s);
        }
        frame.extend(video);
        frame.resize(frame.len().next_multiple_of(4), 0);
        frames.push((frame, key));
        sound.push(tracks);
    }

    let mut head: Vec<u32> = vec![u32::from_le_bytes([b'K', b'B', b'2', w.revision]), 0, w.frames as u32, 0, w.frames as u32];
    head.extend([w.width as u32, w.height as u32, 30, 1, flags, w.tracks as u32]);
    if w.revision >= b'j' {
        head.push(0);
    }
    if w.hdr {
        head.extend([1000f32.to_bits(), 1.5f32.to_bits(), 0]);
    }
    head.extend((0..w.tracks).map(|_| packet_audio::DEFAULT_MAX_BYTES as u32));
    head.extend((0..w.tracks).map(|t| RATE | 0x5000_0000 | (channels(t) - 1) << 29));
    head.extend(0..w.tracks as u32);
    let mut at = 4 * (head.len() + w.frames + 1);
    let mut starts = vec![];
    for (frame, key) in &frames {
        starts.push(at);
        head.push(at as u32 | u32::from(*key));
        at += frame.len();
    }
    starts.push(at);
    head.push(at as u32);
    head[1] = at as u32 - 8;
    head[3] = frames.iter().map(|f| f.0.len()).max().unwrap() as u32;
    let mut bytes: Vec<u8> = head.iter().flat_map(|v| v.to_le_bytes()).collect();
    frames.iter().for_each(|f| bytes.extend(&f.0));
    Clip { wish: w, layout, bytes, starts, pictures, sound }
}

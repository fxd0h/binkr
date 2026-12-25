// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

#![allow(dead_code)]
use packet_audio::compose::*;
use packet_audio::format::Layout;
use packet_audio::{plain::PlainDecoder, Decoder, Setup};

pub const RATES: [u32; 10] = [8000, 11025, 16000, 22049, 22050, 24000, 32000, 44099, 44100, 48000];

#[derive(Default, Clone, Copy, Debug)]
pub struct Gap {
    pub samples: usize,
    pub differ: usize,
    pub largest: i32,
}

impl Gap {
    pub fn add(&mut self, a: &[i16], b: &[i16]) {
        assert_eq!(a.len(), b.len());
        self.samples += a.len();
        for (a, b) in a.iter().zip(b) {
            let d = (i32::from(*a) - i32::from(*b)).abs();
            self.differ += usize::from(d != 0);
            self.largest = self.largest.max(d);
        }
    }
    pub fn per_thousand(&self) -> f64 {
        self.differ as f64 * 1000.0 / self.samples.max(1) as f64
    }
    /// The acceptance rule of §8.
    pub fn good(&self) -> bool {
        self.largest <= 1 && self.per_thousand() <= 2.0
    }
}

pub struct Both {
    pub fast: Decoder,
    pub plain: PlainDecoder,
    pub gap: Gap,
    /// Packets with inner values over a million; they are held to a bound of their own.
    pub huge: usize,
    before: f64,
}

impl Both {
    pub fn new(rate: u32, channels: u32) -> Self {
        let s = Setup::new(rate, channels);
        Both { fast: Decoder::new(s).unwrap(), plain: PlainDecoder::new(s).unwrap(), gap: Gap::default(), huge: 0, before: 0.0 }
    }

    /// Gives the packet to both and compares. The fast one gets guards around packet and output.
    pub fn feed(&mut self, packet: &[u8]) {
        let mut want = Vec::new();
        let told = self.plain.decode(packet, &mut want);
        let mut room = vec![0x5a5ai16; want.len() + 64];
        let mut held = vec![0xffu8; packet.len() + 64];
        held[32..32 + packet.len()].copy_from_slice(packet);
        let got = self.fast.decode(&held[32..32 + packet.len()], &mut room[32..32 + want.len()]);
        assert_eq!(got, told);
        assert!(room[..32].iter().chain(&room[32 + want.len()..]).all(|&v| v == 0x5a5a), "wrote outside");
        // Binary32 holds about seven digits: inner values far beyond the 16-bit range leave an
        // error of more than one step in the few samples that are not clipped (§8). The block
        // before counts too, through the overlap.
        let peak = self.plain.peak.max(self.before);
        if !want.is_empty() {
            self.before = self.plain.peak;
        }
        if peak < 1e6 {
            self.gap.add(&room[32..32 + want.len()], &want);
        } else {
            let mut one = Gap::default();
            one.add(&room[32..32 + want.len()], &want);
            assert!(f64::from(one.largest) <= 1.0 + 1e-6 * peak, "{one:?} with inner values up to {peak}");
            self.huge += 1;
        }
    }
}

pub fn stream(rate: u32, channels: u32, style: Style, packets: usize, seed: u64, used: &mut Used) -> Vec<Vec<u8>> {
    let layout = Layout::new(rate, channels).unwrap();
    let mut dice = Dice::new(seed);
    let block = layout.block_bytes();
    (0..packets)
        .map(|p| {
            // Long at first, then one block, then parts of blocks (§3).
            let bytes = match p {
                0 => 3 * block,
                _ if p % 4 == 3 => (1 + dice.below(2 * block / 4)) * 4,
                _ => block,
            };
            packet(&mut dice, &layout, style, bytes, used)
        })
        .collect()
}

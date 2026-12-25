// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Writes packets that keep every rule of the format, from a random source with a seed.
//! For tests and timing only: this is not an encoder of sound.

use crate::format::*;

/// A small random source (an additive counter with two mixing rounds).
pub struct Dice(u64);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5851_F42D_4C95_7F2D)
    }
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut v = self.0;
        v = (v ^ v >> 32).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        v = (v ^ v >> 32).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        v ^ v >> 32
    }
    pub fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 32) * n as u64 >> 32) as usize
    }
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Roughly normal, spread 1.
    pub fn bell(&mut self) -> f64 {
        (0..12).map(|_| self.unit()).sum::<f64>() - 6.0
    }
}

#[derive(Default)]
struct Pen {
    bytes: Vec<u8>,
    at: usize,
}

impl Pen {
    fn put(&mut self, value: u32, n: usize) {
        for i in 0..n {
            if self.at / 8 == self.bytes.len() {
                self.bytes.push(0);
            }
            self.bytes[self.at / 8] |= ((value >> i & 1) as u8) << (self.at % 8);
            self.at += 1;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Style {
    /// A falling spectrum at ordinary loudness, widths as they come out.
    Music,
    /// Every width, run code, exponent and band index with equal chance; mostly clipped noise.
    Wild,
    /// Like `Wild`, but with small scales, so that few samples are clipped.
    WildQuiet,
}

/// What the writer used, so that tests can show that everything was covered.
#[derive(Default, Clone, Debug)]
pub struct Used {
    pub widths: [u32; 16],
    pub codes: [u32; 17],
    pub exponents: [u32; 32],
}

/// A packet that gives `bytes` bytes of output.
pub fn packet(dice: &mut Dice, layout: &Layout, style: Style, bytes: usize, used: &mut Used) -> Vec<u8> {
    let mut pen = Pen::default();
    pen.put(bytes as u32, 32);
    for _ in 0..bytes.div_ceil(layout.block_bytes()) {
        pen.put(dice.below(4) as u32, 2);
        for _ in 0..layout.channels {
            channel(dice, layout, style, &mut pen, used);
        }
        while pen.at % 32 != 0 {
            pen.put(dice.below(2) as u32, 1);
        }
    }
    pen.bytes
}

fn channel(dice: &mut Dice, layout: &Layout, style: Style, pen: &mut Pen, used: &mut Used) {
    for _ in 0..2 {
        let e = match style {
            Style::Music => 8 + dice.below(10),
            Style::Wild => dice.below(32),
            Style::WildQuiet => dice.below(18),
        };
        used.exponents[e] += 1;
        pen.put(e as u32, 5);
        pen.put(dice.next() as u32 & 0x7f_ffff, 23);
        pen.put(dice.below(2) as u32, 1);
    }

    // Music: the wanted size of a coefficient, and into how many levels a band cuts it.
    let loud = 200.0 * 100f64.powf(dice.unit());
    let size = |i: usize| loud / (1.0 + (i as f64 * 2048.0 / layout.len as f64 / 15.0).powf(1.3));
    let levels = |i: usize| 40.0 / (1.0 + i as f64 / layout.len as f64 * 60.0);
    let mut scales = [0f64; MAX_BANDS];
    for b in 0..layout.bands {
        let q = match style {
            Style::Music => {
                let i = layout.starts[b];
                ((size(i) / levels(i)).max(1.0).log10() / 0.0664).round().min(95.0) as u32
            }
            Style::Wild => dice.below(128) as u32,
            Style::WildQuiet => dice.below(20) as u32,
        };
        scales[b] = f64::from(scale_of(q));
        pen.put(q, 7);
    }

    let mut i = 2;
    while i < layout.len {
        let code = if dice.below(3) == 0 { None } else { Some(dice.below(16)) };
        let units = match code {
            None => {
                pen.put(0, 1);
                1
            }
            Some(c) => {
                pen.put(1 | (c as u32) << 1, 5);
                usize::from(RUN_UNITS[c])
            }
        };
        used.codes[code.unwrap_or(16)] += 1;
        let count = (8 * units).min(layout.len - i);
        let values: Vec<i32> = match style {
            Style::Music => (i..i + count)
                .map(|k| {
                    let band = (0..layout.bands).rev().find(|&b| layout.starts[b] <= k).unwrap();
                    (dice.bell() * size(k) / scales[band]).round().clamp(-32767.0, 32767.0) as i32
                })
                .collect(),
            _ => {
                let width = dice.below(16);
                let rare = dice.below(3) == 0;
                (0..count)
                    .map(|_| {
                        let v = (dice.next() as i32) & ((1 << width) - 1);
                        let v = if rare && dice.below(4) != 0 { 0 } else { v };
                        if dice.below(2) == 0 { -v } else { v }
                    })
                    .collect()
            }
        };
        let top = values.iter().map(|v| v.unsigned_abs()).max().unwrap();
        let width = 32 - top.leading_zeros() as usize;
        used.widths[width] += 1;
        pen.put(width as u32, 4);
        if width > 0 {
            values.iter().for_each(|v| pen.put(v.unsigned_abs(), width));
            values.iter().filter(|&&v| v != 0).for_each(|&v| pen.put(u32::from(v < 0), 1));
        }
        i += count;
    }
}

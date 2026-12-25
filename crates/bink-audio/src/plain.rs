// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The slow decoder: every rule of the format written down as directly as possible, the
//! transform as its defining sum in binary64. Nothing here is shared with the fast decoder
//! except the tables and limits of [`crate::format`].

use crate::format::*;

struct Bits<'a> {
    body: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// `n` bits, first bit lowest (§2). Bits behind the end are zero (§7).
    fn take(&mut self, n: usize) -> u32 {
        let mut v = 0;
        for i in 0..n {
            let byte = self.body.get(self.at / 8).copied().unwrap_or(0);
            v |= u32::from(byte >> (self.at % 8) & 1) << i;
            self.at += 1;
        }
        v
    }
}

pub struct PlainDecoder {
    layout: Layout,
    max_bytes: usize,
    /// cos(pi j / 2N) for one full turn, j < 4N.
    cosine: Vec<f64>,
    kept: Option<[Vec<i16>; 2]>,
    /// Largest |y| before rounding in the last packet. Tests use it to know what binary32 can hold.
    pub peak: f64,
}

impl PlainDecoder {
    pub fn new(setup: Setup) -> Result<Self, Error> {
        if setup.revision != Revision::Second {
            return Err(Error::NotSupported);
        }
        let layout = Layout::new(setup.rate, setup.channels)?;
        let n = layout.len;
        let cosine = (0..4 * n).map(|j| (std::f64::consts::PI * j as f64 / (2 * n) as f64).cos()).collect();
        Ok(PlainDecoder { layout, max_bytes: setup.max_bytes, cosine, kept: None, peak: 0.0 })
    }

    pub fn reset(&mut self) {
        self.kept = None;
    }

    /// Samples are appended to `out`.
    pub fn decode(&mut self, packet: &[u8], out: &mut Vec<i16>) -> Result<Decoded, Error> {
        let (bytes, body) = open_packet(packet, self.max_bytes)?;
        let mut bits = Bits { body, at: 0 };
        let mut done = Decoded { samples: bytes / 2, ..Default::default() };
        let end = out.len() + done.samples;
        self.peak = 0.0;
        for _ in 0..bytes.div_ceil(self.layout.block_bytes()) {
            bits.at += 2;
            let mut fresh: [Vec<i16>; 2] = Default::default();
            for ch in fresh.iter_mut().take(self.layout.channels) {
                let start = bits.at;
                let x = self.channel(&mut bits).unwrap_or_else(|| {
                    done.refused += 1;
                    bits.at = start;
                    vec![0.0; self.layout.len]
                });
                let y = self.transform(&x);
                self.peak = y.iter().fold(self.peak, |m, v| m.max(v.abs()));
                *ch = y.into_iter().map(to_sample).collect();
            }
            bits.at = bits.at.div_ceil(32) * 32;
            self.join(fresh, out);
        }
        done.past_end = bits.at > body.len() * 8;
        out.truncate(end);
        Ok(done)
    }

    /// §4, with the tests of §7. `None` = refused.
    fn channel(&self, bits: &mut Bits) -> Option<Vec<f32>> {
        let l = &self.layout;
        let limit = Limit::new(bits.body.len());
        if limit.stops_channel(bits.at, l.bands) {
            return None;
        }
        let mut x = vec![0f32; l.len];
        for v in &mut x[..2] {
            let e = bits.take(5);
            let m = bits.take(23) as f32 * exponent_factor(e);
            *v = if bits.take(1) == 1 { -m } else { m };
        }
        let scales: Vec<f32> = (0..l.bands).map(|_| scale_of(bits.take(7))).collect();
        let mut i = 2;
        while i < l.len {
            if limit.stops_run(bits.at) {
                return None;
            }
            let units = if bits.take(1) == 1 { RUN_UNITS[bits.take(4) as usize] as usize } else { 1 };
            let count = (8 * units).min(l.len - i);
            let width = bits.take(4) as usize;
            if width > 0 {
                if limit.stops_values(bits.at, width, count) {
                    return None;
                }
                let sizes: Vec<u32> = (0..count).map(|_| bits.take(width)).collect();
                for (k, &size) in sizes.iter().enumerate().filter(|(_, &size)| size != 0) {
                    let value = if bits.take(1) == 1 { -(size as f32) } else { size as f32 };
                    let band = (0..l.bands).rev().find(|&b| l.starts[b] <= i + k).unwrap();
                    x[i + k] = value * scales[band];
                }
            }
            i += count;
        }
        Some(x)
    }

    /// The sum of §6.
    pub fn transform(&self, x: &[f32]) -> Vec<f64> {
        let n = self.layout.len;
        let used: Vec<(usize, f64)> =
            x.iter().enumerate().skip(1).filter(|(_, &v)| v != 0.0).map(|(k, &v)| (k, f64::from(v))).collect();
        (0..n)
            .map(|t| {
                let sum: f64 = used.iter().map(|&(k, v)| v * self.cosine[k * (2 * t + 1) % (4 * n)]).sum();
                2.0 / (n as f64).sqrt() * (f64::from(x[0]) + sum)
            })
            .collect()
    }

    /// Overlap with the block before, interleaving, and keeping the tail (§6).
    fn join(&mut self, fresh: [Vec<i16>; 2], out: &mut Vec<i16>) {
        let (l, c) = (&self.layout, self.layout.channels);
        let w = (c * l.fade) as i32;
        for n in 0..l.fresh() {
            for (ch, new) in fresh.iter().enumerate().take(c) {
                out.push(match &self.kept {
                    Some(kept) if n < l.fade => {
                        let j = (c * n + ch) as i32;
                        (j * i32::from(new[n]) + (w - j) * i32::from(kept[ch][n])).div_euclid(w) as i16
                    }
                    _ => new[n],
                });
            }
        }
        self.kept = Some(fresh.map(|v| v[v.len().min(l.fresh())..].to_vec()));
    }
}

/// Nearest, ties to even, clamped; from 2^31 on, both signs give the lowest value (§6, §7).
pub fn to_sample(y: f64) -> i16 {
    if y.abs() >= 2_147_483_648.0 {
        return i16::MIN;
    }
    y.round_ties_even().clamp(-32768.0, 32767.0) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_round_to_even_and_clamp() {
        for (y, v) in [(0.5, 0), (1.5, 2), (-0.5, 0), (-2.5, -2), (4e4, 32767), (-4e4, -32768), (3e9, -32768)] {
            assert_eq!(to_sample(y), v);
        }
    }

    #[test]
    fn constant_block() {
        // Only X[0]: every sample is 2 X[0] / sqrt(N).
        let d = PlainDecoder::new(Setup::new(24_000, 1)).unwrap();
        let mut x = vec![0f32; 1024];
        x[0] = 1600.0;
        assert!(d.transform(&x).iter().all(|&y| (y - 100.0).abs() < 1e-9));
    }
}

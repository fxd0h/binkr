// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The fast decoder: coefficients, transform, overlap and interleaving for one block after
//! another, all in buffers made once: about 57 KB for stereo at 48 kHz, factors included, which is
//! less than the first-level cache of a fast core.

use crate::coefs::{self, Body, Scales};
use crate::fault;
use crate::format::*;
use crate::transform::Transform;
use std::arch::aarch64::*;

/// Decodes the packets of one sound track, in their order.
pub struct Decoder {
    layout: Layout,
    max_bytes: usize,
    scales: Scales,
    transform: Transform,
    /// Coefficients of one channel, and eight places for the end of the last group.
    x: Box<[f32]>,
    /// Rounded samples of the block, per channel.
    fresh: [Box<[i16]>; 2],
    /// The tail of the block before, per channel (§6), if there was one.
    kept: [Box<[i16]>; 2],
    has_kept: bool,
    /// For a last block that is only partly given out.
    spare: Box<[i16]>,
}

impl Decoder {
    /// Opens a decoder for a track: samples per second, 1 or 2 channels, and the coding that the file's
    /// flag word names. Takes all memory that it will ever need.
    ///
    /// Gives [`Error::NotSupported`] for [`Revision::First`] and for rates and channel counts outside the format.
    pub fn open(rate: u32, channels: u32, revision: Revision) -> Result<Self, Error> {
        Self::new(Setup { revision, ..Setup::new(rate, channels) })
    }

    /// The same as [`Decoder::open`], with a limit of the caller's for the output of one packet.
    pub fn new(setup: Setup) -> Result<Self, Error> {
        if setup.revision != Revision::Second {
            return Err(Error::NotSupported);
        }
        let layout = Layout::new(setup.rate, setup.channels)?;
        let zeros = |n: usize| vec![0i16; n].into_boxed_slice();
        let per_channel = |n: usize| [zeros(n), zeros(if layout.channels == 2 { n } else { 0 })];
        Ok(Decoder {
            max_bytes: setup.max_bytes,
            scales: Scales::new(),
            transform: Transform::new(layout.len),
            x: vec![0f32; layout.len + 8].into_boxed_slice(),
            fresh: per_channel(layout.len),
            kept: per_channel(layout.fade),
            has_kept: false,
            spare: zeros(layout.block_bytes() / 2),
            layout,
        })
    }

    /// Forgets the last block, so that the next one counts as the first of a stream (§9). For jumps: call it
    /// before the first packet of the new place. That packet's first 1/16 block then has no fade; the
    /// rest is as in unbroken playing. The crate's front page names the other two ways.
    pub fn reset(&mut self) {
        self.has_kept = false;
    }

    /// Samples that `decode` will write for this packet, all channels together.
    pub fn samples_in(&self, packet: &[u8]) -> Result<usize, Error> {
        Ok(open_packet(packet, self.max_bytes)?.0 / 2)
    }

    /// Decodes one packet (without the container's own length in front) to the start of `out`.
    /// With an error nothing was written and the state is as before. A damaged packet is no
    /// error here: it gives silence where it cannot be read, and [`Decoded`] tells.
    pub fn decode(&mut self, packet: &[u8], out: &mut [i16]) -> Result<Decoded, Error> {
        let (bytes, body) = open_packet(packet, self.max_bytes)?;
        let samples = bytes / 2;
        let out = out.get_mut(..samples).ok_or(Error::SmallBuffer { needed: samples })?;
        let body = Body::new(body);
        let mut done = Decoded { samples, ..Default::default() };
        let mut at = 0;
        let size = self.spare.len();
        for block in 0..bytes.div_ceil(2 * size) {
            at = self.block(body, at, &mut done.refused);
            let rest = &mut out[(block * size).min(samples)..];
            if rest.len() >= size {
                interleave(&self.fresh, self.layout.channels, &mut rest[..size]);
            } else {
                interleave(&self.fresh, self.layout.channels, &mut self.spare);
                rest.copy_from_slice(&self.spare[..rest.len()]);
            }
        }
        done.past_end = at > body.bits();
        Ok(done)
    }

    /// One block from bit `at` on into `fresh`, overlap included. Returns the next block's bit.
    fn block(&mut self, body: Body, mut at: usize, refused: &mut u32) -> usize {
        let l = &self.layout;
        at += 2;
        for ch in 0..l.channels {
            let fresh = &mut self.fresh[ch];
            match coefs::read(body, at, l, &self.scales, &mut self.x) {
                Ok(next) => {
                    at = next;
                    self.transform.samples(&self.x, fresh);
                }
                Err(coefs::Refused) => {
                    *refused += 1;
                    if fault!(KeepRefused) {
                        self.transform.samples(&self.x, fresh);
                    } else {
                        fresh.fill(0);
                    }
                }
            }
            if self.has_kept {
                fade(&mut fresh[..l.fade], &self.kept[ch], ch, l.channels);
            }
            self.kept[ch].copy_from_slice(&fresh[l.fresh()..]);
        }
        self.has_kept = true;
        if fault!(NoPadding) {
            at
        } else {
            at.next_multiple_of(32)
        }
    }
}

/// The overlap of §6. The total weight is a power of two, and an arithmetic shift rounds down.
fn fade(new: &mut [i16], kept: &[i16], ch: usize, channels: usize) {
    let total = channels * new.len();
    debug_assert!(total.is_power_of_two() && new.len() % 8 == 0 && new.len() == kept.len());
    let first: [i16; 8] = std::array::from_fn(|n| (channels * n + if fault!(FadeSameWeights) { 0 } else { ch }) as i16);
    let half = if fault!(FadeRounds) { total as i32 / 2 } else { 0 };
    // SAFETY: each chunk has eight places.
    unsafe {
        let shift = vdupq_n_s32(-(total.trailing_zeros() as i32));
        let whole = vdupq_n_s16(total as i16);
        let half = vdupq_n_s32(half);
        let mut j = vld1q_s16(first.as_ptr());
        for (new, kept) in new.chunks_exact_mut(8).zip(kept.chunks_exact(8)) {
            let (a, b, i) = (vld1q_s16(new.as_ptr()), vld1q_s16(kept.as_ptr()), vsubq_s16(whole, j));
            let low = vmlal_s16(vmull_s16(vget_low_s16(a), vget_low_s16(j)), vget_low_s16(b), vget_low_s16(i));
            let high = vmlal_high_s16(vmull_high_s16(a, j), b, i);
            let (low, high) = (vshlq_s32(vaddq_s32(low, half), shift), vshlq_s32(vaddq_s32(high, half), shift));
            vst1q_s16(new.as_mut_ptr(), vmovn_high_s32(vmovn_s32(low), high));
            j = vaddq_s16(j, vdupq_n_s16(8 * channels as i16));
        }
    }
}

/// `out` is a whole block: the new samples of every channel.
fn interleave(fresh: &[Box<[i16]>; 2], channels: usize, out: &mut [i16]) {
    if channels == 1 {
        out.copy_from_slice(&fresh[0][..out.len()]);
        return;
    }
    let n = out.len() / 2;
    let pairs = fresh[0][..n].chunks_exact(8).zip(fresh[1][..n].chunks_exact(8));
    for (out, (a, b)) in out.chunks_exact_mut(16).zip(pairs) {
        // SAFETY: 8, 8 and 16 places. Every block length is a multiple of eight.
        unsafe { vst2q_s16(out.as_mut_ptr(), int16x8x2_t(vld1q_s16(a.as_ptr()), vld1q_s16(b.as_ptr()))) };
    }
}

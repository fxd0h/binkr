// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Facts of the format that both decoders share: sizes, tables, limits, errors.

use std::fmt;

/// Largest output of one packet, in bytes, that is accepted unless the caller says otherwise.
/// It is the largest one seen in real files (§3, §7): 0.76 s of stereo at 48 kHz.
pub const DEFAULT_MAX_BYTES: usize = 145_920;

/// Which coefficient coding a file uses; bit 18 of its flag word tells (§1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Revision {
    /// Bit 18 clear. Not supported.
    First,
    /// Bit 18 set.
    Second,
}

/// What must be known before the first packet.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Setup {
    /// Samples per second and channel.
    pub rate: u32,
    /// 1 or 2.
    pub channels: u32,
    /// The coefficient coding of the file.
    pub revision: Revision,
    /// Packets that announce more output bytes than this are turned away.
    pub max_bytes: usize,
}

impl Setup {
    /// The second revision and the usual limit, [`DEFAULT_MAX_BYTES`].
    pub fn new(rate: u32, channels: u32) -> Self {
        Setup { rate, channels, revision: Revision::Second, max_bytes: DEFAULT_MAX_BYTES }
    }
}

/// Why there is no sound, or no whole sound. None of these changes the decoder's state, except `Damaged`, which comes only from
/// [`Decoded::intact`], after the sound was made.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The first coefficient revision, or a rate or channel count outside the format.
    NotSupported,
    /// A packet that is not empty but too short for its byte count.
    ShortPacket,
    /// The packet announces more than `max_bytes`.
    TooMuchOutput {
        /// What it announces.
        bytes: usize,
    },
    /// The slice for the samples is too small.
    SmallBuffer {
        /// Samples that must fit, all channels together.
        needed: usize,
    },
    /// The packet was damaged; its sound is partly silence.
    Damaged {
        /// As [`Decoded::refused`].
        refused: u32,
        /// As [`Decoded::past_end`].
        past_end: bool,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotSupported => write!(f, "this kind of track is not supported"),
            Error::ShortPacket => write!(f, "packet of fewer than 4 bytes"),
            Error::TooMuchOutput { bytes } => write!(f, "packet announces {bytes} bytes, over the limit"),
            Error::SmallBuffer { needed } => write!(f, "room for {needed} samples is needed"),
            Error::Damaged { refused, past_end } => {
                write!(f, "damaged packet: {refused} channel blocks refused, read past the end: {past_end}")
            }
        }
    }
}
impl std::error::Error for Error {}

/// What came out of a packet. A damaged packet still gives its full length (§7).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Decoded {
    /// Samples written, all channels together. An odd last byte (damage only) is not given.
    pub samples: usize,
    /// Channel blocks that were refused and replaced by silence.
    pub refused: u32,
    /// Bits behind the packet's end were needed; they were taken as zero.
    pub past_end: bool,
}

impl Decoded {
    /// The sample count, or an error if the packet was damaged.
    pub fn intact(self) -> Result<usize, Error> {
        if self.refused == 0 && !self.past_end {
            Ok(self.samples)
        } else {
            Err(Error::Damaged { refused: self.refused, past_end: self.past_end })
        }
    }
}

/// Run lengths in units of eight coefficients (§4).
pub const RUN_UNITS: [u8; 16] = [2, 3, 4, 5, 6, 8, 9, 10, 11, 12, 13, 14, 15, 16, 32, 64];

/// Lower band edges in Hz (§5).
const EDGES_HZ: [u32; 25] = [
    0, 100, 200, 300, 400, 510, 630, 770, 920, 1080, 1270, 1480, 1720, 2000, 2320, 2700, 3150, 3700,
    4400, 5300, 6400, 7700, 9500, 12000, 15500,
];
pub const MAX_BANDS: usize = EDGES_HZ.len();

/// Bits that may be asked for behind the packet's end before a channel is refused (§7).
pub const SLACK_BITS: usize = 608;

/// Sizes that follow from the rate and the channel count.
#[derive(Clone, Debug)]
pub struct Layout {
    pub channels: usize,
    /// Transform length N.
    pub len: usize,
    /// Samples per channel shared by two neighbouring blocks, N/16.
    pub fade: usize,
    /// First coefficient of every band, and N behind the last one.
    pub starts: [usize; MAX_BANDS + 1],
    pub bands: usize,
}

impl Layout {
    pub fn new(rate: u32, channels: u32) -> Result<Self, Error> {
        // Rates that leave no band, or that no file could mean, are turned away here.
        if !(1..=2).contains(&channels) || !(1000..=384_000).contains(&rate) {
            return Err(Error::NotSupported);
        }
        let len = match rate {
            0..=22_049 => 512,
            22_050..=44_099 => 1024,
            _ => 2048,
        };
        let half_rate = rate.div_ceil(2) as usize;
        let mut starts = [len; MAX_BANDS + 1];
        let mut bands = 0;
        for &hz in EDGES_HZ.iter().filter(|&&hz| (hz as usize) < half_rate) {
            starts[bands] = 2 * (hz as usize * (len / 2) / half_rate).max(1);
            bands += 1;
        }
        Ok(Layout { channels: channels as usize, len, fade: len / 16, starts, bands })
    }

    /// New samples per channel in a block.
    pub fn fresh(&self) -> usize {
        self.len - self.fade
    }
    /// Output bytes of a whole block.
    pub fn block_bytes(&self) -> usize {
        2 * self.channels * self.fresh()
    }
}

/// The scale of a 7-bit band index (§4.2). Computed in binary64, rounded once.
pub fn scale_of(index: u32) -> f32 {
    10f64.powf(0.0664 * f64::from(index.min(95))) as f32
}

/// The factor of a 5-bit exponent (§4.1). 24 and above have no meaning; what is given for
/// them is what the format's own player ends up with (§7).
pub fn exponent_factor(e: u32) -> f32 {
    match e {
        0..=23 => 1.0 / (1u32 << (23 - e)) as f32,
        28 => f32::from_bits(0x4040_8080),
        _ => 0.0,
    }
}

/// Splits a packet into its output byte count and its blocks (§3). An empty packet is valid.
pub fn open_packet(packet: &[u8], max_bytes: usize) -> Result<(usize, &[u8]), Error> {
    if packet.is_empty() {
        return Ok((0, packet));
    }
    let (head, body) = packet.split_first_chunk::<4>().ok_or(Error::ShortPacket)?;
    let bytes = u32::from_le_bytes(*head) as usize;
    if bytes > max_bytes {
        return Err(Error::TooMuchOutput { bytes });
    }
    Ok((bytes, body))
}

/// The three tests of §7 that make a channel "refused". All positions are bits of the body.
#[derive(Clone, Copy)]
pub struct Limit {
    /// The smallest `x` for which x rounded down to a multiple of 8 is over the limit.
    over: usize,
}

impl Limit {
    pub fn new(body_bytes: usize) -> Self {
        Limit { over: body_bytes * 8 + SLACK_BITS + 8 }
    }
    #[inline(always)]
    pub fn stops_channel(self, at: usize, bands: usize) -> bool {
        at + 8 * bands + 58 >= self.over
    }
    #[inline(always)]
    pub fn stops_run(self, at: usize) -> bool {
        at + 9 >= self.over
    }
    /// `at` is behind the width field.
    #[inline(always)]
    pub fn stops_values(self, at: usize, width: usize, count: usize) -> bool {
        let signs = at + width * count;
        signs + count >= self.over || signs + 16 >= self.over
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bands_at_48k_are_the_listed_ones() {
        let l = Layout::new(48_000, 2).unwrap();
        assert_eq!((l.len, l.fade, l.bands, l.block_bytes()), (2048, 128, 25, 7680));
        assert_eq!(
            l.starts,
            [2, 8, 16, 24, 34, 42, 52, 64, 78, 92, 108, 126, 146, 170, 196, 230, 268, 314, 374, 452, 546,
             656, 810, 1024, 1322, 2048]
        );
    }

    #[test]
    fn lengths_and_scales() {
        for (rate, len) in [(8000, 512), (22_049, 512), (22_050, 1024), (44_099, 1024), (44_100, 2048)] {
            assert_eq!(Layout::new(rate, 1).unwrap().len, len);
        }
        assert_eq!(scale_of(0), 1.0);
        assert_eq!(scale_of(1), 1.165_198_7);
        assert_eq!(scale_of(2), 1.357_688_1);
        assert_eq!(scale_of(95), 2_032_357.0);
        assert_eq!(scale_of(127), scale_of(95));
    }

    #[test]
    fn limit_is_the_rounded_down_test() {
        let limit = Limit::new(10);
        let q = 80 + 608;
        for x in 600..800 {
            assert_eq!(limit.stops_run(x), (x + 9) / 8 * 8 > q);
            for (w, n) in [(1, 6), (3, 16), (15, 8)] {
                let want = (x + n * w + n) / 8 * 8 > q || (x + n * w) / 8 * 8 + 16 > q;
                assert_eq!(limit.stops_values(x, w, n), want);
            }
        }
    }
}

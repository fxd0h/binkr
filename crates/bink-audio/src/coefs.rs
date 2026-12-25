// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Reads the coefficients of one channel (§4) eight at a time.
//!
//! The position of every sign bit of a run is known before its magnitudes are read: the signs
//! start `width * count` bits further on. So two cursors walk through the packet side by side and
//! a group of eight leaves the loop finished, as floats, without a second pass over the run.

use crate::fault;
use crate::format::*;
use std::arch::aarch64::*;

/// How to cut eight fields of one width out of 16 bytes whose first bit is the first field's.
/// Widths up to 9 fit 16-bit lanes; wider ones need three bytes a field and 32-bit lanes.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Cut {
    pick: [[u8; 16]; 2],
    drop: [[i8; 16]; 2],
}

const NARROW_MAX: usize = 9;

static CUTS: [Cut; 16] = {
    let mut all = [Cut { pick: [[0xff; 16]; 2], drop: [[0; 16]; 2] }; 16];
    let mut w = 1;
    while w < 16 {
        let mut k = 0;
        while k < 8 {
            let (byte, bit) = ((w * k / 8) as u8, -((w * k % 8) as i8));
            if w <= NARROW_MAX {
                all[w].pick[0][2 * k] = byte;
                all[w].pick[0][2 * k + 1] = byte + 1;
                // A lane's shift is read from its lowest byte; the upper one repeats the sign.
                all[w].drop[0][2 * k] = bit;
                all[w].drop[0][2 * k + 1] = if bit < 0 { -1 } else { 0 };
            } else {
                let (v, at) = (k / 4, 4 * (k % 4));
                all[w].pick[v][at] = byte;
                all[w].pick[v][at + 1] = byte + 1;
                all[w].pick[v][at + 2] = byte + 2;
                all[w].drop[v][at] = bit;
            }
            k += 1;
        }
        w += 1;
    }
    all
};

/// For each set of lanes that are not zero: the sign bit that belongs to each lane, as a mask.
/// Lanes that are zero own no bit.
static SIGN_BIT: [[u8; 8]; 256] = {
    let mut all = [[0; 8]; 256];
    let mut set = 0;
    while set < 256 {
        let (mut lane, mut bit) = (0, 1u16);
        while lane < 8 {
            if set >> lane & 1 == 1 {
                all[set][lane] = bit as u8;
                bit <<= 1;
            }
            lane += 1;
        }
        set += 1;
    }
    all
};

static LANE: [u8; 8] = [1, 2, 4, 8, 16, 32, 64, 128];

/// The packet's blocks as a string of bits. Every load is checked, or its caller has checked
/// the whole run; behind the end there are zeros.
#[derive(Clone, Copy)]
pub struct Body<'a> {
    bytes: &'a [u8],
}

impl<'a> Body<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Body { bytes }
    }
    pub fn bits(self) -> usize {
        self.bytes.len() * 8
    }

    #[cold]
    #[inline(never)]
    fn tail(self, byte: usize) -> u128 {
        let mut b = [0; 16];
        let rest = self.bytes.get(byte..).unwrap_or(&[]);
        let n = rest.len().min(16);
        b[..n].copy_from_slice(&rest[..n]);
        u128::from_le_bytes(b)
    }

    /// At least 57 bits from bit `at` on.
    #[inline(always)]
    fn peek(self, at: usize) -> u64 {
        let byte = at / 8;
        match self.bytes.get(byte..byte + 8) {
            Some(b) => u64::from_le_bytes(b.try_into().unwrap()) >> (at % 8),
            None => (self.tail(byte) >> (at % 8)) as u64,
        }
    }

    /// At least 121 bits from bit `at` on.
    ///
    /// # Safety
    /// With `INSIDE`, the 16 bytes from `at / 8` on must lie in the packet.
    #[inline(always)]
    unsafe fn peek_wide<const INSIDE: bool>(self, at: usize) -> u128 {
        let byte = at / 8;
        let raw = if INSIDE {
            debug_assert!(byte + 16 <= self.bytes.len());
            u128::from_le(self.bytes.as_ptr().add(byte).cast::<u128>().read_unaligned())
        } else {
            self.tail(byte)
        };
        raw >> (at % 8)
    }
}

/// A channel that the rules of §7 turn away.
pub struct Refused;

/// Values that the decoder makes once and that reading needs.
pub struct Scales {
    of_index: [f32; 128],
    of_exponent: [f32; 32],
}

impl Scales {
    pub fn new() -> Self {
        Scales {
            of_index: std::array::from_fn(|q| scale_of(q as u32)),
            of_exponent: std::array::from_fn(|e| exponent_factor(e as u32)),
        }
    }
}

/// Reads one channel from bit `at` on into `x` and returns the bit behind it.
/// `x` has eight places more than the transform length; those receive rubbish.
pub fn read(body: Body, mut at: usize, layout: &Layout, scales: &Scales, x: &mut [f32]) -> Result<usize, Refused> {
    let len = layout.len;
    assert!(x.len() >= len + 8);
    let limit = Limit::new(body.bytes.len());
    if limit.stops_channel(at, layout.bands) {
        return Err(Refused);
    }
    for v in &mut x[..2] {
        let word = body.peek(at) as u32;
        let size = (word >> 5 & 0x7f_ffff) as f32 * scales.of_exponent[(word & 31) as usize];
        *v = f32::from_bits(size.to_bits() ^ (word >> 28 & 1) << 31);
        at += 29;
    }

    let mut gain = [0f32; MAX_BANDS];
    for group in gain[..layout.bands].chunks_mut(8) {
        let mut word = body.peek(at);
        for g in group.iter_mut() {
            *g = scales.of_index[(word & 127) as usize];
            word >>= 7;
        }
        at += 7 * group.len();
    }

    let mut i = 2;
    while i < len {
        if limit.stops_run(at) {
            return Err(Refused);
        }
        let word = body.peek(at) as usize;
        let long = word & 1;
        let units = if long == 1 { RUN_UNITS[word >> 1 & 15] as usize } else { 1 };
        let width = word >> (1 + 4 * long) & 15;
        at += 5 + 4 * long;
        let count = (8 * units).min(len - i);
        if width == 0 {
            x[i..i + count].fill(0.0);
        } else {
            if limit.stops_values(at, width, count) {
                return Err(Refused);
            }
            // The run is inside `x` with its last group rounded up to eight.
            let room = &mut x[i..i + count.next_multiple_of(8)];
            // SAFETY: `room` holds whole groups. No load of the run starts behind its last bit,
            // so with 16 more bytes there every load is inside the packet.
            at = unsafe {
                if (at + (width + 1) * count) / 8 + 16 <= body.bytes.len() {
                    run::<true>(body, at, width, count, room)
                } else {
                    run::<false>(body, at, width, count, room)
                }
            };
        }
        i += count;
    }

    let late = if fault!(BandShift) { 2 } else { 0 };
    for (b, &g) in gain[..layout.bands].iter().enumerate() {
        let from = layout.starts[b] + if b > 0 { late } else { 0 };
        let to = if b + 1 < layout.bands { layout.starts[b + 1] + late } else { len };
        x[from..to].iter_mut().for_each(|v| *v *= g);
    }
    Ok(at)
}

/// One run with a width above zero: magnitudes, then the signs of those that are not zero.
///
/// # Safety
/// `room` has `count` places rounded up to a multiple of eight, 1 <= `width` <= 15, and with
/// `INSIDE` 16 bytes can be loaded at every bit up to the end of the run.
#[inline(always)]
unsafe fn run<const INSIDE: bool>(body: Body, at: usize, width: usize, count: usize, room: &mut [f32]) -> usize {
    let cut = &CUTS[width & 15];
    let pick = [vld1q_u8(cut.pick[0].as_ptr()), vld1q_u8(cut.pick[1].as_ptr())];
    let drop = [vld1q_s8(cut.drop[0].as_ptr()), vld1q_s8(cut.drop[1].as_ptr())];
    let keep = vdupq_n_u16((1 << width) - 1);
    let lane = vld1_u8(LANE.as_ptr());
    let mut sign_at = at + width * count;
    let mut left = count;
    let mut from = at;
    let mut to = room.as_mut_ptr();
    while left > 0 {
        let raw: uint8x16_t = std::mem::transmute(body.peek_wide::<INSIDE>(from));
        let fields = if width <= NARROW_MAX {
            vshlq_u16(vreinterpretq_u16_u8(vqtbl1q_u8(raw, pick[0])), vreinterpretq_s16_s8(drop[0]))
        } else {
            let a = vshlq_u32(vreinterpretq_u32_u8(vqtbl1q_u8(raw, pick[0])), vreinterpretq_s32_s8(drop[0]));
            let b = vshlq_u32(vreinterpretq_u32_u8(vqtbl1q_u8(raw, pick[1])), vreinterpretq_s32_s8(drop[1]));
            vuzp1q_u16(vreinterpretq_u16_u32(a), vreinterpretq_u16_u32(b))
        };
        let mut size = vandq_u16(fields, keep);
        if left < 8 {
            // Only the last run of a channel: the fields behind the cut are other data.
            let inside = vcltq_u16(vmovl_u8(vld1_u8([0, 1, 2, 3, 4, 5, 6, 7].as_ptr())), vdupq_n_u16(left as u16));
            size = vandq_u16(size, inside);
        }
        let used = vand_u8(vmovn_u16(vtstq_u16(size, size)), lane);
        let set = if fault!(SignOfZero) { 255 } else { vaddv_u8(used) as usize };
        let signs = if INSIDE { body.peek_wide::<true>(sign_at) as u64 } else { body.peek(sign_at) } as u8;
        let negative = vtst_u8(vdup_n_u8(signs), vld1_u8(SIGN_BIT[set].as_ptr()));
        sign_at += SIGN_BIT_COUNT[set] as usize;
        let flip = vmovl_s8(vreinterpret_s8_u8(negative));
        let value = vsubq_s16(veorq_s16(vreinterpretq_s16_u16(size), flip), flip);
        vst1q_f32(to, vcvtq_f32_s32(vmovl_s16(vget_low_s16(value))));
        vst1q_f32(to.add(4), vcvtq_f32_s32(vmovl_high_s16(value)));
        to = to.add(8);
        from += 8 * width;
        left = left.saturating_sub(8);
    }
    sign_at
}

static SIGN_BIT_COUNT: [u8; 256] = {
    let mut all = [0; 256];
    let mut set = 0;
    while set < 256 {
        all[set] = (set as u32).count_ones() as u8;
        set += 1;
    }
    all
};

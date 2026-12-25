// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! What the bits mean: frame flags, edge lists, types, vectors, quantisers, patterns, DC differences, coefficients (01, 02, 03 3.1, 04 4.1).
use crate::bits::Bits;
use crate::tables::*;
use crate::{Error, Layout};

/// (01, 1.4)
#[derive(Clone, Copy, Debug)]
pub struct FrameFlags(pub u32);
impl FrameFlags {
    /// The limit of the slopes (06, 6.3).
    pub fn slope_limit(self) -> i16 {
        8 * (self.0 & 0xff) as i16
    }
    pub fn vertical_edges(self) -> bool {
        self.0 >> 14 & 1 == 0
    }
    pub fn horizontal_edges(self) -> bool {
        self.0 >> 15 & 1 == 0
    }
    pub fn edge_lists(self) -> bool {
        self.0 >> 16 & 1 == 1
    }
    pub fn signed_limits(self) -> bool {
        self.0 >> 17 & 1 == 1
    }
    pub fn wide_dc(self) -> bool {
        self.0 >> 18 & 1 == 1
    }
    pub fn constant_alpha(self) -> Option<u8> {
        (self.0 >> 19 & 1 == 1).then_some((self.0 >> 24) as u8)
    }
}

/// The head of a packet: the flags, and the bytes from the start of each slice to the end of the packet.
pub fn head<'a>(l: &Layout, packet: &'a [u8]) -> Result<(FrameFlags, Vec<&'a [u8]>), Error> {
    if packet.len() < l.head() {
        return Err(Error::Short);
    }
    let word = |i: usize| u32::from_le_bytes(packet[4 * i..4 * i + 4].try_into().unwrap());
    if word(0) >> 13 & 1 == 0 {
        return Err(Error::Refused);
    }
    let slices = (0..l.slices.len())
        .map(|k| match k {
            0 => Ok(&packet[l.head()..]),
            _ if l.slices[k].1 == 0 => Ok(&packet[..0]),
            _ => packet.get(word(k) as usize..).filter(|s| !s.is_empty()).ok_or(Error::SlicePosition),
        })
        .collect::<Result<_, _>>()?;
    Ok((FrameFlags(word(0)), slices))
}

/// One list of unfiltered edges (01, 1.5): entry i is the edge at 8 (i + 1).
pub fn edge_list(b: &mut Bits, out: &mut [bool]) {
    b.fill();
    if !b.flag() {
        for v in out {
            b.fill();
            *v = b.flag();
        }
        return;
    }
    let (mut at, mut turn, mut v) = (0, false, false);
    while at < out.len() {
        b.fill();
        let rest = out.len() - at;
        let run = b.flag();
        v = if turn { !v } else { b.flag() };
        if run {
            let k = if rest < 4 { 2 } else if rest < 16 { 4 } else { 5 };
            let mut n = (k as usize + 1 + usize::from(!turn)).min(rest);
            turn = true;
            if n < rest {
                let more = b.read(k);
                turn = more != (1 << k) - 1;
                n = (n + more as usize).min(rest);
            }
            out[at..at + n].fill(v);
            at += n;
        } else {
            out[at] = v;
            let n = 4.min(rest - 1);
            for o in &mut out[at + 1..at + 1 + n] {
                *o = b.flag();
            }
            at += 1 + n;
            turn = false;
        }
    }
}

/// Macroblock types (01, 1.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Motion,
    MotionResidual,
    Skip,
    Intra,
}
pub const KINDS_AT_ROW_START: [Kind; 4] = [Kind::Motion, Kind::MotionResidual, Kind::Skip, Kind::Intra];
/// Bits must be filled.
#[inline(always)]
pub fn kind(b: &mut Bits, list: &mut [Kind; 4]) -> Kind {
    // `1`, `01`, `000`, `001`
    let (place, len) = [(2, 3), (0, 1), (1, 2), (0, 1), (3, 3), (0, 1), (1, 2), (0, 1)][b.acc as usize & 7];
    b.drop(len);
    let k = list[place];
    if place > 0 {
        list.swap(place, place - 1);
    }
    k
}

/// A vector in half luma samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C, align(4))]
pub struct Vector {
    pub x: i16,
    pub y: i16,
}

/// By the next seven bits: length and difference; length 0 = escape.
static SHORT_VECTORS: [(u8, i8); 128] = {
    let mut t = [(0, 0); 128];
    let mut i = 0;
    while i < 128 {
        let mut s = 0;
        while s < 15 {
            let (v, n, d) = VECTOR_CODES[s];
            if i as u32 & ((1 << n) - 1) == v {
                t[i] = (n as u8, d as i8);
            }
            s += 1;
        }
        i += 1;
    }
    t
};
#[inline(always)]
fn vector_part(b: &mut Bits) -> Result<i16, Error> {
    b.fill();
    let (n, d) = SHORT_VECTORS[b.acc as usize & 127];
    if n != 0 {
        b.drop(u32::from(n));
        return Ok(i16::from(d));
    }
    b.drop(4);
    // Longer ones than 15 bits would leave 16-bit vectors: no picture is that large.
    let z = b.count(false, 12);
    if z > 11 {
        return Err(Error::Vector);
    }
    b.drop(z + 1);
    let e = b.read(z + 4) + (1 << (z + 4)) - 1;
    Ok((e as i32 >> 1 ^ -(e as i32 & 1)) as i16)
}
/// The vector differences of a macroblock, or `Err(d)` in `Ok` form: one difference for all four quarters.
#[inline]
pub fn vectors(b: &mut Bits) -> Result<(bool, [Vector; 4]), Error> {
    b.fill();
    let one = b.flag();
    let mut d = [Vector::default(); 4];
    if b.acc & 0xff == 0xff {
        b.drop(if one { 2 } else { 8 });
        return Ok((one, d));
    }
    let n = if one { 1 } else { 4 };
    for v in &mut d[..n] {
        v.x = vector_part(b)?;
    }
    for v in &mut d[..n] {
        v.y = vector_part(b)?;
    }
    Ok((one, d))
}

/// The change of a quantiser (02, 2.1), applied to its prediction.
#[inline(always)]
pub fn quantiser(b: &mut Bits, prediction: i8) -> Result<i8, Error> {
    b.fill();
    let z = b.count(false, 4);
    b.drop(if z == 4 { 4 } else { z + 1 });
    let size = match z {
        3 => 3 + b.read(1),
        4 => 5 + b.read(5),
        _ => z,
    } as i8;
    let q = if size != 0 && b.flag() { prediction - size } else { prediction + size };
    if (0..=36).contains(&q) { Ok(q) } else { Err(Error::Quantiser) }
}

/// The blocks with coefficients of the plane of a macroblock, and which run code they use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pattern {
    pub coded: u16,
    /// The second set of bits: any bit set = code A.
    pub second: u16,
}
/// Sixteen blocks (02, 2.2).
#[inline]
pub fn pattern16(b: &mut Bits, before: Pattern, wide_dc: bool) -> Pattern {
    b.fill();
    let ones = before.coded.count_ones();
    let (ones, invert) = if ones >= 8 { (16 - ones, 0xffff) } else { (ones, 0) };
    let mut coded = 0;
    if !b.flag() {
        if ones > 3 {
            coded = b.read(16) as u16;
        } else {
            // Each group: a 1, or a 0 and four bits. No branch, since no guess would be good.
            for g in 0..4 {
                let v = b.acc as u16;
                let there = v & 1 ^ 1;
                coded |= (v >> 1 & 15 & there.wrapping_neg()) << (4 * g);
                b.drop(1 + 4 * u32::from(there));
            }
        }
    }
    coded ^= invert;
    let copy = if wide_dc && coded == 0 { false } else { b.flag() };
    Pattern { coded, second: if copy { coded } else { 0 } }
}
/// Four blocks (02, 2.2).
#[inline]
pub fn pattern4(b: &mut Bits, before: Pattern) -> Pattern {
    b.fill();
    if b.flag() {
        Pattern { coded: if before.coded.count_ones() >= 2 { 15 } else { 0 }, second: before.second }
    } else {
        let coded = b.read(4) as u16;
        Pattern { coded, second: if b.flag() { coded } else { 0 } }
    }
}

const DC_BITS: u32 = 10;
/// The next two DC sizes, when both are whole in DC_BITS bits, as all pairs of sizes up to 3 are: length (0 = one is longer), first, second.
///
/// Two at a time gives a fixed number of steps for a plane. More at once would be fewer steps, but their number would be a guess.
static DC_PAIRS: [(u8, [i8; 2]); 1 << DC_BITS] = {
    let mut t = [(0, [0; 2]); 1 << DC_BITS];
    let mut i = 0;
    while i < t.len() {
        let (one, first) = dc_size(i as u64);
        if one < DC_BITS {
            let (two, second) = dc_size(i as u64 >> one);
            if one + two <= DC_BITS {
                t[i] = ((one + two) as u8, [first as i8, second as i8]);
            }
        }
        i += 1;
    }
    t
};
/// The code that levels and DC differences share, without the sign (02, 2.4 and 03, 3.1): ones up to a 0, at most eleven, and the bit after
/// them. Up to `short` ones: their number is the size. More: as many further bits as there are ones too many, x, for x + 2^k + 2.
/// Gives the length and the size.
const fn coded_size(bits: u64, short: u32) -> (u32, i32) {
    let run = (!bits).trailing_zeros();
    let ones = if run > 11 { 11 } else { run };
    if ones <= short {
        return (ones + 1, ones as i32);
    }
    let (k, tail) = (ones - short, bits >> (ones + 1));
    (ones + 1 + k, 2 + ((1 << k) | (tail & !(!0 << k))) as i32)
}
/// A size with the sign bit that follows it.
const fn signed(bits: u64, (len, size): (u32, i32)) -> (u32, i32) {
    let negative = (bits >> len & 1) as i32;
    (len + 1, size * (1 - 2 * negative))
}
/// Length and value of one DC difference before scaling. A 0 has no sign.
const fn dc_size(bits: u64) -> (u32, i32) {
    if bits & 1 == 0 { (1, 0) } else { signed(bits, coded_size(bits, 3)) }
}
/// Length and value of a level: its short sizes count from 1.
#[inline(always)]
const fn level_code(bits: u64) -> (u32, i32) {
    let (len, size) = coded_size(bits, 2);
    signed(bits, (len, if len <= 3 { size + 1 } else { size }))
}
/// The DC differences of a plane of N x N blocks. False: all are 0.
#[inline(always)]
pub fn dc_differences<const N: usize>(bits: &mut Bits, q: i8, out: &mut [i32; 16]) -> bool {
    use std::arch::aarch64::*;
    let mut b = bits.at;
    b.fill();
    let sent = b.flag();
    if sent {
        let mut sizes = [0i16; 16];
        for pair in sizes[..N * N].as_chunks_mut::<2>().0 {
            b.fill();
            let (len, two) = DC_PAIRS[b.acc as usize & ((1 << DC_BITS) - 1)];
            if len != 0 {
                *pair = two.map(i16::from);
                b.drop(u32::from(len));
            } else {
                // Each has at most 22 bits.
                for v in pair {
                    let (len, size) = dc_size(b.acc);
                    b.drop(len);
                    *v = size as i16;
                }
            }
        }
        let scale = DC_SCALE[usize::from(q.max(8) as u8) % 37];
        for i in (0..N * N).step_by(4) {
            // SAFETY: four values inside both arrays. The size is scaled and rounded without its sign.
            unsafe {
                let v = vmovl_s16(vld1_s16(sizes.as_ptr().add(i)));
                let u = vrshrq_n_u32::<10>(vmulq_n_u32(vreinterpretq_u32_s32(vabsq_s32(v)), scale));
                let sign = vshrq_n_s32::<31>(v);
                vst1q_s32(out.as_mut_ptr().add(i), vsubq_s32(veorq_s32(vreinterpretq_s32_u32(u), sign), sign));
            }
        }
    }
    bits.at = b;
    sent
}

const STEP_BITS: u32 = 11;
/// What the next STEP_BITS bits hold: up to two pairs of zeros and level, and the end symbol after them, as far as they are whole.
#[derive(Clone, Copy)]
#[repr(C, align(8))]
struct Step {
    /// Length of all that is in here; 0 = the first symbol or its level is longer, or a rarer symbol: read it the long way.
    len: u8,
    /// Places to go on. The long way: the first symbol.
    places: u8,
    /// Where the two levels stand, from the present place. One that is not there is a level 0 at the place where the next one will come,
    /// so that both can always be written. The long way: `at[0]` is the length of the first symbol, without its level.
    at: [u8; 2],
    levels: [i8; 2],
    count: u8,
    end: bool,
}
static STEPS: [[Step; 1 << STEP_BITS]; 2] = [steps(0), steps(1)];
/// The symbol at the start of the bits.
const fn symbol(code: usize, bits: u32) -> usize {
    let mut s = 0;
    while bits & ((1 << RUN_CODES[code][s].1) - 1) != RUN_CODES[code][s].0 {
        s += 1;
    }
    s
}
const fn steps(code: usize) -> [Step; 1 << STEP_BITS] {
    let mut t = [Step { len: 0, places: 0, at: [0; 2], levels: [0; 2], count: 0, end: false }; 1 << STEP_BITS];
    let mut i = 0;
    while i < t.len() {
        let e = &mut t[i];
        loop {
            // Unknown bits above are 0 here: what is found counts only when it ends before them.
            let bits = i as u32 >> e.len;
            let s = symbol(code, bits);
            let len = e.len as u32 + RUN_CODES[code][s].1;
            if s == RUN_END && len <= STEP_BITS {
                e.len = len as u8;
                e.end = true;
                break;
            }
            let (n, v) = level_code(i as u64 >> len);
            if s > 10 || len + n > STEP_BITS || e.count == 2 {
                break;
            }
            e.len = (len + n) as u8;
            e.at[e.count as usize] = e.places + s as u8;
            e.levels[e.count as usize] = v as i8;
            e.places += s as u8 + 1;
            e.count += 1;
        }
        let mut k = e.count as usize;
        while k < 2 {
            e.at[k] = e.places;
            k += 1;
        }
        if e.len == 0 {
            // No symbol is longer than the bits of the table.
            let s = symbol(code, i as u32);
            (e.places, e.at[0]) = (s as u8, RUN_CODES[code][s].1 as u8);
        }
        i += 1;
    }
    t
}

/// Place and weight of each coefficient in stream order, by weight set and quantiser & 3: the weight in bits 0 to 15, the place from bit
/// PLACE on. Of level x weight only the bits below PLACE count, so nobody has to take the place away before the product.
const PLACE: u32 = 23;
static ORDERED_WEIGHTS: [[[u32; 64]; 4]; 3] = {
    let mut t = [[[0; 64]; 4]; 3];
    let mut i = 0;
    while i < 3 * 4 * 64 {
        let (set, q, n) = (i / 256, i / 64 % 4, i % 64);
        let place = SCAN[n] as usize;
        t[set][q][n] = (place as u32) << PLACE | WEIGHTS[set][q][place] as u32;
        i += 1;
    }
    t
};

/// How the coefficients of a plane are read.
#[derive(Clone, Copy)]
pub struct Reading {
    steps: &'static [Step; 1 << STEP_BITS],
    weights: &'static [u32; 64],
    shift: u32,
}
impl Reading {
    /// `set`: 0 intra luma, 1 intra chroma, 2 residual.
    #[inline]
    pub fn new(p: Pattern, set: usize, q: i8) -> Reading {
        let code = usize::from(p.second == 0);
        Reading { steps: &STEPS[code], weights: &ORDERED_WEIGHTS[set][q as usize & 3], shift: q as u32 >> 2 }
    }
    /// Symbol and length at the start of the bits.
    #[cold]
    #[inline(never)]
    fn first_symbol(&self, bits: u32) -> (usize, u32) {
        let code = usize::from(std::ptr::eq(self.steps, &STEPS[1]));
        let s = symbol(code, bits);
        (s, RUN_CODES[code][s].1)
    }
}

/// The coefficients of one block (02, 2.4), except that at place 0. `out` is cleared first. Returns how many levels came, and the last
/// place in stream order that can hold one.
#[inline(always)]
pub fn coefficients(bits: &mut Bits, r: &Reading, out: &mut std::mem::MaybeUninit<[i16; 64]>) -> (u32, u32) {
    let out = out.write([0; 64]);
    let mut b = bits.at;
    let (mut n, mut count) = (1usize, 0);
    macro_rules! put {
        ($w:expr, $level:expr) => {{
            let w: u32 = $w;
            // 32 bits that wrap, rounded, of which 16 are kept.
            let v = (w << r.shift).wrapping_mul($level as u32).wrapping_add(64) >> 7;
            out[(w >> PLACE) as usize & 63] = v as i16;
        }};
    }
    'block: while n < 64 {
        // The longest symbol with its escape and level has 37 bits, and a step has 11: one filling is enough for a step and either.
        b.fill();
        let mut s = &r.steps[b.acc as usize & ((1 << STEP_BITS) - 1)];
        for again in [true, false] {
            let next = n + usize::from(s.places);
            // Near place 63 one symbol at a time: after that place nothing follows, not even the end.
            if s.len == 0 || next >= 64 {
                break;
            }
            // SAFETY: both levels stand at `next` or before it, and `next` is below 64.
            let w = unsafe { [*r.weights.get_unchecked(n + usize::from(s.at[0])), *r.weights.get_unchecked(n + usize::from(s.at[1]))] };
            put!(w[0], i32::from(s.levels[0]));
            put!(w[1], i32::from(s.levels[1]));
            count += u32::from(s.count);
            n = next;
            b.drop(u32::from(s.len));
            if s.end {
                break 'block;
            }
            if !again {
                continue 'block;
            }
            s = &r.steps[b.acc as usize & ((1 << STEP_BITS) - 1)];
        }
        // The long way. A step of the table that only came too near to the end has its first symbol looked for.
        let (symbol, len) = if s.len == 0 { (usize::from(s.places), u32::from(s.at[0])) } else { r.first_symbol(b.acc as u32) };
        b.drop(len);
        let levels = match symbol {
            RUN_END => break,
            RUN_SEVEN => 7,
            RUN_ESCAPE => {
                n += b.read(6) as usize;
                1
            }
            zeros => {
                n += zeros;
                1
            }
        };
        for _ in 0..levels {
            // Zeros past place 63: no level belongs to them.
            if n > 63 {
                break;
            }
            b.fill();
            let (len, v) = level_code(b.acc);
            b.drop(len);
            put!(r.weights[n], v);
            count += 1;
            n += 1;
        }
    }
    bits.at = b;
    (count, n.min(64) as u32 - 1)
}

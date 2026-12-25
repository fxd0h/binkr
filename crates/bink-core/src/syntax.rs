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
/// Up to four DC sizes that are whole in the next DC_BITS bits. Bits 0 to 31: the signed sizes, a byte each. Bits 32 to 39: how many; 0 = the
/// first is longer. Bits 40 to 47: their length together. Bits 48 up: a mark at the last bit of each.
static DC_SIZES: [u64; 1 << DC_BITS] = {
    let mut t = [0; 1 << DC_BITS];
    let mut i = 0;
    while i < t.len() {
        let (mut at, mut n, mut e) = (0, 0, 0u64);
        while n < 4 {
            let (len, size) = dc_size(i as u64 >> at);
            if at + len > DC_BITS {
                break;
            }
            at += len;
            e |= (size as i8 as u8 as u64) << (8 * n) | 1 << (47 + at);
            n += 1;
        }
        t[i] = e | (n as u64) << 32 | (at as u64) << 40;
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
        let mut sizes = [0i16; 16 + 4];
        let mut i = 0;
        while i < N * N {
            b.fill();
            let e = DC_SIZES[b.acc as usize & ((1 << DC_BITS) - 1)];
            let n = (e >> 32 & 0xff) as usize;
            if n == 0 {
                let (len, size) = dc_size(b.acc);
                b.drop(len);
                sizes[i & 15] = size as i16;
                i += 1;
                continue;
            }
            // SAFETY: four values at i < 16 of twenty.
            unsafe { vst1_s16(sizes.as_mut_ptr().add(i & 15), vget_low_s16(vmovl_s8(vcreate_s8(e & 0xffff_ffff)))) };
            if n <= N * N - i {
                b.drop((e >> 40 & 0xff) as u32);
            } else {
                // Some of them belong to what follows.
                let mut ends = e >> 48;
                (i + 1..N * N).for_each(|_| ends &= ends - 1);
                b.drop(ends.trailing_zeros() + 1);
            }
            i += n;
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
    /// Places to go on.
    places: u8,
    /// Where the two levels stand, from the present place. One that is not there is a level 0 at the place where the next one will come,
    /// so that both can always be written.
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
        i += 1;
    }
    t
}

/// Place and weight of each coefficient in stream order: `place << 16 | weight`, by weight set and quantiser & 3.
static ORDERED_WEIGHTS: [[[u32; 64]; 4]; 3] = {
    let mut t = [[[0; 64]; 4]; 3];
    let mut i = 0;
    while i < 3 * 4 * 64 {
        let (set, q, n) = (i / 256, i / 64 % 4, i % 64);
        let place = SCAN[n] as usize;
        t[set][q][n] = (place as u32) << 16 | WEIGHTS[set][q][place] as u32;
        i += 1;
    }
    t
};

/// How the coefficients of a plane are read.
#[derive(Clone, Copy)]
pub struct Reading {
    steps: &'static [Step; 1 << STEP_BITS],
    code: usize,
    weights: &'static [u32; 64],
    shift: u32,
}
impl Reading {
    /// `set`: 0 intra luma, 1 intra chroma, 2 residual.
    #[inline]
    pub fn new(p: Pattern, set: usize, q: i8) -> Reading {
        let code = usize::from(p.second == 0);
        Reading { steps: &STEPS[code], code, weights: &ORDERED_WEIGHTS[set][q as usize & 3], shift: q as u32 >> 2 }
    }
}

/// The coefficients of one block (02, 2.4), except that at place 0. `out` is cleared first. Returns how many levels came, and the last
/// place in stream order that can hold one.
#[inline(always)]
pub fn coefficients(bits: &mut Bits, r: &Reading, out: &mut std::mem::MaybeUninit<[i16; 64]>) -> (u32, u32) {
    let out = out.write([0; 64]);
    let mut b = bits.at;
    let (mut n, mut count) = (1usize, 0);
    let mut put = |n: usize, level: i32| {
        let w = r.weights[n & 63];
        // 32 bits that wrap, rounded, of which 16 are kept.
        let v = level.wrapping_mul(((w & 0xffff) << r.shift) as i32).wrapping_add(64) >> 7;
        out[(w >> 16) as usize & 63] = v as i16;
    };
    while n < 64 {
        // The longest symbol with its escape and level has 37 bits.
        b.fill();
        let s = &r.steps[b.acc as usize & ((1 << STEP_BITS) - 1)];
        let next = n + usize::from(s.places);
        // Near place 63 one symbol at a time: after that place nothing follows, not even the end.
        if s.len != 0 && next < 64 {
            put(n + usize::from(s.at[0]), i32::from(s.levels[0]));
            put(n + usize::from(s.at[1]), i32::from(s.levels[1]));
            count += u32::from(s.count);
            n = next;
            b.drop(u32::from(s.len));
            if s.end {
                break;
            }
            continue;
        }
        let symbol = symbol(r.code, b.acc as u32);
        b.drop(RUN_CODES[r.code][symbol].1);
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
            put(n, v);
            count += 1;
            n += 1;
        }
    }
    bits.at = b;
    (count, n.min(64) as u32 - 1)
}

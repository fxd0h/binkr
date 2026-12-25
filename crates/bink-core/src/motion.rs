// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Vectors and the prediction from the previous picture (04).
use crate::syntax::{FrameFlags, Vector};
use crate::lanes::Lanes;
use std::arch::aarch64::*;

#[inline(always)]
fn median(a: Vector, b: Vector, c: Vector) -> Vector {
    let m = |a: i16, b: i16, c: i16| a.min(b).max(a.max(b).min(c));
    Vector {
        x: m(a.x, b.x, c.x),
        y: m(a.y, b.y, c.y),
    }
}
#[inline(always)]
fn plus(a: Vector, b: Vector) -> Vector {
    Vector {
        x: a.x.wrapping_add(b.x),
        y: a.y.wrapping_add(b.y),
    }
}

/// The vectors of the macroblocks around, by quarter as in 04, 4.1.
#[derive(Clone, Copy)]
pub struct Around {
    pub above: Option<[Vector; 4]>,
    pub left: Option<[Vector; 4]>,
    /// The lower right quarter of the macroblock above left; used when both others exist.
    pub corner: Vector,
}

/// (04, 4.2) `d` = the differences; `one`: the first stands for all quarters.
#[inline]
pub fn vectors(n: &Around, one: bool, d: &[Vector; 4]) -> [Vector; 4] {
    let first = match (&n.above, &n.left) {
        (Some(a), Some(l)) => median(a[2], l[1], n.corner),
        (Some(a), None) => median(a[0], a[2], a[3]),
        (None, Some(l)) => median(l[0], l[1], l[3]),
        (None, None) => Vector::default(),
    };
    let v0 = plus(first, d[0]);
    if one {
        return [v0; 4];
    }
    let (v1, v2);
    match (&n.above, &n.left) {
        (Some(a), l) => {
            v1 = plus(median(a[2], a[3], v0), d[1]);
            v2 = plus(if let Some(l) = l { median(l[1], l[3], v0) } else { median(a[2], v0, v1) }, d[2]);
        }
        (None, Some(l)) => {
            v2 = plus(median(l[1], l[3], v0), d[2]);
            v1 = plus(median(l[1], v0, v2), d[1]);
        }
        (None, None) => (v1, v2) = (plus(v0, d[1]), plus(v0, d[2])),
    }
    [v0, v1, v2, plus(median(v0, v1, v2), d[3])]
}

/// The same where all neighbours exist. `here` is the place of the upper left quarter among the vectors, `row` the step to the row below.
///
/// # Safety
/// The vectors above, left and above left of `here` must be readable.
#[inline(always)]
pub unsafe fn vectors_inside(here: *const Vector, row: usize, one: bool, d: &[Vector; 4]) -> [Vector; 4] {
    unsafe {
        let get = |p: *const Vector| vreinterpret_s16_u32(vld1_dup_u32(p.cast()));
        let mid = |a, b, c| vmax_s16(vmin_s16(a, b), vmin_s16(vmax_s16(a, b), c));
        let above = here.sub(row);
        let (a2, a3, l1, l3) = (get(above), get(above.add(1)), get(here.sub(1)), get(here.add(row).sub(1)));
        let d = |i: usize| get(&d[i]);
        let v0 = vadd_s16(mid(a2, l1, get(above.sub(1))), d(0));
        let mut out = [Vector::default(); 4];
        let to = out.as_mut_ptr().cast::<i16>();
        if one {
            vst1q_s16(to, vcombine_s16(v0, v0));
            return out;
        }
        let (v1, v2) = (vadd_s16(mid(a2, a3, v0), d(1)), vadd_s16(mid(l1, l3, v0), d(2)));
        let v3 = vadd_s16(mid(v0, v1, v2), d(3));
        let pair = |a, b| vreinterpret_s16_s32(vzip1_s32(vreinterpret_s32_s16(a), vreinterpret_s32_s16(b)));
        vst1q_s16(to, vcombine_s16(pair(v0, v1), pair(v2, v3)));
        out
    }
}
/// The largest part of any of the vectors, without its sign.
#[inline(always)]
pub fn longest(v: &[Vector; 4]) -> i32 {
    // SAFETY: four vectors are eight 16-bit numbers.
    unsafe { i32::from(vmaxvq_u16(vreinterpretq_u16_s16(vabsq_s16(vld1q_s16(v.as_ptr().cast()))))) }
}

/// Asks for the line with this sample. Any address will do.
#[inline(always)]
pub fn prefetch(p: *const u8) {
    // SAFETY: the instruction never faults and changes nothing.
    unsafe { std::arch::asm!("prfm pldl1keep, [{}]", in(reg) p, options(readonly, nostack, preserves_flags)) };
}

/// One component of a position in the previous picture, limited (04, 4.3). `size`: the drawn size in luma samples. The result always
/// leaves room for the filters: 0 to 2 size - 32 when even, 5 to 2 size - 37 when odd.
#[inline(always)]
pub fn limit(position: i32, size: i32, f: FrameFlags) -> i32 {
    let odd = position & 1;
    if f.signed_limits() {
        let least = 5 * odd;
        position.clamp(least, least + 2 * size - 32 - 10 * odd)
    } else {
        let least = 4 * odd;
        let most = 2 * size - 32 - 10 * odd;
        if (position.wrapping_sub(least)) as u32 <= most as u32 {
            position
        } else if (position as u32) < least as u32 {
            least
        } else {
            most
        }
    }
}

/// Sixteen samples of a row before the last shift: left half, right half.
type Row = [Lanes; 2];

/// The six samples a b c d e f around a half sample give ((19 (c + d)) >> 1) + ((a + f) >> 1) - 2 (b + e) (04, 4.4). Here from bytes: since
/// (19 s) >> 1 = 9 s + (s >> 1), the two halvings are done while the samples have 8 bits, by an instruction for sixteen of them.
///
/// Written as instructions, here and in `between_rows`: the compiler changes the order of the sums and then needs more of them.
#[inline(always)]
fn between_bytes([a, b, c, d, e, f]: [uint8x16_t; 6]) -> Row {
    let (left, right): (int16x8_t, int16x8_t);
    // SAFETY: only registers, and NEON is always there.
    unsafe {
        std::arch::asm!(
            "uhadd {near}.16b, {c:v}.16b, {d:v}.16b",
            "uhadd {far}.16b, {a:v}.16b, {f:v}.16b",
            "uaddl {left:v}.8h, {near}.8b, {far}.8b",
            "uaddl2 {right:v}.8h, {near}.16b, {far}.16b",
            "uaddl {near}.8h, {c:v}.8b, {d:v}.8b",
            "uaddl2 {far}.8h, {c:v}.16b, {d:v}.16b",
            "mla {left:v}.8h, {near}.8h, {k:v}.h[0]",
            "mla {right:v}.8h, {far}.8h, {k:v}.h[0]",
            "uaddl {near}.8h, {b:v}.8b, {e:v}.8b",
            "uaddl2 {far}.8h, {b:v}.16b, {e:v}.16b",
            "mls {left:v}.8h, {near}.8h, {k:v}.h[1]",
            "mls {right:v}.8h, {far}.8h, {k:v}.h[1]",
            a = in(vreg) a, b = in(vreg) b, c = in(vreg) c, d = in(vreg) d, e = in(vreg) e, f = in(vreg) f,
            k = in(vreg_low16) vreinterpretq_s16_s32(vdupq_n_s32(FACTORS)),
            near = out(vreg) _, far = out(vreg) _, left = out(vreg) left, right = out(vreg) right,
            options(pure, nomem, nostack, preserves_flags)
        );
    }
    [Lanes(left), Lanes(right)]
}
/// 9 and 2, sixteen bits each.
const FACTORS: i32 = 2 << 16 | 9;
/// The same from results of the first direction, which need 16 bits. They lie between -64 and 319, so nothing runs over.
#[inline(always)]
fn between_rows([a, b, c, d, e, f]: [Row; 6]) -> Row {
    let part = |i: usize| {
        let out: int16x8_t;
        // SAFETY: as above.
        unsafe {
            std::arch::asm!(
                "shadd {out:v}.8h, {a:v}.8h, {f:v}.8h",
                "add {sum}.8h, {c:v}.8h, {d:v}.8h",
                "ssra {out:v}.8h, {sum}.8h, #1",
                "mla {out:v}.8h, {sum}.8h, {k:v}.h[0]",
                "add {sum}.8h, {b:v}.8h, {e:v}.8h",
                "mls {out:v}.8h, {sum}.8h, {k:v}.h[1]",
                a = in(vreg) a[i].0, b = in(vreg) b[i].0, c = in(vreg) c[i].0, d = in(vreg) d[i].0, e = in(vreg) e[i].0, f = in(vreg) f[i].0,
                k = in(vreg_low16) vreinterpretq_s16_s32(vdupq_n_s32(FACTORS)),
                sum = out(vreg) _, out = out(vreg) out,
                options(pure, nomem, nostack, preserves_flags)
            );
        }
        Lanes(out)
    };
    [part(0), part(1)]
}
/// The last step: 8 is added, 4 bits go, the rest is limited to a byte.
#[inline(always)]
unsafe fn settle([left, right]: Row) -> uint8x16_t {
    unsafe { vcombine_u8(vqrshrun_n_s16::<4>(left.0), vqrshrun_n_s16::<4>(right.0)) }
}
/// Half samples along a row; `p` is the sample left of the first.
#[inline(always)]
unsafe fn along(p: *const u8) -> Row {
    unsafe {
        let shifted = |by: isize| vld1q_u8(p.offset(by));
        between_bytes([shifted(-2), shifted(-1), shifted(0), shifted(1), shifted(2), shifted(3)])
    }
}

/// A luma prediction, 16 or 32 square. `x`, `y`: the limited position in half samples.
///
/// # Safety
/// The position must come from [`limit`] for a plane of the drawn size at `prev`; the square at `dst` must be writable.
#[inline(always)]
pub unsafe fn luma(prev: *const u8, prev_pitch: isize, x: i32, y: i32, dst: *mut u8, pitch: isize, size: isize) {
    unsafe {
        let from = prev.offset((y >> 1) as isize * prev_pitch + (x >> 1) as isize);
        LUMA[usize::from(size == 32)][(2 * (y & 1) + (x & 1)) as usize](from, prev_pitch, dst, pitch)
    }
}
/// By size (16, 32), then 2 (y is half) + (x is half).
static LUMA: [[Fraction; 4]; 2] =
    [[whole::<16>, luma_across::<1>, luma_down::<1>, luma_both::<1>], [whole::<32>, luma_across::<2>, luma_down::<2>, luma_both::<2>]];

/// `W` = columns of sixteen; the square is 16 W high.
unsafe fn luma_across<const W: usize>(from: *const u8, from_pitch: isize, to: *mut u8, pitch: isize) {
    for y in 0..16 * W as isize {
        for x in 0..W {
            unsafe { vst1q_u8(to.offset(y * pitch).add(16 * x), settle(along(from.offset(y * from_pitch).add(16 * x)))) };
        }
    }
}
/// Goes down a column of sixteen: `$read` makes a row of the source ready once, `$mix` joins the six rows around each half sample. Four rows
/// a turn, so that the rows seldom change their registers.
macro_rules! go_down {
    ($rows:expr, $from:expr, $from_pitch:expr, $to:expr, $pitch:expr, $read:expr, $mix:expr) => {{
        let (mut from, mut to) = ($from.offset(-2 * $from_pitch), $to);
        let mut source = || {
            let row = $read(from);
            from = from.wrapping_offset($from_pitch);
            row
        };
        let (mut a, mut b, mut c, mut d, mut e) = (source(), source(), source(), source(), source());
        for _ in 0..$rows / 4 {
            let mut put = |rows| {
                vst1q_u8(to, settle($mix(rows)));
                to = to.wrapping_offset($pitch);
            };
            let f = source();
            put([a, b, c, d, e, f]);
            let g = source();
            put([b, c, d, e, f, g]);
            let h = source();
            put([c, d, e, f, g, h]);
            let i = source();
            put([d, e, f, g, h, i]);
            (a, b, c, d, e) = (e, f, g, h, i);
        }
    }};
}
unsafe fn luma_down<const W: usize>(from: *const u8, from_pitch: isize, to: *mut u8, pitch: isize) {
    for x in 0..W {
        unsafe { go_down!(16 * W as isize, from.add(16 * x), from_pitch, to.add(16 * x), pitch, |p| vld1q_u8(p), |r| between_bytes(r)) };
    }
}
unsafe fn luma_both<const W: usize>(from: *const u8, from_pitch: isize, to: *mut u8, pitch: isize) {
    for x in 0..W {
        // The rows between the two directions are rounded but not limited.
        let rounded = |p| unsafe { along(p) }.map(|v| v.round::<4>());
        unsafe { go_down!(16 * W as isize, from.add(16 * x), from_pitch, to.add(16 * x), pitch, rounded, between_rows) };
    }
}

/// Between two rows of samples at `f` quarters: ((4 - f) a + f b + 2) >> 2, exactly, by halving adds in 8 bits.
macro_rules! between {
    ($a:expr, $b:expr, $f:expr, $half:ident, $round:ident) => {
        match $f {
            1 => $round($a, $half($a, $b)),
            2 => $round($a, $b),
            _ => $round($b, $half($a, $b)),
        }
    };
}
macro_rules! chroma_size {
    ($name:ident, $size:expr, $load:ident, $store:ident, $half:ident, $round:ident, $wide:ty, $across:expr, $down:expr) => {
        #[inline(always)]
        unsafe fn $name<const FX: i32, const FY: i32>(from: *const u8, from_pitch: isize, to: *mut u8, pitch: isize) {
            unsafe {
                let row = |y: isize| $load(from.offset(y * from_pitch));
                let next = |y: isize| $load(from.offset(y * from_pitch + 1));
                if FY == 0 {
                    for y in 0..$size {
                        $store(to.offset(y * pitch), between!(row(y), next(y), FX, $half, $round));
                    }
                } else if FX == 0 {
                    let mut up = row(0);
                    for y in 0..$size {
                        let down = row(y + 1);
                        $store(to.offset(y * pitch), between!(up, down, FY, $half, $round));
                        up = down;
                    }
                } else {
                    let across = |y: isize| -> $wide { $across(row(y), next(y), FX as u8) };
                    let mut up = across(0);
                    for y in 0..$size {
                        let down = across(y + 1);
                        $store(to.offset(y * pitch), $down(up, down, FY as u16));
                        up = down;
                    }
                }
            }
        }
    };
}
/// (4 - f) a + f b in 16 bits.
#[inline(always)]
unsafe fn across8(a: uint8x8_t, b: uint8x8_t, f: u8) -> uint16x8_t {
    unsafe {
        if f == 2 {
            vshlq_n_u16::<1>(vaddl_u8(a, b))
        } else {
            vmlal_u8(vmull_u8(a, vdup_n_u8(4 - f)), b, vdup_n_u8(f))
        }
    }
}
/// ((4 - f) u + f d + 8) >> 4
#[inline(always)]
unsafe fn down8(u: uint16x8_t, d: uint16x8_t, f: u16) -> uint8x8_t {
    unsafe {
        if f == 2 {
            vrshrn_n_u16::<3>(vaddq_u16(u, d))
        } else {
            vrshrn_n_u16::<4>(vmlaq_n_u16(vmulq_n_u16(u, 4 - f), d, f))
        }
    }
}
#[inline(always)]
unsafe fn across16(a: uint8x16_t, b: uint8x16_t, f: u8) -> [uint16x8_t; 2] {
    unsafe { [across8(vget_low_u8(a), vget_low_u8(b), f), across8(vget_high_u8(a), vget_high_u8(b), f)] }
}
#[inline(always)]
unsafe fn down16(u: [uint16x8_t; 2], d: [uint16x8_t; 2], f: u16) -> uint8x16_t {
    unsafe { vcombine_u8(down8(u[0], d[0], f), down8(u[1], d[1], f)) }
}
chroma_size!(chroma8, 8, vld1_u8, vst1_u8, vhadd_u8, vrhadd_u8, uint16x8_t, across8, down8);
chroma_size!(chroma16, 16, vld1q_u8, vst1q_u8, vhaddq_u8, vrhaddq_u8, [uint16x8_t; 2], across16, down16);

/// Source, its pitch, target, its pitch.
pub type Fraction = unsafe fn(*const u8, isize, *mut u8, isize);
unsafe fn whole<const N: usize>(from: *const u8, from_pitch: isize, to: *mut u8, pitch: isize) {
    unsafe { copy(from, from_pitch, to, pitch, N, N as isize) }
}
/// By size (8, 16), then 4 fy + fx.
#[rustfmt::skip]
static CHROMA: [[Fraction; 16]; 2] = [
    [whole::<8>, chroma8::<1, 0>, chroma8::<2, 0>, chroma8::<3, 0>, chroma8::<0, 1>, chroma8::<1, 1>, chroma8::<2, 1>, chroma8::<3, 1>,
     chroma8::<0, 2>, chroma8::<1, 2>, chroma8::<2, 2>, chroma8::<3, 2>, chroma8::<0, 3>, chroma8::<1, 3>, chroma8::<2, 3>, chroma8::<3, 3>],
    [whole::<16>, chroma16::<1, 0>, chroma16::<2, 0>, chroma16::<3, 0>, chroma16::<0, 1>, chroma16::<1, 1>, chroma16::<2, 1>, chroma16::<3, 1>,
     chroma16::<0, 2>, chroma16::<1, 2>, chroma16::<2, 2>, chroma16::<3, 2>, chroma16::<0, 3>, chroma16::<1, 3>, chroma16::<2, 3>, chroma16::<3, 3>],
];

/// The filter of a chroma prediction (04, 4.5), 8 square or, for a whole macroblock, 16. `x`, `y`: the limited luma position, which counts
/// quarter chroma samples. A sample to the right or below is only read when it counts.
#[inline(always)]
pub fn chroma(x: i32, y: i32, whole: bool) -> Fraction {
    CHROMA[usize::from(whole)][(4 * (y & 3) + (x & 3)) as usize]
}

/// Rows of `width` bytes, a multiple of 8.
///
/// # Safety
/// Both rectangles must be valid and apart from each other.
#[inline]
pub unsafe fn copy(from: *const u8, from_pitch: isize, to: *mut u8, pitch: isize, width: usize, rows: isize) {
    unsafe {
        match width {
            8 => (0..rows).for_each(|y| vst1_u8(to.offset(y * pitch), vld1_u8(from.offset(y * from_pitch)))),
            16 => (0..rows).for_each(|y| vst1q_u8(to.offset(y * pitch), vld1q_u8(from.offset(y * from_pitch)))),
            32 => (0..rows).for_each(|y| vst1q_u8_x2(to.offset(y * pitch), vld1q_u8_x2(from.offset(y * from_pitch)))),
            _ => (0..rows).for_each(|y| std::ptr::copy_nonoverlapping(from.offset(y * from_pitch), to.offset(y * pitch), width)),
        }
    }
}

/// One bit for each pair of vectors that differ by more than 1 in x or y (06, 6.5): bit i for `a[i]` and `b[i]`, i < n <= 64.
///
/// # Safety
/// `n` rounded up to a multiple of 4 vectors must be readable at both.
#[inline]
pub unsafe fn apart(a: *const Vector, b: *const Vector, n: usize) -> u64 {
    unsafe {
        let bit = vld1q_u32([1u32, 2, 4, 8].as_ptr());
        let mut out = 0u64;
        for i in (0..n).step_by(4) {
            let d = vabdq_s16(vld1q_s16(a.add(i).cast()), vld1q_s16(b.add(i).cast()));
            let far = vreinterpretq_u32_u16(vcgtq_u16(vreinterpretq_u16_s16(d), vdupq_n_u16(1)));
            out |= u64::from(vaddvq_u32(vandq_u32(vtstq_u32(far, far), bit))) << i;
        }
        if n < 64 { out & ((1 << n) - 1) } else { out }
    }
}

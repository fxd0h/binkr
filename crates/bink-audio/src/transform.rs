// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

// The cosine transform of §6, in binary32 with NEON.
//
// Derivation (own). With N = 2M, take the samples in the order v = y0 y2 y4 .. y5 y3 y1. Their
// spectrum is V[k] = ½ e^{iπk/2N} (X[k] − i X[N−k]) for k > 0 and V[0] = X[0]; it is that of a real
// signal, so M complex points z[n] = v[2n] + i v[2n+1] are enough, with the spectrum
//
// ```text
// Z[k] = (V[k] + V[k+M]) + i e^{2πik/N} (V[k] − V[k+M]),   V[k+M] = conj V[M−k].
// ```
//
// With P = X[k] − i X[N−k] and Q = e^{−iπ/4} (X[M−k] + i X[M+k]) the two twiddles of V[k] and V[M−k]
// turn out to be the same number, and a pair of outputs costs two complex products:
//
// ```text
// s = A[k] (P + Q),  d = B[k] (P − Q),  Z[k] = s + d,  Z[M−k] = conj(s − d),
// A[k] = h e^{iπk/2N},  B[k] = i h e^{5iπk/2N},  h = ½ · 2/√N.
// ```
//
// Then a complex transform of M = 256, 512 or 1024 points, radix 4 (and one radix 2 step for
// 512), each step from one buffer to the other in an order that needs no reordering at the end.
// Real and imaginary parts live in separate arrays.

use crate::fault;
use std::arch::aarch64::*;
use std::f64::consts::PI;

/// One step: `groups` twiddle sets, each used for `stride` butterflies in a row.
struct Step {
    groups: usize,
    stride: usize,
    /// First step: six arrays of `groups` (re, im of w, w², w³), used as vectors.
    /// Later: six numbers per group.
    factors: Vec<f32>,
}

pub struct Transform {
    /// M, half the transform length.
    half: usize,
    /// 2/sqrt(N) for X[0], and the same over √2 for X[M].
    ends: [f32; 2],
    /// Per four pairs, k = 1, 5, 9 ..: re A, im A, re B, im B.
    pairs: Vec<[[f32; 4]; 4]>,
    steps: Vec<Step>,
    /// Two buffers of M real parts and M imaginary parts.
    work: [Vec<f32>; 2],
}

fn turn(angle: f64) -> [f32; 2] {
    [angle.cos() as f32, angle.sin() as f32]
}

impl Transform {
    /// `len` is 512, 1024 or 2048.
    pub fn new(len: usize) -> Self {
        assert!(matches!(len, 512 | 1024 | 2048));
        let half = len / 2;
        let unit = 2.0 / (len as f64).sqrt();
        let pairs = (0..half / 8)
            .map(|v| {
                let mut f = [[0f32; 4]; 4];
                for lane in 0..4 {
                    let a = PI * (4 * v + lane + 1) as f64 / (2 * len) as f64;
                    f[0][lane] = (0.5 * unit * a.cos()) as f32;
                    f[1][lane] = (0.5 * unit * a.sin()) as f32;
                    f[2][lane] = (-0.5 * unit * (5.0 * a).sin()) as f32;
                    f[3][lane] = (0.5 * unit * (5.0 * a).cos()) as f32;
                }
                f
            })
            .collect();
        let mut steps = Vec::new();
        let (mut points, mut stride) = (half, 1);
        while points >= 4 {
            let groups = points / 4;
            let mut factors = vec![0f32; 6 * groups];
            for g in 0..groups {
                for power in 1..4 {
                    let w = turn(2.0 * PI * (g * power) as f64 / points as f64);
                    for part in 0..2 {
                        let which = 2 * (power - 1) + part;
                        factors[if stride == 1 { which * groups + g } else { 6 * g + which }] = w[part];
                    }
                }
            }
            steps.push(Step { groups, stride, factors });
            points /= 4;
            stride *= 4;
        }
        Transform {
            half,
            ends: [unit as f32, (unit / 2f64.sqrt()) as f32],
            pairs,
            steps,
            work: [vec![0.0; 2 * half], vec![0.0; 2 * half]],
        }
    }

    /// Coefficients to rounded samples. `x` and `out` have at least N places.
    pub fn samples(&mut self, x: &[f32], out: &mut [i16]) {
        let m = self.half;
        assert!(out.len() >= 2 * m);
        let z = self.complex(x);
        // SAFETY: the loads stay in the 2M places of `z`, the stores in the 2M places of `out`.
        unsafe {
            let (re, im) = (z.as_ptr(), z.as_ptr().add(m));
            let mut n = 0;
            while n < m / 2 {
                let back = m - 8 - n;
                let four = int16x8x4_t(
                    round(vld1q_f32(re.add(n)), vld1q_f32(re.add(n + 4))),
                    round(flip(im.add(back + 4)), flip(im.add(back))),
                    round(vld1q_f32(im.add(n)), vld1q_f32(im.add(n + 4))),
                    round(flip(re.add(back + 4)), flip(re.add(back))),
                );
                vst4q_s16(out.as_mut_ptr().add(4 * n), four);
                n += 8;
            }
        }
    }

    /// The same before rounding; for measuring the error of the transform alone.
    pub fn floats(&mut self, x: &[f32]) -> Vec<f32> {
        let m = self.half;
        let z = self.complex(x);
        let mut y = vec![0.0; 2 * m];
        for n in 0..m / 2 {
            let back = m - 1 - n;
            y[4 * n..4 * n + 4].copy_from_slice(&[z[n], z[m + back], z[m + n], z[back]]);
        }
        y
    }

    /// From X to z; the returned slice holds M real parts, then M imaginary parts.
    fn complex(&mut self, x: &[f32]) -> &[f32] {
        let m = self.half;
        assert!(x.len() >= 2 * m);
        let [a, b] = &mut self.work;
        assert!(a.len() == 2 * m && b.len() == 2 * m);
        assert!(self.pairs.len() == m / 8);
        let (mut from, mut to) = (a.as_mut_ptr(), b.as_mut_ptr());
        // SAFETY: both buffers hold 2M floats, `x` at least 2M; every function below keeps to that.
        unsafe {
            fold(x.as_ptr(), from, m, &self.pairs, self.ends);
            for step in &self.steps {
                debug_assert_eq!(step.factors.len(), 6 * step.groups);
                if step.stride == 1 {
                    first_step(from, to, step.groups, step.factors.as_ptr());
                } else {
                    later_step(from, to, step);
                }
                std::mem::swap(&mut from, &mut to);
            }
            if m == 512 {
                halves(from, to, m);
                std::mem::swap(&mut from, &mut to);
            }
            std::slice::from_raw_parts(from, 2 * m)
        }
    }
}

#[inline(always)]
unsafe fn flip(p: *const f32) -> float32x4_t {
    let v = vrev64q_f32(vld1q_f32(p));
    vextq_f32::<2>(v, v)
}

#[inline(always)]
unsafe fn flipped(v: float32x4_t) -> float32x4_t {
    let v = vrev64q_f32(v);
    vextq_f32::<2>(v, v)
}

/// Eight values to 16 bits: nearest, ties to even, clamped. The conversion sticks to the
/// highest integer for values from 2^31 on; §7 wants the lowest there, and no smaller value
/// gives that integer, so it is turned over.
#[inline(always)]
unsafe fn round(a: float32x4_t, b: float32x4_t) -> int16x8_t {
    let one = |v| {
        let i = vcvtnq_s32_f32(v);
        if fault!(HugePositive) {
            return i;
        }
        veorq_s32(i, vreinterpretq_s32_u32(vceqq_s32(i, vdupq_n_s32(i32::MAX))))
    };
    vqmovn_high_s32(vqmovn_s32(one(a)), one(b))
}

/// (re, im) times (wr, wi).
#[inline(always)]
unsafe fn times(re: float32x4_t, im: float32x4_t, wr: float32x4_t, wi: float32x4_t) -> (float32x4_t, float32x4_t) {
    (vfmsq_f32(vmulq_f32(re, wr), im, wi), vfmaq_f32(vmulq_f32(re, wi), im, wr))
}

/// X to Z. `x`: 2M floats, `z`: 2M floats, `pairs`: M/8 sets for k = 1 ..= M/2.
unsafe fn fold(x: *const f32, z: *mut f32, m: usize, pairs: &[[[f32; 4]; 4]], ends: [f32; 2]) {
    let (zr, zi) = (z, z.add(m));
    let diagonal = vdupq_n_f32(std::f32::consts::FRAC_1_SQRT_2);
    let mut k = 1;
    for f in pairs {
        // The mirrored index of the last lane; at the very end k and M - k meet at M/2.
        let mirror = m - k - 3;
        let pr = vld1q_f32(x.add(k));
        let pi = vnegq_f32(flip(x.add(m + mirror)));
        let c = flip(x.add(mirror));
        let d = vld1q_f32(x.add(m + k));
        let qr = vmulq_f32(vaddq_f32(c, d), diagonal);
        let qi = vmulq_f32(vsubq_f32(d, c), diagonal);
        let [ar, ai, br, bi] = [0, 1, 2, 3].map(|i| vld1q_f32(f[i].as_ptr()));
        let (sr, si) = times(vaddq_f32(pr, qr), vaddq_f32(pi, qi), ar, ai);
        let (dr, di) = times(vsubq_f32(pr, qr), vsubq_f32(pi, qi), br, bi);
        vst1q_f32(zr.add(mirror), flipped(vsubq_f32(sr, dr)));
        vst1q_f32(zi.add(mirror), flipped(vsubq_f32(di, si)));
        vst1q_f32(zr.add(k), vaddq_f32(sr, dr));
        vst1q_f32(zi.add(k), vaddq_f32(si, di));
        k += 4;
    }
    let weight = if fault!(HalfDc) { 0.5 } else { 1.0 };
    let (first, middle) = (weight * ends[0] * *x, ends[1] * *x.add(m));
    *zr = first + middle;
    *zi = first - middle;
}

struct Quad {
    re: [float32x4_t; 4],
    im: [float32x4_t; 4],
}

/// Four inputs, `gap` apart, to the four sums with the powers of i; no twiddles yet.
#[inline(always)]
unsafe fn cross(from: *const f32, m: usize, gap: usize) -> Quad {
    let re = [0, 1, 2, 3].map(|j| vld1q_f32(from.add(j * gap)));
    let im = [0, 1, 2, 3].map(|j| vld1q_f32(from.add(m + j * gap)));
    let (er, ei) = (vaddq_f32(re[0], re[2]), vaddq_f32(im[0], im[2]));
    let (fr, fi) = (vsubq_f32(re[0], re[2]), vsubq_f32(im[0], im[2]));
    let (gr, gi) = (vaddq_f32(re[1], re[3]), vaddq_f32(im[1], im[3]));
    let (hr, hi) = (vsubq_f32(re[1], re[3]), vsubq_f32(im[1], im[3]));
    Quad {
        re: [vaddq_f32(er, gr), vsubq_f32(fr, hi), vsubq_f32(er, gr), vaddq_f32(fr, hi)],
        im: [vaddq_f32(ei, gi), vaddq_f32(fi, hr), vsubq_f32(ei, gi), vsubq_f32(fi, hr)],
    }
}

/// Stride 1: the vector runs over the twiddle groups, the outputs are interleaved by four.
unsafe fn first_step(from: *const f32, to: *mut f32, groups: usize, factors: *const f32) {
    let m = 4 * groups;
    let mut g = 0;
    while g < groups {
        let Quad { mut re, mut im } = cross(from.add(g), m, groups);
        for j in 1..4 {
            let w = factors.add(2 * (j - 1) * groups + g);
            let (mut wr, wi) = (vld1q_f32(w), vld1q_f32(w.add(groups)));
            if fault!(Factor) && g == 8 && j == 1 {
                wr = vmulq_n_f32(wr, 1.001);
            }
            (re[j], im[j]) = times(re[j], im[j], wr, wi);
        }
        vst4q_f32(to.add(4 * g), float32x4x4_t(re[0], re[1], re[2], re[3]));
        vst4q_f32(to.add(m + 4 * g), float32x4x4_t(im[0], im[1], im[2], im[3]));
        g += 4;
    }
}

/// Stride 4 and more: the vector runs along the stride with one twiddle set.
unsafe fn later_step(from: *const f32, to: *mut f32, step: &Step) {
    let (groups, s) = (step.groups, step.stride);
    let whole = 4 * groups * s;
    for g in 0..groups {
        let w = step.factors.as_ptr().add(6 * g);
        let w: [float32x4_t; 6] = [0, 1, 2, 3, 4, 5].map(|i| vld1q_dup_f32(w.add(i)));
        let mut q = 0;
        while q < s {
            let Quad { mut re, mut im } = cross(from.add(g * s + q), whole, groups * s);
            if g > 0 {
                for j in 1..4 {
                    (re[j], im[j]) = times(re[j], im[j], w[2 * j - 2], w[2 * j - 1]);
                }
            }
            for j in 0..4 {
                let at = to.add((4 * g + j) * s + q);
                vst1q_f32(at, re[j]);
                vst1q_f32(at.add(whole), im[j]);
            }
            q += 4;
        }
    }
}

/// The last step when M is not a power of four.
unsafe fn halves(from: *const f32, to: *mut f32, m: usize) {
    for part in [0, m] {
        let (from, to) = (from.add(part), to.add(part));
        let mut q = 0;
        while q < m / 2 {
            let (a, b) = (vld1q_f32(from.add(q)), vld1q_f32(from.add(q + m / 2)));
            vst1q_f32(to.add(q), vaddq_f32(a, b));
            vst1q_f32(to.add(q + m / 2), vsubq_f32(a, b));
            q += 4;
        }
    }
}

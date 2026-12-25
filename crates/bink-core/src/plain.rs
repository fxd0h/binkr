// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The format as the contract tells it, one step after another over the whole picture, without any speed: the reference of the tests.
//! It shares the constants, the frame flags and the layout with the fast walk, nothing else.
use crate::tables::*;
use crate::{Error, Layout, Picture, Setup, chroma, syntax};

struct Reader<'a>(&'a [u8], usize);
impl Reader<'_> {
    fn bits(&mut self, n: u32) -> Result<u32, Error> {
        let mut v = 0;
        for i in 0..n {
            let byte = self.0.get(self.1 / 8).ok_or(Error::PastEnd)?;
            v |= u32::from(byte >> (self.1 % 8) & 1) << i;
            self.1 += 1;
        }
        Ok(v)
    }
    fn bit(&mut self) -> Result<bool, Error> {
        Ok(self.bits(1)? == 1)
    }
    /// Ones before the first zero; the bit after them is used up too.
    fn ones(&mut self) -> Result<u32, Error> {
        let mut n = 0;
        while n < 11 && self.bit()? {
            n += 1;
        }
        if n == 11 {
            self.bit()?;
        }
        Ok(n)
    }
    fn symbol(&mut self, code: impl Iterator<Item = (u32, u32)> + Clone) -> Result<usize, Error> {
        let (mut v, mut n) = (0, 0);
        loop {
            v |= self.bits(1)? << n;
            n += 1;
            if let Some(i) = code.clone().position(|c| c == (v, n)) {
                return Ok(i);
            }
        }
    }
}

type Pair = (i32, i32);
fn median(a: i32, b: i32, c: i32) -> i32 {
    let mut v = [a, b, c];
    v.sort();
    v[1]
}

/// What stays of a macroblock.
#[derive(Clone, Default)]
struct Mb {
    intra: bool,
    skip: bool,
    v: [Pair; 4],
    q: [i32; 2],
}
/// A plane of the frame: blocks by column and row, also undrawn ones.
struct Plane {
    n: usize,
    cols: usize,
    dc: Vec<i32>,
    levels: Vec<usize>,
    /// Samples before part 06, undrawn rows included.
    raw: Vec<i32>,
}

/// Bits used by each slice come back, for the tests of the stream writer.
pub fn decode(setup: &Setup, packet: &[u8], key: bool, from: &Picture) -> Result<(Picture, Vec<usize>), Error> {
    let l = Layout::new(setup)?;
    let (f, strings) = syntax::head(&l, packet)?;
    let exists = [true, true, true, setup.alpha && f.constant_alpha().is_none(), setup.hdr];
    let (w, h) = (l.mb_cols, l.mb_rows);
    let mut mbs = vec![Mb::default(); w * h];
    let mut planes: Vec<Plane> = (0..5)
        .map(|p| {
            let n = 4 >> chroma(p);
            let k = if exists[p] { n * n * w * h } else { 0 };
            Plane { n, cols: n * w, dc: vec![0; k], levels: vec![0; k], raw: vec![0; 64 * k] }
        })
        .collect();
    let mut marks = [vec![false; 4 * h], vec![false; 4 * w]];
    let mut used = vec![];
    for (k, &(first, rows)) in l.slices.iter().enumerate() {
        let mut b = Reader(strings[k], 0);
        if k == 0 && f.edge_lists() {
            if f.horizontal_edges() {
                edge_list(&mut b, &mut marks[0][1..l.drawn_height / 8])?;
            }
            if f.vertical_edges() {
                edge_list(&mut b, &mut marks[1][1..l.drawn_width / 8])?;
            }
        }
        for r in first..first + rows {
            let mut list = [0, 1, 2, 3];
            let mut seen = [[(0u32, 0u32); 5]; 2];
            for m in 0..w {
                macroblock(&l, &f, key, from, &mut b, &mut mbs, &mut planes, (r, m, first), &mut list, &mut seen, exists)?;
            }
        }
        used.push(b.1);
    }
    let mut out = Picture::new(&l, setup);
    for p in 0..5 {
        if exists[p] {
            smooth(&l, &f, &mbs, &mut planes[p], p, &marks);
            for y in 0..l.drawn_height >> chroma(p) {
                for x in 0..l.columns(p) {
                    out.planes[p][y * out.pitch[p] + x] = planes[p].raw[y * l.columns(p) + x] as u8;
                }
            }
        } else if p == 3 && setup.alpha {
            let v = f.constant_alpha().unwrap();
            let pitch = out.pitch[3];
            (0..l.drawn_height).for_each(|y| out.planes[3][y * pitch..][..l.drawn_width].fill(v));
        }
    }
    Ok((out, used))
}

fn edge_list(b: &mut Reader, out: &mut [bool]) -> Result<(), Error> {
    if !b.bit()? {
        for o in out.iter_mut() {
            *o = b.bit()?;
        }
        return Ok(());
    }
    let mut made = vec![];
    let (mut turn, mut last) = (false, false);
    while made.len() < out.len() {
        let rest = out.len() - made.len();
        let r = b.bit()?;
        let v = if turn { !last } else { b.bit()? };
        last = v;
        if !r {
            made.push(v);
            for _ in 0..4.min(rest - 1) {
                made.push(b.bit()?);
            }
            turn = false;
        } else {
            let k = match rest {
                0..4 => 2,
                4..16 => 4,
                _ => 5,
            };
            let base = rest.min(k + if turn { 1 } else { 2 });
            made.extend(vec![v; base]);
            turn = true;
            if rest > base {
                let e = b.bits(k as u32)? as usize;
                made.extend(vec![v; e.min(rest - base)]);
                turn = e != (1 << k) - 1;
            }
        }
    }
    out.copy_from_slice(&made);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn macroblock(l: &Layout, f: &syntax::FrameFlags, key: bool, from: &Picture, b: &mut Reader, mbs: &mut [Mb], planes: &mut [Plane], (r, m, first): (usize, usize, usize), list: &mut [u8; 4], seen: &mut [[(u32, u32); 5]; 2], exists: [bool; 5]) -> Result<(), Error> {
    let w = l.mb_cols;
    let here = r * w + m;
    let kind = if key {
        3
    } else {
        let place = b.symbol([(1, 1), (2, 2), (0, 3), (4, 3)].into_iter())?;
        let k = list[place];
        if place > 0 {
            list.swap(place, place - 1);
        }
        k
    };
    let above = (r > first).then(|| mbs[here - w].clone());
    let left = (m > 0).then(|| mbs[here - 1].clone());
    let corner = (r > first && m > 0).then(|| mbs[here - w - 1].clone());
    let mut mb = Mb { intra: kind == 3, skip: kind == 2, ..Mb::default() };
    for i in 0..2 {
        mb.q[i] = match (&above, &left, &corner) {
            (Some(a), Some(l), Some(c)) => median(a.q[i], l.q[i], c.q[i]),
            (Some(a), ..) => a.q[i],
            (_, Some(l), _) => l.q[i],
            _ => 16,
        };
    }
    if kind != 2 {
        // Differences: all horizontal ones, then all vertical ones.
        let (mut one, mut d) = (false, [(0, 0); 4]);
        if kind != 3 {
            one = b.bit()?;
            let n = if one { 1 } else { 4 };
            for c in 0..2 {
                for v in &mut d[..n] {
                    let e = vector_difference(b)?;
                    if c == 0 { v.0 = e } else { v.1 = e }
                }
            }
        }
        mb.v = {
            let part = |c: fn(&Pair) -> i32| {
                let get = |mb: &Option<Mb>, i: usize| c(&mb.as_ref().unwrap().v[i]);
                let d = |i: usize| c(&d[i]);
                let (av, lf) = (above.is_some(), left.is_some());
                let v0 = d(0) + match (av, lf) {
                    (true, true) => median(get(&above, 2), get(&left, 1), get(&corner, 3)),
                    (true, false) => median(get(&above, 0), get(&above, 2), get(&above, 3)),
                    (false, true) => median(get(&left, 0), get(&left, 1), get(&left, 3)),
                    _ => 0,
                };
                if one {
                    return [v0; 4];
                }
                let (v1, v2);
                if av {
                    v1 = d(1) + median(get(&above, 2), get(&above, 3), v0);
                    v2 = d(2) + if lf { median(get(&left, 1), get(&left, 3), v0) } else { median(get(&above, 2), v0, v1) };
                } else if lf {
                    v2 = d(2) + median(get(&left, 1), get(&left, 3), v0);
                    v1 = d(1) + median(get(&left, 1), v0, v2);
                } else {
                    (v1, v2) = (d(1) + v0, d(2) + v0);
                }
                [v0, v1, v2, d(3) + median(v0, v1, v2)]
            };
            let (x, y) = (part(|p| p.0), part(|p| p.1));
            std::array::from_fn(|i| (x[i], y[i]))
        };
    }
    if kind != 3 {
        for p in (0..5).filter(|&p| exists[p]) {
            predict(l, f, from, &mut planes[p], p, (r, m), &mb.v, mb.skip);
        }
    }
    if kind == 1 || kind == 3 {
        let i = usize::from(kind == 1);
        let mut n = 0;
        while n < 4 && !b.bit()? {
            n += 1;
        }
        let size = match n {
            3 => 3 + b.bits(1)?,
            4 => 5 + b.bits(5)?,
            _ => n,
        } as i32;
        mb.q[i] += if size != 0 && b.bit()? { -size } else { size };
        if !(0..=36).contains(&mb.q[i]) {
            return Err(Error::Quantiser);
        }
    }
    mbs[here] = mb;
    if kind == 1 || kind == 3 {
        let mut chroma_sent = kind == 3;
        for p in 0..5 {
            if p == 1 && kind == 1 {
                chroma_sent = b.bit()?;
                if !chroma_sent {
                    (seen[1][1], seen[1][2]) = ((0, 0), (0, 0));
                }
            }
            if exists[p] && (chroma(p) == 0 || chroma_sent) {
                plane(l, f, b, mbs, &mut planes[p], (r, m, first), &mut seen[usize::from(kind == 1)][p])?;
            }
        }
    }
    Ok(())
}

fn vector_difference(b: &mut Reader) -> Result<i32, Error> {
    let codes = VECTOR_CODES.iter().map(|c| (c.0, c.1)).chain([(0, 4)]);
    let s = b.symbol(codes)?;
    if s < 15 {
        return Ok(VECTOR_CODES[s].2);
    }
    let mut z = 0;
    while !b.bit()? {
        z += 1;
        if z > 11 {
            return Err(Error::Vector);
        }
    }
    let e = b.bits(z + 4)? as i32 + (1 << (z + 4)) - 1;
    Ok(if e % 2 == 0 { e / 2 } else { -(e + 1) / 2 })
}

/// (04, 4.3 to 4.5, and 03, 3.5 for the undrawn half)
#[allow(clippy::too_many_arguments)]
fn predict(l: &Layout, f: &syntax::FrameFlags, from: &Picture, p: &mut Plane, index: usize, (r, m): (usize, usize), v: &[Pair; 4], skip: bool) {
    let c = chroma(index);
    let limit = |pos: i32, size: usize| {
        let lim = 2 * size as i64;
        let pos = i64::from(pos);
        if f.signed_limits() {
            if pos % 2 == 0 { pos.max(0).min(lim - 32) } else { pos.max(5).min(5 + lim - 42) }
        } else {
            let (small, room) = if pos % 2 == 0 { (0, lim - 32) } else { (4, lim - 42) };
            let unsigned = |v: i64| v.rem_euclid(1 << 32);
            if unsigned(pos - small) <= room {
                pos
            } else if unsigned(pos) < small {
                small
            } else {
                room
            }
        }
    };
    let side = 16 >> c;
    let width = l.columns(index);
    for i in 0..4 {
        let (qx, qy) = (2 * m + i % 2, 2 * r + i / 2);
        let (x, y) = (limit(v[i].0 + 32 * qx as i32, l.drawn_width), limit(v[i].1 + 32 * qy as i32, l.drawn_height));
        let s = |x: i64, y: i64| i32::from(from.planes[index][y as usize * from.pitch[index] + x as usize]);
        for dy in 0..side as i64 {
            for dx in 0..side as i64 {
                let value = if c == 1 {
                    let (x0, y0, fx, fy) = ((x >> 2) + dx, (y >> 2) + dy, (x & 3) as i32, (y & 3) as i32);
                    let t = |x: i64, y: i64, w: i32| if w == 0 { 0 } else { w * s(x, y) };
                    (t(x0, y0, (4 - fx) * (4 - fy)) + t(x0 + 1, y0, fx * (4 - fy)) + t(x0, y0 + 1, (4 - fx) * fy) + t(x0 + 1, y0 + 1, fx * fy) + 8) >> 4
                } else {
                    let (x0, y0) = ((x >> 1) + dx, (y >> 1) + dy);
                    let six = |g: &dyn Fn(i64) -> i32| (((19 * (g(0) + g(1))) >> 1) + ((g(-2) + g(3)) >> 1) - 2 * (g(-1) + g(2)) + 8) >> 4;
                    let across = |y: i64| if x & 1 == 1 { six(&|i| s(x0 + i, y)) } else { s(x0, y) };
                    let v = if y & 1 == 1 { six(&|i| across(y0 + i)) } else { across(y0) };
                    v.clamp(0, 255)
                };
                p.raw[(side * qy + dy as usize) * width + side * qx + dx as usize] = value;
            }
        }
    }
    if skip && 32 * r + 16 >= l.drawn_height {
        // The averages of the undrawn half are those of the upper half.
        for y in 0..side {
            let at = (2 * side * r + y) * width + 2 * side * m;
            p.raw.copy_within(at..at + 2 * side, at + side * width);
        }
    }
}

fn average(p: &Plane, x: usize, y: usize) -> i32 {
    let avg = |a: [i32; 8], b: [i32; 8]| std::array::from_fn(|i| (a[i] + b[i] + 1) >> 1);
    let row = |k: usize| std::array::from_fn(|i| p.raw[(8 * y + k) * 8 * p.cols + 8 * x + i]);
    let four = |k: usize| avg(avg(row(k), row(k + 1)), avg(row(k + 2), row(k + 3)));
    avg(four(0), four(4)).iter().sum()
}

#[allow(clippy::too_many_arguments)]
fn plane(l: &Layout, f: &syntax::FrameFlags, b: &mut Reader, mbs: &[Mb], p: &mut Plane, (r, m, first): (usize, usize, usize), seen: &mut (u32, u32)) -> Result<(), Error> {
    let mb = &mbs[r * l.mb_cols + m];
    let n = p.n;
    // Pattern (02, 2.2).
    if n == 4 {
        let mut ones = seen.0.count_ones();
        let invert = ones >= 8;
        if invert {
            ones = 16 - ones;
        }
        let mut coded = 0;
        if !b.bit()? {
            if ones > 3 {
                coded = b.bits(16)?;
            } else {
                for g in 0..4 {
                    if !b.bit()? {
                        coded |= b.bits(4)? << (4 * g);
                    }
                }
            }
        }
        if invert {
            coded = !coded & 0xffff;
        }
        let copy = !(f.wide_dc() && coded == 0) && b.bit()?;
        *seen = (coded, if copy { coded } else { 0 });
    } else if b.bit()? {
        seen.0 = if seen.0.count_ones() >= 2 { 15 } else { 0 };
    } else {
        let coded = b.bits(4)?;
        *seen = (coded, if b.bit()? { coded } else { 0 });
    }
    // DC values (03).
    let q = mb.q[usize::from(!mb.intra)];
    let sent = b.bit()?;
    let place = |i: usize| (n * m + i / 4 % 2 * 2 + i % 2, n * r + i / 8 * 2 + i / 2 % 2);
    let mut d = [0; 16];
    for d in d.iter_mut().take(if sent { n * n } else { 0 }) {
        let ones = b.ones()?;
        let size = if ones <= 3 { ones } else { b.bits(ones - 3)? + (1 << (ones - 3)) + 2 };
        if size > 0 {
            let v = ((i64::from(size) * i64::from(DC_SCALE[q.max(8) as usize]) + 512) >> 10) as i32;
            *d = if b.bit()? { -v } else { v };
        }
    }
    for (i, d) in d.iter().enumerate().take(n * n) {
        let (x, y) = place(i);
        let value = |x: usize, y: usize| {
            let of = &mbs[y / n * l.mb_cols + x / n];
            if of.intra || !mb.intra { p.dc[y * p.cols + x] } else { average(p, x, y) }
        };
        let (up, side) = if mb.intra { (y > n * first, x > 0) } else { (y > n * r, x > n * m) };
        let limited = |v: i32, by: &[i32]| v.max(*by.iter().min().unwrap()).min(*by.iter().max().unwrap());
        let guess = if up && side {
            let (a, l, c) = (value(x, y - 1), value(x - 1, y), value(x - 1, y - 1));
            limited(a + l - c, &[a, l, c])
        } else if up {
            let (a, b) = (value(x, y - 1), value(x + 1, y - 1));
            limited(2 * a - b, &[a, b])
        } else if side && x % 2 == 0 {
            let (a, b) = (value(x - 1, y), value(x - 1, y + 1));
            limited(2 * a - b, &[a, b])
        } else if side {
            value(x - 1, y)
        } else if mb.intra {
            1024
        } else {
            0
        };
        let range = if mb.intra { (0, 2047) } else if f.wide_dc() { (-2047, 2047) } else { (-1023, 1023) };
        p.dc[y * p.cols + x] = (guess + d).clamp(range.0, range.1);
    }
    // Coefficients (02, 2.4) and transform (05).
    let side = 8 * n;
    let mut square = vec![0i32; side * side];
    let set = if mb.intra { usize::from(n == 2) } else { 2 };
    for i in 0..n * n {
        let (x, y) = place(i);
        let at = y * p.cols + x;
        let mut c = [0i16; 64];
        c[0] = (8 * p.dc[at] + 32) as i16;
        p.levels[at] = if seen.0 >> i & 1 == 1 { levels(b, usize::from(seen.1 == 0), &WEIGHTS[set][q as usize & 3], q as u32 >> 2, &mut c)? } else { 0 };
        let by_vertical = [0, 1, 2, 3, 4, 5, 6, 7].map(|v| line(std::array::from_fn(|h| c[8 * h + v])));
        for col in 0..8 {
            let done = line(std::array::from_fn(|v| by_vertical[v][col]));
            for (row, v) in done.iter().enumerate() {
                square[(8 * (y - n * r) + row) * side + 8 * (x - n * m) + col] = i32::from(v >> 6);
            }
        }
    }
    let class = |x: usize, y: usize| class(p.levels[(n * r + y) * p.cols + n * m + x]);
    if !mb.intra && !f.wide_dc() {
        // (06, 6.4)
        let filter = |square: &mut [i32], at: usize, step: usize, a: (usize, usize), z: (usize, usize)| {
            let (ca, cz) = (class(a.0, a.1), class(z.0, z.1));
            let dc = |b: (usize, usize)| p.dc[(n * r + b.1) * p.cols + n * m + b.0] & 0xfff;
            if (ca, cz) == (0, 0) || ((ca, cz) == (3, 3) && (dc(a) - dc(z)).abs() <= 32) {
                return;
            }
            let v = edge(std::array::from_fn(|i| square[at + i * step - 2 * step]), ca, cz);
            (0..4).for_each(|i| square[at + i * step - 2 * step] = i32::from(v[i] as i16));
        };
        if f.vertical_edges() {
            for y in 0..side {
                for x in 1..n {
                    filter(&mut square, y * side + 8 * x, 1, (x - 1, y / 8), (x, y / 8));
                }
            }
        }
        if f.horizontal_edges() {
            for y in 1..n {
                for x in 0..side {
                    filter(&mut square, 8 * y * side + x, side, (x / 8, y - 1), (x / 8, y));
                }
            }
        }
    }
    for y in 0..side {
        for x in 0..side {
            let s = &mut p.raw[(side * r + y) * 8 * p.cols + side * m + x];
            *s = (if mb.intra { 0 } else { *s } + square[y * side + x]).clamp(0, 255);
        }
    }
    Ok(())
}

fn levels(b: &mut Reader, code: usize, weights: &[u16; 64], shift: u32, c: &mut [i16; 64]) -> Result<usize, Error> {
    let (mut n, mut free, mut count) = (1, 0, 0);
    while n < 64 {
        if free > 0 {
            free -= 1;
        } else {
            match b.symbol(RUN_CODES[code].into_iter())? {
                RUN_END => break,
                RUN_SEVEN => free = 6,
                RUN_ESCAPE => n += b.bits(6)? as usize,
                zeros => n += zeros,
            }
        }
        if n > 63 {
            break;
        }
        let ones = b.ones()?;
        let size = if ones <= 2 { ones + 1 } else { b.bits(ones - 2)? + (1 << (ones - 2)) + 2 } as i64;
        let place = usize::from(SCAN[n]);
        let level = size * if b.bit()? { -1 } else { 1 };
        c[place] = (((level * i64::from(weights[place])) << shift).wrapping_add(64) as i32 >> 7) as i16;
        count += 1;
        n += 1;
    }
    Ok(count)
}

/// (05, 5.2)
fn line(s: [i16; 8]) -> [i16; 8] {
    use std::num::Wrapping as W;
    let s = s.map(W);
    let sh = |v: W<i16>, n: u32| W(v.0 >> n);
    let a = |v| v + sh(v, 2);
    let c = |v| v - sh(v, 2) - sh(v, 4);
    let d = |v| v + sh(v, 2) - sh(v, 4);
    let e = [
        s[0] + s[4] + a(s[2]) + sh(s[6], 1),
        s[0] - s[4] + sh(s[2], 1) - a(s[6]),
        s[0] - s[4] - sh(s[2], 1) + a(s[6]),
        s[0] + s[4] - a(s[2]) - sh(s[6], 1),
    ];
    let (m, j, n, r) = (s[1] + s[3] + s[5], s[1] - s[3] - s[5], s[3] - s[5] + s[7], s[3] - s[5] - s[7]);
    let o = [d(m) + sh(n, 2), j + c(r), c(j) - r, sh(m, 2) - d(n)];
    std::array::from_fn(|k| if k < 4 { e[k] + o[k] } else { e[7 - k] - o[7 - k] }.0)
}

fn class(levels: usize) -> usize {
    match levels {
        0 => 3,
        1..4 => 2,
        4..8 => 1,
        _ => 0,
    }
}
/// (06, 6.6), not limited.
fn edge(v: [i32; 4], p: usize, q: usize) -> [i32; 4] {
    let d = v[2] - v[1];
    let on = |b: bool, by: i32| if b { by } else { 0 };
    [v[0] + on(p >= 2, (d + 4) >> 3), v[1] + on(p >= 1, (d + 2) >> 2), v[2] - on(q >= 1, (d + 2) >> 2), v[3] - on(q >= 2, (d + 4) >> 3)]
}

/// (06, 6.3 and 6.5) over the whole plane.
fn smooth(l: &Layout, f: &syntax::FrameFlags, mbs: &[Mb], p: &mut Plane, index: usize, marks: &[Vec<bool>; 2]) {
    let Plane { n, cols, dc: dcs, levels, raw } = p;
    let (n, cols, all_rows) = (*n, *cols, *n * l.mb_rows);
    let rows = l.drawn_height >> (3 + chroma(index));
    let width = 8 * cols;
    let mb = |x: usize, y: usize| &mbs[y / n * l.mb_cols + x / n];
    let class_at = |x: usize, y: usize| if mb(x, y).intra { class(levels[y * cols + x]) } else { 0 };
    let flat = |x: usize, y: usize| class_at(x, y) == 3;
    let dc = |x: usize, y: usize| dcs[y * cols + x];
    let limit = f.slope_limit() as i32;
    let step = |a: i32, m: i32, z: i32| -> [i32; 8] {
        let (a, z) = (a - m, z - m);
        let mul = |v: i32, f: i32| (v * f) >> 16;
        let half = |a: i32, z: i32| [mul(a, 26624), mul(a, 18432) + (z >> 7), mul(a, 12288) + (z >> 5), mul(a, 7168) + (z >> 4)];
        let (s, e) = (half(a, z), half(z, a));
        std::array::from_fn(|i| m + if i < 4 { s[i] } else { e[7 - i] })
    };
    for y in 0..rows {
        for x in (0..cols).filter(|&x| flat(x, y)) {
            let c = dc(x, y);
            let counts = |dx: i32, dy: i32| {
                let (x, y) = (x as i32 + dx, y as i32 + dy);
                if x < 0 || y < 0 || x >= cols as i32 || y >= all_rows as i32 || !flat(x as usize, y as usize) {
                    return None;
                }
                Some(dc(x as usize, y as usize)).filter(|v| (v - c).abs() < limit)
            };
            let side = |dx, dy| counts(dx, dy).unwrap_or(c);
            let (left, right) = (side(-1, 0), side(1, 0));
            let across = |dy: i32, mid: i32| step(counts(-1, dy).unwrap_or(left), mid, counts(1, dy).unwrap_or(right)).map(|v| v + 4);
            let (top, own, low) = (across(-1, side(0, -1)), step(left, c, right).map(|v| v + 4), across(1, side(0, 1)));
            for i in 0..8 {
                for (k, v) in step(top[i], own[i], low[i]).into_iter().enumerate() {
                    raw[(8 * y + k) * width + 8 * x + i] = (v >> 3).clamp(0, 255);
                }
            }
        }
    }
    if index > 2 {
        return; // Alpha and HDR have no edge filter (06, 6.5).
    }
    let quarter = n / 2;
    let vector = |x: usize, y: usize| mb(x, y).v[y / quarter % 2 * 2 + x / quarter % 2];
    // The classes for the filter on the edge between two blocks, or none.
    let between = |a: (usize, usize), z: (usize, usize), at: usize| {
        if mb(a.0, a.1).intra || mb(z.0, z.1).intra {
            let c = (class_at(a.0, a.1), class_at(z.0, z.1));
            return Some(c).filter(|&c| c != (0, 0) && c != (3, 3));
        }
        let (u, v) = (vector(a.0, a.1), vector(z.0, z.1));
        (at.is_multiple_of(quarter) && ((u.0 - v.0).abs() > 1 || (u.1 - v.1).abs() > 1)).then_some((3, 3))
    };
    let mut run = |at: usize, step: usize, c: (usize, usize)| {
        let v = edge(std::array::from_fn(|i| raw[at + i * step - 2 * step]), c.0, c.1);
        (0..4).for_each(|i| raw[at + i * step - 2 * step] = v[i].clamp(0, 255));
    };
    if f.vertical_edges() {
        for y in 0..rows {
            for x in (1..cols).filter(|&x| !marks[1][x << chroma(index)]) {
                if let Some(c) = between((x - 1, y), (x, y), x) {
                    (0..8).for_each(|k| run((8 * y + k) * width + 8 * x, 1, c));
                }
            }
        }
    }
    if f.horizontal_edges() {
        for y in (1..rows).filter(|&y| !marks[0][y << chroma(index)]) {
            for x in 0..cols {
                if let Some(c) = between((x, y - 1), (x, y), y) {
                    (0..8).for_each(|k| run(8 * y * width + 8 * x + k, width, c));
                }
            }
        }
    }
}

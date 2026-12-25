// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Writes random valid packets, so that the decoder can be tested and timed without any video file. It is no encoder: what the bits show is
//! noise, but every form of every code turns up, and the mix can look like a still, a pan or a key frame.
use crate::tables::*;
use crate::{Layout, Setup};

/// A counter whose bits are mixed (splitmix64).
pub struct Random(pub u64);
impl Random {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let v = (self.0 ^ self.0 >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let v = (v ^ v >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        v ^ v >> 31
    }
    pub fn below(&mut self, n: u32) -> u32 {
        ((self.next() >> 32) * u64::from(n) >> 32) as u32
    }
    /// True n times in a thousand.
    pub fn often(&mut self, n: u32) -> bool {
        self.below(1000) < n
    }
    fn sign(&mut self, v: i32) -> i32 {
        if self.below(2) == 0 { v } else { -v }
    }
}

/// What the packets look like. Chances are in thousandths.
#[derive(Clone, Copy, Debug)]
pub struct Mix {
    /// Weights of motion, motion + residual, skip, intra.
    pub kinds: [u32; 4],
    /// The next macroblock has the same type.
    pub same_kind: u32,
    /// A block has coefficients.
    pub coded: u32,
    /// Chance of one more level in a block.
    pub more: u32,
    pub largest_level: u32,
    /// DC differences are sent, and their largest size.
    pub dc: u32,
    pub largest_dc: u32,
    pub chroma: u32,
    /// A vector difference is not 0, and the largest size of one.
    pub turn: u32,
    pub largest_turn: u32,
    pub quantisers: (i32, i32),
    /// Frame flags; bit 13 is added.
    pub flags: u32,
}
impl Mix {
    /// Everything can happen.
    pub fn wild(r: &mut Random) -> Mix {
        let low = r.below(30) as i32;
        let pick = |r: &mut Random, v: &[u32]| v[r.below(v.len() as u32) as usize];
        let mut flags = pick(r, &[0, 1, 4, 16, 60, 255]);
        for (bit, chance) in [(14, 100), (15, 100), (16, 300), (17, 500), (18, 200), (19, 150)] {
            flags |= u32::from(r.often(chance)) << bit;
        }
        Mix {
            kinds: [r.below(100) + 1, r.below(200) + 1, r.below(200) + 1, pick(r, &[0, 5, 100])],
            same_kind: pick(r, &[0, 300, 800]),
            coded: pick(r, &[50, 300, 700, 1000]),
            more: pick(r, &[300, 700, 900, 990]),
            largest_level: pick(r, &[1, 3, 20, 1025]),
            dc: pick(r, &[100, 800, 1000]),
            largest_dc: pick(r, &[2, 10, 513]),
            chroma: 500,
            turn: pick(r, &[50, 500, 1000]),
            largest_turn: pick(r, &[3, 7, 60, 300]),
            quantisers: (low, low + 1 + r.below(37 - low as u32 - 1) as i32),
            flags: flags | r.below(256) << 24,
        }
    }
    /// A clean key frame: half the blocks flat, some levels in the others.
    pub const KEY: Mix = Mix { kinds: [0, 0, 0, 1], same_kind: 0, coded: 500, more: 830, largest_level: 4, dc: 900, largest_dc: 6, chroma: 1000, turn: 0, largest_turn: 1, quantisers: (10, 14), flags: 16 };
    /// The camera moves: one vector nearly everywhere, small residuals in a third of the picture.
    pub const PAN: Mix = Mix { kinds: [600, 330, 60, 10], same_kind: 500, coded: 180, more: 700, largest_level: 3, dc: 500, largest_dc: 2, chroma: 300, turn: 60, largest_turn: 6, quantisers: (12, 16), flags: 16 };
    /// Most of the picture stands still.
    pub const STILL: Mix = Mix { kinds: [60, 40, 900, 0], same_kind: 700, coded: 180, more: 700, largest_level: 3, dc: 500, largest_dc: 2, chroma: 300, turn: 60, largest_turn: 6, quantisers: (12, 16), flags: 16 };
}

#[derive(Default)]
struct Writer(Vec<u8>, usize);
impl Writer {
    fn put(&mut self, v: u32, n: u32) {
        for i in 0..n {
            if self.1 % 8 == 0 {
                self.0.push(0);
            }
            *self.0.last_mut().unwrap() |= ((v >> i & 1) as u8) << (self.1 % 8);
            self.1 += 1;
        }
    }
    fn flag(&mut self, v: bool) {
        self.put(v.into(), 1);
    }
    /// Ones, and the bit that ends them, which after eleven of them can be anything.
    fn ones(&mut self, n: u32, r: &mut Random) {
        self.put((1 << n) - 1, n);
        self.put(if n == 11 { r.below(2) } else { 0 }, 1);
    }
    /// A size with `plain` short forms: `ones + base` for up to `plain` ones, else x + 2^k + 2.
    fn size(&mut self, size: u32, base: u32, plain: u32, r: &mut Random) {
        if size <= plain + base {
            self.ones(size - base, r);
        } else {
            let k = (size - 2).ilog2();
            self.ones(k + plain, r);
            self.put(size - 2 - (1 << k), k);
        }
    }
}

fn edge_list(w: &mut Writer, n: usize, r: &mut Random) {
    if r.often(300) {
        w.flag(false);
        return (0..n).for_each(|_| w.flag(r.often(200)));
    }
    w.flag(true);
    let (mut rest, mut turn) = (n, false);
    while rest > 0 {
        let run = r.often(600);
        w.flag(run);
        if !turn {
            w.flag(r.often(300));
        }
        if run {
            let k = if rest < 4 { 2 } else if rest < 16 { 4 } else { 5 };
            rest -= rest.min(if turn { k + 1 } else { k + 2 });
            turn = true;
            if rest > 0 {
                let most = (1 << k) - 1;
                let e = if r.often(200) { most } else { r.below(most as u32 + 1) as usize }.min(rest);
                w.put(e as u32, k as u32);
                rest -= e;
                turn = e != most;
            }
        } else {
            let n = 4.min(rest - 1);
            (0..n).for_each(|_| w.flag(r.often(300)));
            rest -= 1 + n;
            turn = false;
        }
    }
}

/// One packet and the number of bits of each slice.
pub fn packet(setup: &Setup, key: bool, mix: &Mix, r: &mut Random) -> (Vec<u8>, Vec<usize>) {
    let l = Layout::new(setup).expect("a supported setup");
    let flags = mix.flags | 1 << 13;
    let mut quantisers = vec![[16; 2]; l.mb_cols * l.mb_rows];
    let mut strings = vec![];
    for (k, &(first, rows)) in l.slices.iter().enumerate() {
        let mut w = Writer::default();
        if k == 0 && flags >> 16 & 1 == 1 {
            if flags >> 15 & 1 == 0 {
                edge_list(&mut w, l.drawn_height / 8 - 1, r);
            }
            if flags >> 14 & 1 == 0 {
                edge_list(&mut w, l.drawn_width / 8 - 1, r);
            }
        }
        for row in first..first + rows {
            let mut list = [0usize, 1, 2, 3];
            let mut seen = [[0u32; 5]; 2];
            let mut kind = 2;
            for m in 0..l.mb_cols {
                if key {
                    kind = 3;
                } else {
                    if !r.often(mix.same_kind) || mix.kinds[kind] == 0 {
                        let mut at = r.below(mix.kinds.iter().sum());
                        kind = 0;
                        while at >= mix.kinds[kind] {
                            at -= mix.kinds[kind];
                            kind += 1;
                        }
                    }
                    let place = list.iter().position(|&k| k == kind).unwrap();
                    let (v, n) = [(1, 1), (2, 2), (0, 3), (4, 3)][place];
                    w.put(v, n);
                    if place > 0 {
                        list.swap(place, place - 1);
                    }
                }
                let at = row * l.mb_cols + m;
                let q = |a: usize| quantisers[a];
                quantisers[at] = match (row > first, m > 0) {
                    (false, false) => [16; 2],
                    (false, true) => q(at - 1),
                    (true, false) => q(at - l.mb_cols),
                    _ => std::array::from_fn(|i| {
                        let mut v = [q(at - 1)[i], q(at - l.mb_cols)[i], q(at - l.mb_cols - 1)[i]];
                        v.sort();
                        v[1]
                    }),
                };
                if kind < 2 {
                    vectors(&mut w, mix, r);
                }
                if kind == 1 || kind == 3 {
                    let i = usize::from(kind == 1);
                    let q = &mut quantisers[at][i];
                    let (low, high) = mix.quantisers;
                    let to = if r.often(850) && (low..=high).contains(q) { *q } else { low + r.below((high - low + 1) as u32) as i32 };
                    let by = to - *q;
                    *q = to;
                    match by.unsigned_abs() {
                        n @ 0..=2 => w.put(1 << n, n + 1),
                        n @ 3..=4 => {
                            w.put(8, 4);
                            w.put(n - 3, 1);
                        }
                        n => {
                            w.put(0, 4);
                            w.put(n - 5, 5);
                        }
                    }
                    if by != 0 {
                        w.flag(by < 0);
                    }
                    let mut chroma = true;
                    for (p, seen) in seen[i].iter_mut().enumerate() {
                        if p == 1 && kind == 1 {
                            chroma = r.often(mix.chroma);
                            w.flag(chroma);
                        }
                        let there = match p {
                            1 | 2 => chroma,
                            3 => setup.alpha && flags >> 19 & 1 == 0,
                            4 => setup.hdr,
                            _ => true,
                        };
                        if there {
                            plane(&mut w, mix, r, if p == 1 || p == 2 { 4 } else { 16 }, seen, flags);
                        } else if p == 1 || p == 2 {
                            *seen = 0;
                        }
                    }
                }
            }
        }
        strings.push(w);
    }
    let mut out = vec![0; l.head()];
    out[..4].copy_from_slice(&flags.to_le_bytes());
    for (k, s) in strings.iter().enumerate() {
        if k > 0 {
            let at = out.len() as u32;
            out[4 * k..4 * k + 4].copy_from_slice(&at.to_le_bytes());
        }
        out.extend_from_slice(&s.0);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    (out, strings.iter().map(|s| s.1).collect())
}

fn vectors(w: &mut Writer, mix: &Mix, r: &mut Random) {
    let one = r.often(500);
    w.flag(one);
    let n = if one { 1 } else { 4 };
    for _ in 0..2 * n {
        let d = if r.often(mix.turn) { let v = r.below(mix.largest_turn + 1) as i32; r.sign(v) } else { 0 };
        match VECTOR_CODES.iter().find(|c| c.2 == d) {
            Some(c) if r.often(980) => w.put(c.0, c.1),
            _ => {
                w.put(0, 4);
                let e = if d >= 0 { 2 * d } else { -2 * d - 1 } as u32;
                // e + 1 = x + 2^k with k at least 4.
                let e = if e < 15 { 15 + (e & 1) } else { e };
                let k = (e + 1).ilog2();
                w.put(1 << (k - 4), k - 3);
                w.put(e + 1 - (1 << k), k);
            }
        }
    }
}

fn plane(w: &mut Writer, mix: &Mix, r: &mut Random, blocks: u32, seen: &mut u32, flags: u32) {
    let mut coded = 0;
    if r.often(800) {
        (0..blocks).for_each(|i| coded |= u32::from(r.often(mix.coded)) << i);
    }
    // Code A = the second set is a copy. For chroma the short form keeps the old set, which is remembered in bits 16 to 19.
    let mut second = if r.often(500) { coded } else { 0 };
    if blocks == 16 {
        let mut ones = seen.count_ones();
        let sent = if ones >= 8 { ones = 16 - ones; coded ^ 0xffff } else { coded };
        if sent == 0 && r.often(900) {
            w.flag(true);
        } else {
            w.flag(false);
            if ones > 3 {
                w.put(sent, 16);
            } else {
                for g in 0..4 {
                    let four = sent >> (4 * g) & 15;
                    w.flag(four == 0);
                    if four != 0 {
                        w.put(four, 4);
                    }
                }
            }
        }
        if !(coded == 0 && flags >> 18 & 1 == 1) {
            w.flag(second != 0);
        }
        *seen = coded;
    } else {
        let guess = if (*seen & 15).count_ones() >= 2 { 15 } else { 0 };
        if coded == guess && r.often(900) {
            w.flag(true);
            second = *seen >> 16;
        } else {
            w.flag(false);
            w.put(coded, 4);
            w.flag(second != 0);
        }
        *seen = coded | second << 16;
    }
    let dc = r.often(mix.dc);
    w.flag(dc);
    for _ in 0..if dc { blocks } else { 0 } {
        let size = r.below(mix.largest_dc + 1);
        w.size(size, 0, 3, r);
        if size > 0 {
            w.flag(r.often(500));
        }
    }
    let codes = &RUN_CODES[usize::from(second == 0)];
    for _ in 0..coded.count_ones() {
        block(w, mix, r, codes);
    }
}

fn block(w: &mut Writer, mix: &Mix, r: &mut Random, codes: &[(u32, u32); 14]) {
    let symbol = |w: &mut Writer, s: usize| w.put(codes[s].0, codes[s].1);
    let level = |w: &mut Writer, r: &mut Random| {
        let size = if r.often(600) { 1 } else { 1 + r.below(mix.largest_level) };
        w.size(size, 1, 2, r);
        w.flag(r.often(500));
    };
    let mut n = 1;
    while n < 64 {
        if !r.often(mix.more) {
            symbol(w, RUN_END);
            return;
        }
        let zeros = match r.below(100) {
            0..60 => 0,
            60..98 => r.below(6),
            _ => r.below(64),
        };
        if zeros == 0 && r.often(100) {
            symbol(w, RUN_SEVEN);
            for _ in 0..7.min(64 - n) {
                level(w, r);
            }
            n += 7;
            continue;
        }
        if zeros > 10 || r.often(20) {
            symbol(w, RUN_ESCAPE);
            w.put(zeros, 6);
        } else {
            symbol(w, zeros as usize);
        }
        n += zeros as usize;
        if n < 64 {
            level(w, r);
        }
        n += 1;
    }
}

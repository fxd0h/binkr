// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Reads a packet into records: a word, a DC value and a place in the coefficients for each block; kind and vectors for each macroblock.
//! Only the coefficients that were sent are kept. "(02, 2.4)" names a part and section of the format contract.
use bink_core::bits::{Bits, Cursor, Tail};
use bink_core::motion::{self, Around};
use bink_core::smooth::{self, FLAT, INTRA};
use bink_core::syntax::{self, FrameFlags, Kind, Pattern, Vector};
use bink_core::tables::{DC_SCALE, RUN_CODES, RUN_END, RUN_ESCAPE, SCAN, WEIGHTS};
use bink_core::{chroma, Error, Layout};

/// Block in stream order to its place in the macroblock (02, 2.3).
pub fn place(i: usize) -> (usize, usize) {
    (i & 1 | i >> 1 & 2, i >> 1 & 1 | i >> 2 & 2)
}

/// The records of one plane, by block, row after row.
pub struct Records<'a> {
    /// As in `bink_core::smooth`, with a border of zeros around the plane.
    pub words: &'a mut [u16],
    /// Residual: the DC value. Intra blocks with an open DC: the difference.
    pub dcs: &'a mut [i16],
    /// First coefficient << 6 | how many.
    pub index: &'a mut [u32],
}
/// Place in the block << 16 | the low 16 bits of the value.
pub struct Levels<'a> {
    pub data: &'a mut [u32],
    pub used: usize,
    pub full: bool,
}

/// Side information that the next macroblocks and the plan need.
pub struct Grid {
    pub kinds: Vec<Kind>,
    pub vectors: Vec<[Vector; 4]>,
    pub quantisers: Vec<[i8; 2]>,
    /// Intra, but its DC values hang on averages that only the picture can give.
    pub open: Vec<bool>,
    /// Somebody needs the averages of this macroblock.
    pub wanted: Vec<bool>,
    /// Edges at 8 i that are not filtered: across x, across y.
    pub marked: [Vec<bool>; 2],
}
impl Grid {
    pub fn new(l: &Layout) -> Grid {
        let n = l.mb_cols * l.mb_rows;
        Grid {
            kinds: vec![Kind::Skip; n],
            vectors: vec![[Vector::default(); 4]; n],
            quantisers: vec![[16; 2]; n],
            open: vec![false; n],
            wanted: vec![false; n],
            marked: [vec![false; 4 * l.mb_cols], vec![false; 4 * l.mb_rows]],
        }
    }
}

/// The next `n` bits (n < 32) of those that `fill` made ready.
#[inline(always)]
fn take(b: &mut Cursor, n: u32) -> u32 {
    let v = b.acc as u32 & ((1 << n) - 1);
    b.drop(n);
    v
}

/// Length and signed value of a size in ones, more bits and a sign: `plain` = the most ones without more bits, `least` = the size of no ones.
#[inline(always)]
fn size(bits: u64, plain: u32, least: i32) -> (u32, i32) {
    let ones = (!bits | 1 << 11).trailing_zeros();
    let more = ones.saturating_sub(plain);
    let size = if more == 0 { ones as i32 + least } else { (bits >> (ones + 1) & ((1 << more) - 1)) as i32 + (1 << more) + 2 };
    if size == 0 {
        return (1, 0);
    }
    let used = ones + 1 + more;
    (used + 1, if bits >> used & 1 == 1 { -size } else { size })
}

/// The DC differences of a plane of `n` blocks (03, 3.1). False: all are 0.
fn dc_differences(b: &mut Cursor, q: i8, n: usize, out: &mut [i32; 16]) -> bool {
    b.fill();
    if take(b, 1) == 0 {
        return false;
    }
    let scale = DC_SCALE[q.clamp(8, 36) as usize];
    for d in &mut out[..n] {
        b.fill();
        let (len, v) = size(b.acc, 3, 0);
        b.drop(len);
        *d = ((v.unsigned_abs() * scale + 512) >> 10) as i32 * v.signum();
    }
    true
}

const SYMBOL_BITS: u32 = 9;
/// Length << 8 | symbol for the next nine bits.
static SYMBOLS: [[u16; 1 << SYMBOL_BITS]; 2] = {
    let mut t = [[0; 1 << SYMBOL_BITS]; 2];
    let mut i = 0;
    while i < 2 << SYMBOL_BITS {
        let (code, bits) = (i >> SYMBOL_BITS, i as u32 & ((1 << SYMBOL_BITS) - 1));
        let mut s = 0;
        while bits & ((1 << RUN_CODES[code][s].1) - 1) != RUN_CODES[code][s].0 {
            s += 1;
        }
        t[code][bits as usize] = (RUN_CODES[code][s].1 << 8) as u16 | s as u16;
        i += 1;
    }
    t
};

/// The levels of one block (02, 2.4), at most 63. Returns how many.
#[inline]
fn levels(at: &mut Cursor, code: usize, weights: &[u16; 64], shift: u32, out: &mut [u32; 63]) -> usize {
    let mut b = *at;
    let (mut n, mut count, mut free) = (1usize, 0usize, 0u32);
    // Every turn goes on by at least one place.
    while n < 64 {
        b.fill();
        if free == 0 {
            let e = SYMBOLS[code][b.acc as usize & ((1 << SYMBOL_BITS) - 1)];
            b.drop(u32::from(e >> 8));
            match usize::from(e & 0xff) {
                RUN_ESCAPE => n += take(&mut b, 6) as usize,
                RUN_END => break,
                s if s < RUN_ESCAPE => n += s,
                _ => free = 7,
            }
            if n > 63 {
                break;
            }
        }
        let (len, v) = size(b.acc, 2, 1);
        b.drop(len);
        let p = SCAN[n & 63] as usize;
        let value = ((v.wrapping_mul(i32::from(weights[p & 63])) << shift).wrapping_add(64)) >> 7;
        out[count] = (p as u32) << 16 | value as u32 & 0xffff;
        count += 1;
        n += 1;
        free = free.saturating_sub(1);
    }
    *at = b;
    count
}

/// DC values from differences (03, 3.2); `g[y + 1][x + 1]` is block (x, y), row 0 and column 0 the neighbours.
pub fn dc_values(n: usize, above: bool, left: bool, g: &mut [[i32; 5]; 5], d: &[i32; 16], range: (i32, i32), start: i32) {
    let line = |a: i32, b: i32| (2 * a - b).clamp(a.min(b), a.max(b));
    for i in 0..n * n {
        let (x, y) = place(i);
        let (a, l) = (g[y][x + 1], g[y + 1][x]);
        let guess = match (y > 0 || above, x > 0 || left) {
            (true, true) => {
                let c = g[y][x];
                (a + l - c).clamp(a.min(l).min(c), a.max(l).max(c))
            }
            (true, false) => line(a, g[y][x + 2]),
            (false, true) if x % 2 == 0 => line(l, g[y + 2][x]),
            (false, true) => l,
            (false, false) => start,
        };
        g[y + 1][x + 1] = (guess + d[i]).clamp(range.0, range.1);
    }
}

pub struct Reader<'a> {
    pub l: &'a Layout,
    pub flags: FrameFlags,
    pub key: bool,
    /// Planes that the packet holds, in the order of the stream.
    pub planes: &'a [usize],
    pub grid: &'a mut Grid,
    pub records: [Records<'a>; 5],
    /// For each plane which of the two stores takes its levels.
    pub store: [usize; 5],
    pub levels: [Levels<'a>; 2],
}

impl Reader<'_> {
    pub fn packet(&mut self, slices: &[&[u8]], tail: &mut Tail) -> Result<(), Error> {
        let l = self.l;
        self.grid.marked.iter_mut().for_each(|m| m.fill(false));
        let mut b = Bits::new(slices[0], tail);
        if self.flags.edge_lists() {
            b.room()?;
            if self.flags.horizontal_edges() {
                syntax::edge_list(&mut b, &mut self.grid.marked[1][1..l.drawn_height / 8]);
            }
            b.room()?;
            if self.flags.vertical_edges() {
                syntax::edge_list(&mut b, &mut self.grid.marked[0][1..l.drawn_width / 8]);
            }
        }
        for (k, &(first, rows)) in l.slices.iter().enumerate().filter(|(_, s)| s.1 > 0) {
            if k > 0 {
                b = b.restart(slices[k]);
            }
            for r in first..first + rows {
                self.row(&mut b, r, r == first)?;
            }
            b.room()?;
        }
        Ok(())
    }

    fn row(&mut self, b: &mut Bits, r: usize, first: bool) -> Result<(), Error> {
        let mut list = syntax::KINDS_AT_ROW_START;
        let mut seen = [[Pattern::default(); 5]; 2];
        for m in 0..self.l.mb_cols {
            b.room()?;
            b.fill();
            let kind = if self.key { Kind::Intra } else { syntax::kind(b, &mut list) };
            let here = r * self.l.mb_cols + m;
            self.grid.kinds[here] = kind;
            self.grid.wanted[here] = false;
            let mut q = self.quantisers(here, m, first);
            let mut v = [Vector::default(); 4];
            let mut open = false;
            match kind {
                Kind::Skip => {}
                Kind::Intra => {
                    if !self.key {
                        v = motion::vectors(&self.around(here, m, first), false, &v);
                        open = self.needs_averages(here, m, first);
                    }
                    q[0] = syntax::quantiser(b, q[0])?;
                    for (i, &p) in self.planes.iter().enumerate() {
                        self.intra(b, p, r, m, first, open, q[0], &mut seen[0][i])?;
                    }
                }
                Kind::Motion | Kind::MotionResidual => {
                    let (one, d) = syntax::vectors(b)?;
                    v = motion::vectors(&self.around(here, m, first), one, &d);
                    if kind == Kind::MotionResidual {
                        q[1] = syntax::quantiser(b, q[1])?;
                        self.residual(b, 0, r, m, q[1], &mut seen[1][0])?;
                        b.room()?;
                        b.fill();
                        let colour = b.flag();
                        for (i, &p) in self.planes.iter().enumerate().skip(1) {
                            if colour || chroma(p) == 0 {
                                self.residual(b, p, r, m, q[1], &mut seen[1][i])?;
                            } else {
                                seen[1][i] = Pattern::default();
                                self.nothing(p, r, m);
                            }
                        }
                    }
                }
            }
            self.grid.vectors[here] = v;
            self.grid.quantisers[here] = q;
            self.grid.open[here] = open;
        }
        Ok(())
    }

    /// (02, 2.1)
    fn quantisers(&self, here: usize, m: usize, first: bool) -> [i8; 2] {
        let (q, cols) = (&self.grid.quantisers, self.l.mb_cols);
        match (first, m) {
            (true, 0) => [16; 2],
            (true, _) => q[here - 1],
            (false, 0) => q[here - cols],
            _ => {
                let (l, a, c) = (q[here - 1], q[here - cols], q[here - cols - 1]);
                [0, 1].map(|i| l[i].min(a[i]).max(l[i].max(a[i]).min(c[i])))
            }
        }
    }
    fn around(&self, here: usize, m: usize, first: bool) -> Around {
        let (v, cols) = (&self.grid.vectors, self.l.mb_cols);
        Around {
            above: (!first).then(|| v[here - cols]),
            left: (m > 0).then(|| v[here - 1]),
            corner: if !first && m > 0 { v[here - cols - 1][3] } else { Vector::default() },
        }
    }
    /// Does an intra macroblock hang on averages, by itself or through a neighbour? Asks for those of its neighbours.
    fn needs_averages(&mut self, here: usize, m: usize, first: bool) -> bool {
        let cols = self.l.mb_cols;
        let mut open = false;
        for (there, back) in [(!first, cols), (m > 0, 1), (!first && m > 0, cols + 1)] {
            if there {
                let n = here - back;
                let intra = self.grid.kinds[n] == Kind::Intra;
                self.grid.wanted[n] |= !intra;
                open |= !intra || self.grid.open[n];
            }
        }
        open
    }

    #[allow(clippy::too_many_arguments)]
    fn intra(&mut self, b: &mut Bits, p: usize, r: usize, m: usize, first: bool, open: bool, q: i8, seen: &mut Pattern) -> Result<(), Error> {
        let n = 4 >> chroma(p);
        let d = self.head(b, n, q, seen)?.1;
        let (cols, x0, y0) = (n * self.l.mb_cols, n * m, n * r);
        let rec = &mut self.records[p];
        let word = |x: usize, y: usize| (y + 1) * (cols + 2) + x + 1;
        // Neighbours; the border is 0 and is not asked where nothing is known.
        let mut g = [[0; 5]; 5];
        if !open {
            for i in 0..n {
                g[0][i + 1] = i32::from(rec.words[word(x0 + i, y0) - cols - 2] & 0x1fff);
                g[i + 1][0] = i32::from(rec.words[word(x0, y0 + i) - 1] & 0x1fff);
            }
            g[0][0] = i32::from(rec.words[word(x0, y0) - cols - 3] & 0x1fff);
            dc_values(n, !first, m > 0, &mut g, &d, (0, 2047), 1024);
        }
        let ranges = ranges(p, q, seen);
        for i in 0..n * n {
            let (x, y) = place(i);
            let at = (y0 + y) * cols + x0 + x;
            let index = if seen.coded >> i & 1 == 1 { block(b, &mut self.levels[self.store[p]], &ranges)? } else { 0 };
            let dc = if open { 0 } else { g[y + 1][x + 1] as u16 };
            rec.words[word(x0 + x, y0 + y)] = if index & 63 == 0 { FLAT } else { INTRA | smooth::class(index & 63) << 13 } | dc;
            rec.index[at] = index;
            if open {
                // A larger difference leads to the same limit.
                rec.dcs[at] = d[i].clamp(-2047, 2047) as i16;
            }
        }
        Ok(())
    }

    fn residual(&mut self, b: &mut Bits, p: usize, r: usize, m: usize, q: i8, seen: &mut Pattern) -> Result<(), Error> {
        let n = 4 >> chroma(p);
        let (sent, d) = self.head(b, n, q, seen)?;
        let mut g = [[0; 5]; 5];
        if sent {
            let most = if self.flags.wide_dc() { 2047 } else { 1023 };
            dc_values(n, false, false, &mut g, &d, (-most, most), 0);
        }
        let ranges = ranges(p, q, seen);
        let ranges = Ranges { weights: &WEIGHTS[2][(q & 3) as usize], ..ranges };
        let cols = n * self.l.mb_cols;
        for i in 0..n * n {
            let (x, y) = place(i);
            let at = (n * r + y) * cols + n * m + x;
            let index = if seen.coded >> i & 1 == 1 { block(b, &mut self.levels[self.store[p]], &ranges)? } else { 0 };
            self.records[p].index[at] = index;
            self.records[p].dcs[at] = g[y + 1][x + 1] as i16;
        }
        Ok(())
    }
    fn nothing(&mut self, p: usize, r: usize, m: usize) {
        let n = 4 >> chroma(p);
        for y in 0..n {
            let at = (n * r + y) * n * self.l.mb_cols + n * m;
            self.records[p].index[at..at + n].fill(0);
            self.records[p].dcs[at..at + n].fill(0);
        }
    }

    /// Pattern and DC differences.
    fn head(&self, b: &mut Bits, n: usize, q: i8, seen: &mut Pattern) -> Result<(bool, [i32; 16]), Error> {
        b.room()?;
        let mut d = [0; 16];
        let sent = if n == 4 {
            *seen = syntax::pattern16(b, *seen, self.flags.wide_dc());
            dc_differences(&mut b.at, q, 16, &mut d)
        } else {
            *seen = syntax::pattern4(b, *seen);
            dc_differences(&mut b.at, q, 4, &mut d)
        };
        Ok((sent, d))
    }
}

/// How the levels of the blocks of a plane are read.
struct Ranges {
    code: usize,
    weights: &'static [u16; 64],
    shift: u32,
}
fn ranges(p: usize, q: i8, seen: &Pattern) -> Ranges {
    Ranges { code: usize::from(seen.second == 0), weights: &WEIGHTS[chroma(p)][(q & 3) as usize], shift: (q >> 2) as u32 }
}

#[inline]
fn block(b: &mut Bits, store: &mut Levels, r: &Ranges) -> Result<u32, Error> {
    b.room()?;
    let from = store.used;
    let Some(out) = store.data.get_mut(from..).and_then(|d| d.first_chunk_mut::<63>()) else {
        store.full = true;
        return Err(Error::Setup);
    };
    let n = levels(&mut b.at, r.code, r.weights, r.shift, out);
    store.used += n;
    Ok((from as u32) << 6 | n as u32)
}

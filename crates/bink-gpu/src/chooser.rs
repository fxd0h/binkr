// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Adaptive: which way takes the next frame. The cost of each way is learned from the frames before, as a fixed part and a part that grows
//! with the packet; a way that was not used for long is tried again.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Cpu,
    Gpu,
}

/// Frames that each way gets at the start, for key frames and others apart.
const TRIES: u32 = 3;
/// After so many frames the other way gets one again.
const AGAIN: u32 = 240;

/// A straight line through (bytes, cost), older frames counting less.
#[derive(Clone, Copy, Default)]
struct Line {
    n: f64,
    x: f64,
    y: f64,
    xx: f64,
    xy: f64,
    seen: u32,
    rest: u32,
}
impl Line {
    fn add(&mut self, x: f64, y: f64) {
        for s in [&mut self.n, &mut self.x, &mut self.y, &mut self.xx, &mut self.xy] {
            *s *= 0.97;
        }
        self.n += 1.;
        self.x += x;
        self.y += y;
        self.xx += x * x;
        self.xy += x * y;
        self.seen = self.seen.saturating_add(1);
        self.rest = 0;
    }
    fn at(&self, x: f64) -> f64 {
        let (mx, my) = (self.x / self.n, self.y / self.n);
        let (vary, both) = (self.xx / self.n - mx * mx, self.xy / self.n - mx * my);
        // A larger packet never costs less; too little spread says nothing.
        let slope = if vary > 1. + 1e-4 * mx * mx { (both / vary).max(0.) } else { 0. };
        (my + slope * (x - mx)).max(0.)
    }
}

/// Feed it with [`Chooser::measured`]; ask it with [`Chooser::choose`].
#[derive(Clone, Default)]
pub struct Chooser {
    /// By key mark and way.
    lines: [[Line; 2]; 2],
}
impl Chooser {
    pub fn choose(&mut self, bytes: usize, key: bool) -> Way {
        let l = &mut self.lines[usize::from(key)];
        l.iter_mut().for_each(|l| l.rest = l.rest.saturating_add(1));
        let i = if let Some(i) = (0..2).find(|&i| l[i].seen < TRIES) {
            i
        } else if let Some(i) = (0..2).find(|&i| l[i].rest > AGAIN) {
            i
        } else {
            usize::from(l[1].at(bytes as f64) < l[0].at(bytes as f64))
        };
        [Way::Cpu, Way::Gpu][i]
    }
    /// The cost of a frame, in any unit, the same for both ways: for example the time from the packet to the finished picture.
    pub fn measured(&mut self, way: Way, bytes: usize, key: bool, cost: f64) {
        if cost.is_finite() && cost >= 0. {
            self.lines[usize::from(key)][way as usize].add(bytes as f64, cost);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The GPU has the larger fixed part and the smaller slope: large packets go there, small ones to the CPU.
    #[test]
    fn finds_the_cheaper_way() {
        let cost = |w: Way, bytes: usize| if w == Way::Cpu { 0.1 + bytes as f64 * 1e-5 } else { 0.5 + bytes as f64 * 1e-6 };
        let mut c = Chooser::default();
        let mut wrong = 0;
        for i in 0..1000 {
            let bytes = 1000 + (i * 7919) % 100_000;
            let w = c.choose(bytes, false);
            c.measured(w, bytes, false, cost(w, bytes));
            let other = if w == Way::Cpu { Way::Gpu } else { Way::Cpu };
            wrong += u32::from(i > 50 && cost(w, bytes) > cost(other, bytes) + 1e-3);
        }
        assert!(wrong < 12, "{wrong}");
    }
}

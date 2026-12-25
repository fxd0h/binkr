// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The fast walk against the plain reference on random streams of many shapes.
use bink_core::maker::{Mix, Random, packet};
use bink_core::*;

fn setup(r: &mut Random, i: u64) -> Setup {
    let width = [32, 33, 100, 256, 330][r.below(5) as usize];
    let height = [20, 31, 48, 80, 128, 136, 150, 300][r.below(8) as usize];
    let revision = if i % 7 == 0 { b"fgh"[r.below(3) as usize] } else { b'n' };
    Setup { width, height, revision, flags: r.below(4), alpha: r.often(400), hdr: r.often(150) }
}

/// Which plane and block differ first, for the message.
fn compare(what: &str, l: &Layout, a: &Picture, b: &Picture) {
    for p in 0..5 {
        for y in 0..if a.planes[p].is_empty() { 0 } else { l.drawn_height >> chroma(p) } {
            let row = |v: &Picture| v.planes[p][y * v.pitch[p]..][..l.columns(p)].to_vec();
            let (x, z) = (row(a), row(b));
            if let Some(i) = (0..x.len()).find(|&i| x[i] != z[i]) {
                panic!("{what}: plane {p} x {i} y {y}: fast {} plain {}", x[i], z[i]);
            }
        }
    }
}

#[test]
fn random_streams() {
    let n = std::env::var("STREAMS").ok().and_then(|v| v.parse().ok()).unwrap_or(400);
    for seed in 1..=n {
        let mut r = Random(seed << 32);
        let s = setup(&mut r, seed);
        let mut d = Decoder::new(s).unwrap();
        // Every other stream on threads.
        d.set_threads([1, 3, 1, 8][seed as usize % 4]);
        let l = d.layout().clone();
        let mut fast = [(); 3].map(|_| Picture::new(&l, &s));
        let mut held = [None; 3];
        let mut plain = Picture::new(&l, &s);
        // Two or three buffers in turn; sometimes the decoder is not told what a buffer holds.
        let buffers = 2 + r.below(2) as usize;
        let mut mix = Mix::wild(&mut r);
        for frame in 0..8 {
            let key = frame == 0 || r.often(50);
            if r.often(300) {
                mix = Mix::wild(&mut r);
            }
            if r.often(300) {
                mix.kinds = [5, 5, 500, 1];
            }
            let (p, bits) = packet(&s, key, &mix, &mut r);
            let what = format!("seed {seed} frame {frame} key {key} {s:?} {mix:?}");
            let (next, used) = plain::decode(&s, &p, key, &plain).unwrap_or_else(|e| panic!("{what}: plain {e:?}"));
            assert_eq!(used, bits, "{what}: bits of the slices");
            let (to, from) = (frame % buffers, (frame + buffers - 1) % buffers);
            let [a, b] = fast.get_disjoint_mut([to, from]).unwrap();
            let h = held[to].filter(|_| r.often(800));
            if h.is_none() {
                a.planes.iter_mut().for_each(|p| p.fill(0xa5));
            }
            held[to] = Some(d.decode(&p, key, b.views(), a.views_mut(), h).unwrap_or_else(|e| panic!("{what}: fast {e:?}")));
            compare(&what, &l, a, &next);
            plain = next;
        }
    }
}

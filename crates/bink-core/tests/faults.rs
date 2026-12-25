// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Damaged packets: an error or a wrong picture, but no access outside the packet or the planes, and a clean start afterwards.
//!
//! Every buffer lies against a page that cannot be touched: its end (or, in the other half of the runs, its start) is the page's edge.
use bink_core::maker::{Mix, Random, packet};
use bink_core::*;
use std::ffi::c_void;

unsafe extern "C" {
    fn mmap(at: *mut c_void, len: usize, protection: i32, flags: i32, file: i32, offset: i64) -> *mut c_void;
    fn mprotect(at: *mut c_void, len: usize, protection: i32) -> i32;
    fn munmap(at: *mut c_void, len: usize) -> i32;
}
const PAGE: usize = 16384;
struct Fenced {
    base: *mut u8,
    size: usize,
    at: *mut u8,
    len: usize,
}
impl Fenced {
    fn new(len: usize, at_end: bool) -> Fenced {
        let room = len.next_multiple_of(PAGE);
        let size = room + 2 * PAGE;
        // SAFETY: a fresh private mapping (MAP_PRIVATE | MAP_ANON), whose first and last page are then closed.
        unsafe {
            let base = mmap(std::ptr::null_mut(), size, 3, 0x1002, -1, 0).cast::<u8>();
            assert!(base as isize != -1);
            assert_eq!(mprotect(base.cast(), PAGE, 0) | mprotect(base.add(PAGE + room).cast(), PAGE, 0), 0);
            Fenced { base, size, at: base.add(PAGE + if at_end { room - len } else { 0 }), len }
        }
    }
    fn get(&mut self) -> &mut [u8] {
        // SAFETY: `len` open bytes.
        unsafe { std::slice::from_raw_parts_mut(self.at, self.len) }
    }
}
impl Drop for Fenced {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `new`.
        unsafe { munmap(self.base.cast(), self.size) };
    }
}
struct Buffers([Fenced; 5], [usize; 5]);
impl Buffers {
    fn new(l: &Layout, s: &Setup, at_end: bool) -> Buffers {
        // The tightest planes that the layout allows.
        let there = |p: usize| p < 3 || (p == 3 && s.alpha) || (p == 4 && s.hdr);
        Buffers(std::array::from_fn(|p| Fenced::new(if there(p) { l.columns(p) * l.rows(p) } else { 0 }, at_end)), std::array::from_fn(|p| l.columns(p)))
    }
}

#[test]
fn damaged_packets() {
    let n = std::env::var("STREAMS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000u64);
    let (mut errors, mut wrong) = (0, 0);
    for seed in 1..=n {
        let mut r = Random(seed << 32);
        let s = Setup { width: 32 * (1 + r.below(6) as usize), height: 17 + r.below(250) as usize, revision: b'n', flags: r.below(4), alpha: r.often(300), hdr: r.often(200) };
        let mut d = Decoder::new(s).unwrap();
        d.set_threads([1, 1, 4][seed as usize % 3]);
        let l = d.layout().clone();
        let mut two = [(); 2].map(|_| Buffers::new(&l, &s, seed % 2 == 0));
        let mut held = [None; 2];
        let mut plain = Picture::new(&l, &s);
        let mut run = |p: &[u8], key: bool, i: usize| {
            let mut fence = Fenced::new(p.len(), true);
            fence.get().copy_from_slice(p);
            let [a, b] = &mut two;
            let (to, from) = if i % 2 == 0 { (a, b) } else { (b, a) };
            let (pitch, ViewsMut { planes: from, .. }) = (to.1, ViewsMut { planes: from.0.each_mut().map(|f| f.get()), pitch: from.1 });
            let result = d.decode(fence.get(), key, Views { planes: from.map(|p| &*p), pitch }, ViewsMut { planes: to.0.each_mut().map(|f| f.get()), pitch }, held[i % 2]);
            held[i % 2] = result.ok();
            (result, to.0.each_mut().map(|f| f.get().to_vec()))
        };
        for i in 0..6 {
            let key = r.often(300);
            let mix = Mix::wild(&mut r);
            let (mut p, _) = packet(&s, key, &mix, &mut r);
            match r.below(4) {
                0 => p.truncate(r.below(p.len() as u32 + 1) as usize),
                1 => (0..1 + r.below(8)).for_each(|_| { let at = r.below(p.len() as u32) as usize; p[at] ^= 1 << r.below(8); }),
                2 => p.iter_mut().skip(4).for_each(|b| *b = r.next() as u8),
                _ => { let at = r.below(l.head() as u32) as usize; p[at] = r.next() as u8; }
            }
            match run(&p, key, i).0 { Ok(_) => wrong += 1, Err(_) => errors += 1 }
        }
        // Then a sound key frame and a sound frame after it: as if nothing had happened.
        for i in 6..9 {
            let mix = Mix::wild(&mut r);
            let (p, _) = packet(&s, i == 6, &mix, &mut r);
            plain = plain::decode(&s, &p, i == 6, &plain).unwrap().0;
            let (result, planes) = run(&p, i == 6, i);
            result.unwrap();
            for c in (0..5).filter(|&c| !plain.planes[c].is_empty()) {
                for y in 0..l.drawn_height >> chroma(c) {
                    let w = l.columns(c);
                    assert!(planes[c][y * w..][..w] == plain.planes[c][y * plain.pitch[c]..][..w], "seed {seed} frame {i} plane {c} row {y}");
                }
            }
        }
    }
    println!("damaged packets: {errors} refused, {wrong} decoded to some picture");
}

/// A slope at the last block of a plane whose words end there, and at the first: other users of the kernel have such planes.
#[test]
fn slope_words() {
    for at_end in [true, false] {
        let (cols, rows) = (6usize, 5usize);
        let mut words = Fenced::new(2 * cols * rows, at_end);
        let mut to = Fenced::new(64, at_end);
        for (x, y) in [(1, 1), (cols - 2, rows - 2)] {
            // SAFETY: a page is aligned, and the length is even.
            unsafe {
                let w = words.get().as_mut_ptr().cast::<u16>();
                assert!(w.is_aligned());
                (0..cols * rows).for_each(|i| w.add(i).write(smooth::FLAT | 800));
                smooth::slope(w.add(y * cols + x), cols as isize, 100, to.get().as_mut_ptr(), 8);
            }
            assert!(to.get().iter().all(|&v| v == 100));
        }
    }
}

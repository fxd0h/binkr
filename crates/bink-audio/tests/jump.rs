// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The three ways after a jump, as the crate's front page defines them, and memory per packet.
mod common;
use common::stream;
use packet_audio::compose::{Style, Used};
use packet_audio::format::Layout;
use packet_audio::{Decoder, Revision};
use std::alloc::{GlobalAlloc, Layout as Room, System};
use std::cell::Cell;

struct Counting;
thread_local!(static TAKEN: Cell<usize> = const { Cell::new(0) });
fn count() {
    let _ = TAKEN.try_with(|t| t.set(t.get() + 1));
}
// SAFETY: everything is handed on to the system.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, r: Room) -> *mut u8 {
        count();
        System.alloc(r)
    }
    unsafe fn dealloc(&self, p: *mut u8, r: Room) {
        System.dealloc(p, r)
    }
    unsafe fn realloc(&self, p: *mut u8, r: Room, n: usize) -> *mut u8 {
        count();
        System.realloc(p, r, n)
    }
}
#[global_allocator]
static HEAP: Counting = Counting;

fn sound(d: &mut Decoder, packet: &[u8]) -> Vec<i16> {
    let mut out = vec![0; d.samples_in(packet).unwrap()];
    d.decode(packet, &mut out).unwrap();
    out
}

#[test]
fn after_a_jump() {
    for (rate, channels) in [(16_000, 1), (32_000, 2), (48_000, 1), (48_000, 2)] {
        let l = Layout::new(rate, channels).unwrap();
        let list = stream(rate, channels, Style::Music, 12, 31, &mut Used::default());
        let open = || Decoder::open(rate, channels, Revision::Second).unwrap();
        let mut d = open();
        let unbroken: Vec<_> = list.iter().map(|p| sound(&mut d, p)).collect();
        let edge = l.fade * l.channels;
        // From the end of packet 1 to packet 9. Packet 9 is a whole block, 10 too.
        let start = || {
            let mut d = open();
            list[..2].iter().for_each(|p| drop(sound(&mut d, p)));
            d
        };

        // 1. reset: like a new decoder; behind the edge like unbroken playing, also later.
        let mut d = start();
        d.reset();
        let jumped = sound(&mut d, &list[9]);
        assert_eq!(jumped, sound(&mut open(), &list[9]));
        assert_ne!(jumped[..edge], unbroken[9][..edge]);
        assert_eq!(jumped[edge..], unbroken[9][edge..]);
        assert_eq!(sound(&mut d, &list[10]), unbroken[10]);

        // 2. The packet before it first: equal everywhere.
        let mut d = start();
        d.reset();
        sound(&mut d, &list[8]);
        assert_eq!(sound(&mut d, &list[9]), unbroken[9]);

        // 3. No reset: starts at the old place's tail (weight 0 for the new one at the first sample).
        let mut d = start();
        let old_tail = {
            // Packet 2 played after packet 1 begins with the same value.
            unbroken[2][0]
        };
        let mixed = sound(&mut d, &list[9]);
        assert_eq!(mixed[0], old_tail);
        assert_ne!(mixed[..edge], jumped[..edge]);
        assert_eq!(mixed[edge..], unbroken[9][edge..]);
    }
}

#[test]
fn nothing_allocated_per_packet() {
    let mut list = stream(48_000, 2, Style::Music, 12, 8, &mut Used::default());
    let half = list[5].len() / 2;
    list[5].truncate(half);
    let mut d = Decoder::open(48_000, 2, Revision::Second).unwrap();
    let mut out = vec![0i16; 80_000];
    let before = TAKEN.with(Cell::get);
    assert!(before > 0, "the counter must work");
    for p in &list {
        d.decode(p, &mut out).unwrap();
        d.reset();
    }
    assert_eq!(TAKEN.with(Cell::get), before);
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Puts one fault after another into the fast decoder; the comparison must see each of them.
//! `cargo test --features faults --test faults`
#![cfg(feature = "faults")]
mod common;
use common::*;
use packet_audio::compose::*;
use packet_audio::faults::{set, Fault};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// True if everything agrees.
fn agrees() -> bool {
    let mut used = Used::default();
    let mut all = Vec::new();
    for style in [Style::Music, Style::WildQuiet, Style::Wild] {
        all.push(stream(48_000, 2, style, 4, 21, &mut used));
    }
    // A packet that breaks off in the middle of a channel.
    let mut cut = all[0].clone();
    cut.iter_mut().for_each(|p| p.truncate(p.len() * 2 / 3));
    all.push(cut);
    all.iter().all(|list| {
        catch_unwind(AssertUnwindSafe(|| {
            let mut both = Both::new(48_000, 2);
            list.iter().for_each(|p| both.feed(p));
            both.gap.good()
        }))
        .unwrap_or(false)
    })
}

#[test]
fn every_fault_is_seen() {
    set(Fault::None);
    assert!(agrees(), "without a fault it must agree");
    let mut missed = Vec::new();
    for f in [
        Fault::BandShift, Fault::SignOfZero, Fault::FadeRounds, Fault::FadeSameWeights, Fault::HalfDc,
        Fault::NoPadding, Fault::Factor, Fault::HugePositive, Fault::KeepRefused,
    ] {
        set(f);
        let seen = !agrees();
        println!("{f:?}: {}", if seen { "RED, as wanted" } else { "MISSED" });
        if !seen {
            missed.push(f);
        }
    }
    set(Fault::None);
    assert!(missed.is_empty(), "{missed:?}");
}

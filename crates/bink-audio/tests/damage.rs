// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Damaged packets: cut, flipped, random, wrong length. FUZZ_ROUNDS makes the run longer.
mod common;
use common::*;
use packet_audio::compose::*;
use packet_audio::{Decoder, Error, Setup};

#[test]
fn cut_and_wrong_length() {
    let mut used = Used::default();
    let mut both = Both::new(48_000, 2);
    let mut dice = Dice::new(3);
    let (mut refused, mut past) = (0, 0);
    for p in stream(48_000, 2, Style::Music, 40, 11, &mut used) {
        let cut = 4 + dice.below(p.len() - 4);
        both.feed(&p[..cut]);
        let mut longer = p.clone();
        let bytes = u32::from_le_bytes(p[..4].try_into().unwrap()) as usize + 1 + dice.below(20_000);
        longer[..4].copy_from_slice(&(bytes as u32).to_le_bytes());
        both.feed(&longer);
        let mut d = Decoder::new(Setup::new(48_000, 2)).unwrap();
        let told = d.decode(&p[..cut], &mut vec![0; 80_000]).unwrap();
        refused += told.refused;
        past += u32::from(told.past_end);
        if told.refused > 0 {
            assert!(matches!(told.intact(), Err(Error::Damaged { .. })));
        }
    }
    println!("{:?} refused={refused} past_end={past}", both.gap);
    assert!(both.gap.good() && refused > 0 && past > 0);
}

/// Every cut of the last bytes, where loads change from direct to careful.
#[test]
fn every_cut_near_the_end() {
    let mut used = Used::default();
    let p = &stream(16_000, 1, Style::WildQuiet, 2, 9, &mut used)[1];
    let mut both = Both::new(16_000, 1);
    for cut in p.len().saturating_sub(150).max(4)..=p.len() {
        both.feed(&p[..cut]);
    }
    assert!(both.gap.good(), "{:?}", both.gap);
}

/// Same verdict and same sound as the plain decoder on every packet, and nothing outside.
#[test]
fn fuzz() {
    let rounds: usize = std::env::var("FUZZ_ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(300);
    let seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let mut dice = Dice::new(seed);
    let mut used = Used::default();
    let (mut total, mut huge, mut damaged) = (Gap::default(), 0, 0);
    for _ in 0..rounds {
        let rate = RATES[dice.below(RATES.len())];
        let channels = 1 + dice.below(2) as u32;
        let style = [Style::Music, Style::Wild, Style::WildQuiet][dice.below(3)];
        let mut both = Both::new(rate, channels);
        for mut p in stream(rate, channels, style, 3, dice.next(), &mut used) {
            match dice.below(4) {
                0 => p.truncate(4 + dice.below(p.len() - 4)),
                1 => (0..1 + dice.below(8)).for_each(|_| {
                    let at = 4 + dice.below(p.len() - 4);
                    p[at] ^= 1 << dice.below(8);
                }),
                2 => {
                    p.truncate(4 + dice.below(p.len() - 4));
                    p[4..].iter_mut().for_each(|b| *b = dice.next() as u8);
                }
                _ => {
                    let bytes = dice.below(30_000) as u32;
                    p[..4].copy_from_slice(&bytes.to_le_bytes());
                }
            }
            both.feed(&p);
            damaged += 1;
        }
        total.samples += both.gap.samples;
        total.differ += both.gap.differ;
        total.largest = total.largest.max(both.gap.largest);
        huge += both.huge;
    }
    println!("rounds={rounds} packets={damaged} {total:?} packets_with_huge_inner_values={huge}");
    assert!(total.good());
}

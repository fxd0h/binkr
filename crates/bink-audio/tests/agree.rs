// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Fast against plain on whole, made-up packets.
mod common;
use common::*;
use packet_audio::compose::*;
use packet_audio::format::Layout;
use packet_audio::transform::Transform;
use packet_audio::{plain::PlainDecoder, Decoder, Error, Revision, Setup};

fn all_rates(style: Style, packets: usize) -> (Gap, Used) {
    let (mut total, mut used) = (Gap::default(), Used::default());
    for rate in RATES {
        for channels in [1, 2] {
            let mut both = Both::new(rate, channels);
            for p in stream(rate, channels, style, packets, u64::from(rate + channels), &mut used) {
                both.feed(&p);
            }
            let g = both.gap;
            println!("{style:?} rate={rate} channels={channels} {g:?} per_thousand={:.3}", g.per_thousand());
            total.samples += g.samples;
            total.differ += g.differ;
            total.largest = total.largest.max(g.largest);
        }
    }
    println!("{style:?} TOTAL {total:?} per_thousand={:.3} {used:?}", total.per_thousand());
    (total, used)
}

#[test]
fn music() {
    let (gap, _) = all_rates(Style::Music, 40);
    assert!(gap.good());
}

#[test]
fn wild_covers_everything() {
    let (gap, used) = all_rates(Style::Wild, 12);
    assert!(gap.good());
    assert!(used.widths.iter().chain(&used.codes).chain(&used.exponents).all(|&n| n > 0));
}

#[test]
fn wild_quiet() {
    let (gap, used) = all_rates(Style::WildQuiet, 12);
    assert!(gap.good());
    assert!(used.widths.iter().chain(&used.codes).all(|&n| n > 0));
}

/// The transform alone, before rounding: distance from the exact sum, per size of the input.
#[test]
fn transform_error() {
    let mut dice = Dice::new(7);
    for (rate, len) in [(16_000, 512), (32_000, 1024), (48_000, 2048)] {
        let exact = PlainDecoder::new(Setup::new(rate, 1)).unwrap();
        let mut own = Transform::new(len);
        let mut worst = 0f64;
        for round in 0..12 {
            // Full-scale noise, and single coefficients at every kind of place.
            let mut x: Vec<f32> = (0..len).map(|_| (dice.bell() * 10_000.0) as f32).collect();
            if round >= 6 {
                x.fill(0.0);
                x[[0, 1, len / 4, len / 2, len / 2 + 1, len - 1][round - 6]] = 1e5;
            }
            let far = exact.transform(&x).into_iter().zip(own.floats(&x)).map(|(a, b)| (a - f64::from(b)).abs());
            worst = far.fold(worst, f64::max);
        }
        println!("len={len} worst distance {worst:.5}");
        assert!(worst < 0.03);
    }
}

#[test]
fn empty_short_long_and_reset() {
    let mut used = Used::default();
    let list = stream(48_000, 2, Style::Music, 3, 5, &mut used);
    let mut d = Decoder::new(Setup::new(48_000, 2)).unwrap();
    let mut out = vec![0i16; 80_000];
    let a = d.decode(&list[0], &mut out).unwrap().intact().unwrap();
    let first = out[..a].to_vec();
    d.decode(&list[1], &mut out).unwrap();
    let second = out[..3840].to_vec();

    // Nothing of this changes the state.
    d.reset();
    d.decode(&list[0], &mut out).unwrap();
    assert_eq!(out[..a], first);
    assert_eq!(d.decode(&[], &mut out).unwrap().samples, 0);
    assert_eq!(d.decode(&[0; 4], &mut out).unwrap().samples, 0);
    for n in 1..4 {
        assert_eq!(d.decode(&list[1][..n], &mut out), Err(Error::ShortPacket));
    }
    assert_eq!(d.decode(&[255; 40], &mut out), Err(Error::TooMuchOutput { bytes: 0xffff_ffff }));
    assert_eq!(d.decode(&list[1], &mut out[..3839]), Err(Error::SmallBuffer { needed: 3840 }));
    d.decode(&list[1], &mut out).unwrap();
    assert_eq!(out[..3840], second);

    let old = Setup { revision: Revision::First, ..Setup::new(48_000, 2) };
    assert_eq!(Decoder::new(old).err(), Some(Error::NotSupported));
    for (rate, channels) in [(48_000, 0), (48_000, 3), (0, 2), (u32::MAX, 1)] {
        assert_eq!(Decoder::new(Setup::new(rate, channels)).err(), Some(Error::NotSupported));
    }
    assert_eq!(Layout::new(48_000, 1).unwrap().block_bytes(), 3840);
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `time-audio [PACKET-FILE-TO-WRITE]`: time per second of sound, fast against plain, and the own
//! transform against the system's (Accelerate) cosine transform. Best and median of many rounds.

use packet_audio::compose::{packet, Dice, Style, Used};
use packet_audio::format::Layout;
use packet_audio::transform::Transform;
use packet_audio::{plain::PlainDecoder, Decoder, Setup};
use std::ffi::c_void;
use std::hint::black_box;
use std::time::Instant;

#[link(name = "Accelerate", kind = "framework")]
extern "C" {
    fn vDSP_DCT_CreateSetup(previous: *mut c_void, len: usize, kind: i32) -> *mut c_void;
    fn vDSP_DCT_Execute(setup: *const c_void, x: *const f32, y: *mut f32);
}
const COSINE_III: i32 = 3;

/// (best, median) in microseconds.
fn rounds(n: usize, mut f: impl FnMut()) -> (f64, f64) {
    let mut t: Vec<f64> = (0..n)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    t.sort_by(f64::total_cmp);
    (t[0], t[n / 2])
}

fn main() {
    let setup = Setup::new(48_000, 2);
    let layout = Layout::new(48_000, 2).unwrap();
    let mut dice = Dice::new(1);
    let mut used = Used::default();
    // 10 s of sound, one block a packet, as in real files.
    let list: Vec<Vec<u8>> = (0..250).map(|_| packet(&mut dice, &layout, Style::Music, 7680, &mut used)).collect();
    let bytes: usize = list.iter().map(Vec::len).sum();
    println!("sound=10s rate=48000 channels=2 bytes_per_block={}", bytes / list.len());
    println!("widths={:?}", used.widths);
    if let Some(path) = std::env::args().nth(1) {
        let mut file = b"PKTAUDIO".to_vec();
        [48_000u32, 2, list.len() as u32].iter().for_each(|v| file.extend(v.to_le_bytes()));
        for p in &list {
            file.extend((p.len() as u32).to_le_bytes());
            file.extend(p);
        }
        std::fs::write(path, file).unwrap();
    }

    let mut fast = Decoder::new(setup).unwrap();
    let mut out = vec![0i16; 3840];
    let (best, median) = rounds(300, || {
        for p in &list {
            black_box(fast.decode(black_box(p), &mut out).unwrap());
        }
    });
    println!("fast_us_per_second_of_sound best={:.2} median={:.2}", best / 10.0, median / 10.0);

    let mut plain = PlainDecoder::new(setup).unwrap();
    let mut slow_out = Vec::new();
    let start = Instant::now();
    list[..25].iter().for_each(|p| {
        plain.decode(p, &mut slow_out).unwrap();
    });
    println!("plain_us_per_second_of_sound once={:.0}", start.elapsed().as_secs_f64() * 1e6);

    for len in [512, 1024, 2048] {
        let x: Vec<f32> = (0..len).map(|k| (dice.bell() * 3000.0 / (1.0 + k as f64 / 30.0)) as f32).collect();
        let mut own = Transform::new(len);
        let mut y16 = vec![0i16; len];
        let (own_best, own_median) = rounds(2000, || {
            for _ in 0..20 {
                own.samples(black_box(&x), &mut y16);
                black_box(&y16);
            }
        });
        // SAFETY: the set-up is for `len` places and both arrays have them.
        unsafe {
            let system = vDSP_DCT_CreateSetup(std::ptr::null_mut(), len, COSINE_III);
            assert!(!system.is_null());
            // Its weight of the first coefficient is one half, and it has no factor in front.
            let unit = 2.0 / (len as f32).sqrt();
            let mut y = vec![0f32; len];
            let mut scaled = x.clone();
            let mut y16b = vec![0i16; len];
            let mut both = |with_rounding: bool| {
                rounds(2000, || {
                    for _ in 0..20 {
                        if with_rounding {
                            black_box(&x).iter().zip(&mut scaled).for_each(|(&a, b)| *b = a * unit);
                            scaled[0] *= 2.0;
                        }
                        vDSP_DCT_Execute(system, black_box(scaled.as_ptr()), y.as_mut_ptr());
                        if with_rounding {
                            y.iter().zip(&mut y16b).for_each(|(&a, b)| *b = a.round_ties_even() as i16);
                        }
                        black_box((&y, &y16b));
                    }
                })
            };
            let (sys_best, sys_median) = both(true);
            let (bare_best, bare_median) = both(false);
            let far = y16.iter().zip(&y16b).map(|(a, b)| (i32::from(*a) - i32::from(*b)).abs()).max().unwrap();
            println!(
                "transform len={len} own_with_rounding_us best={:.3} median={:.3} | vdsp_with_scaling_rounding_us best={:.3} median={:.3} | vdsp_bare_us best={:.3} median={:.3} | largest_difference={far}",
                own_best / 20.0, own_median / 20.0, sys_best / 20.0, sys_median / 20.0, bare_best / 20.0, bare_median / 20.0
            );
        }
    }
}

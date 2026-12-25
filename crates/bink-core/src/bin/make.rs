// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `make OUT WIDTH HEIGHT FRAMES key|pan|still|wild SEED`: a made-up file for `judge`: a key frame, then frames of the mix.
use bink_core::maker::{Mix, Random, packet};
use bink_core::Setup;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [out, w, h, n, mix, seed] = &a[..] else {
        eprintln!("make OUT WIDTH HEIGHT FRAMES key|pan|still|wild SEED");
        std::process::exit(2);
    };
    let number = |s: &String| s.parse::<u32>().expect("a number");
    let (w, h, n) = (number(w), number(h), number(n));
    let mut r = Random(u64::from(number(seed)) * 2 + 1);
    let s = Setup { width: w as usize, height: h as usize, revision: b'n', flags: 2, alpha: false, hdr: false };
    let mut packets = vec![];
    for i in 0..n {
        let mut m = match &mix[..] {
            "key" => Mix::KEY,
            "pan" => Mix::PAN,
            "still" => Mix::STILL,
            _ => Mix::wild(&mut r),
        };
        // As in real files: signed limits, wide DC.
        m.flags |= 3 << 17;
        let key = i == 0 || mix == "key";
        if i == 0 && mix != "wild" {
            m = Mix { flags: m.flags, ..Mix::KEY };
        }
        packets.push((packet(&s, key, &m, &mut r).0, key));
    }
    let mut file = vec![0u8; 48];
    file[..4].copy_from_slice(b"KB2n");
    for (at, v) in [(8, n), (20, w), (24, h), (36, s.flags), (40, 0)] {
        file[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    let mut at = 48 + 4 * (n + 1);
    for (p, key) in &packets {
        file.extend((at | u32::from(*key)).to_le_bytes());
        at += p.len() as u32;
    }
    file.extend(at.to_le_bytes());
    packets.iter().for_each(|p| file.extend(&p.0));
    std::fs::write(out, file).expect("the output");
}

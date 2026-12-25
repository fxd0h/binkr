// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `make_file OUT [WIDTH HEIGHT FRAMES]`: writes a made-up file (random picture, random sound) to try the other examples with.
#[path = "../tests/common/clip.rs"]
mod clip;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let numbers: Vec<usize> = args.iter().skip(1).filter_map(|a| a.parse().ok()).collect();
    let (out, [width, height, frames]) = match (args.first(), &numbers[..]) {
        (Some(out), []) if args.len() == 1 => (out, [640, 360, 130]),
        (Some(out), &[w, h, n]) if w > 0 && h > 16 && n > 0 && w.max(h) <= 16384 => (out, [w, h, n]),
        _ => {
            eprintln!("usage: make_file OUT [WIDTH HEIGHT FRAMES]   (height over 16, both up to 16384)");
            std::process::exit(2);
        }
    };
    let made = clip::clip(clip::Wish { width, height, frames, key_every: 30, tracks: 1, ..clip::PLAIN });
    std::fs::write(out, &made.bytes).expect("cannot write the file");
    println!("{out}: {width}x{height}, {frames} frames, {} bytes", made.bytes.len());
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

use std::time::Instant;

use binkr::{BackendMode, Decoder, OpenConfig};

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            eprintln!("usage: decode_cpu <file.bk2>");
            std::process::exit(2);
        }
    };

    let config = OpenConfig { backend: BackendMode::Cpu, ..Default::default() };
    let mut decoder = Decoder::open(&path, config).expect("failed to open .bk2 file");
    let info = *decoder.info();

    println!(
        "{}x{} @ {}/{} fps, {} frames, alpha={}, hdr={}, audio_tracks={}",
        info.width, info.height, info.fps_num, info.fps_den, info.frame_count, info.has_alpha, info.has_hdr, info.audio_track_count
    );

    let mut pcm = if info.audio_track_count > 0 {
        vec![0i16; 72960] // the largest packet known: 0.76 s of stereo at 48 kHz
    } else {
        Vec::new()
    };

    let start = Instant::now();
    for _ in 0..info.frame_count {
        let frame = decoder.decode_next_frame().expect("frame decode failed");
        let _ = (frame.y.data.len(), frame.cr.data.len(), frame.cb.data.len());
        if info.audio_track_count > 0 {
            let _audio_bytes = decoder.decode_audio_track(0, &mut pcm).expect("audio decode failed");
        }
    }
    let elapsed_ms = start.elapsed().as_secs_f64() * 1e3;
    println!("decoded {} frames in {:.2} ms ({:.3} ms/frame)", info.frame_count, elapsed_ms, elapsed_ms / info.frame_count.max(1) as f64);
}

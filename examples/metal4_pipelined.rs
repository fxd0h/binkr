// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

use std::time::Instant;

use binkr::{BackendMode, Decoder, OpenConfig};

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => p,
        None => {
            eprintln!("usage: metal4_pipelined <file.bk2>");
            std::process::exit(2);
        }
    };

    let config = OpenConfig { backend: BackendMode::Hybrid, ..Default::default() };
    let mut decoder = Decoder::open(&path, config).expect("failed to open .bk2 file");
    let frame_count = decoder.info().frame_count;

    let modes = [BackendMode::Hybrid, BackendMode::Metal4, BackendMode::Adaptive, BackendMode::Cpu];

    let start = Instant::now();
    // Two frames in flight: submit frame N+1 before frame N is taken.
    let mut prev = decoder.submit_next_frame().expect("submit 0 failed");
    let mut gpu_frames = u32::from(prev.used_gpu);
    for i in 1..frame_count {
        if i % 60 == 0 {
            let next_mode = modes[((i / 60) as usize) % modes.len()];
            let _ = decoder.set_backend(next_mode);
        }
        let next = decoder.submit_next_frame().expect("submit failed");
        gpu_frames += u32::from(next.used_gpu);
        let frame = decoder.acquire_frame(prev, true).expect("acquire failed");

        if i == 1 {
            if let Some(sync) = frame.gpu_sync {
                println!(
                    "zero-copy Y buffer={:p} gpu_addr={:#x} shared_event={:p} fence={}",
                    frame.y.mtl_buffer, frame.y.gpu_address, sync.shared_event, sync.fence_value
                );
            }
        }
        prev = next;
    }
    let _last = decoder.acquire_frame(prev, true).expect("acquire last failed");

    let elapsed_ms = start.elapsed().as_secs_f64() * 1e3;
    println!("pipelined {} frames ({} with the GPU) in {:.2} ms ({:.3} ms/frame)", frame_count, gpu_frames, elapsed_ms, elapsed_ms / frame_count as f64);
}

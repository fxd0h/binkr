// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `cost FILE [cpu|metal4|hybrid|adaptive] [FPS] [FRAMES]`: what a frame costs, all threads together.
//!
//! FPS 0 (the start value) decodes as fast as it goes; else each frame waits for its time, as in a player. One line: CPU ms, thousands of
//! instructions and cycles of the process, GPU ms, all for one frame. The first ten frames are not counted. Short clips start over.
use binkr::{BackendMode, Decoder, OpenConfig};
use std::time::{Duration, Instant};

#[repr(C)]
struct Usage {
    uuid: [u8; 16],
    a: [u64; 64],
}
unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, out: *mut Usage) -> i32;
}
/// CPU time in ticks, instructions, cycles (RUSAGE_INFO_V4), and nanoseconds of the GPU.
fn usage() -> [u64; 4] {
    let mut u = Usage { uuid: [0; 16], a: [0; 64] };
    // SAFETY: the buffer is larger than any known form of the answer.
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, &mut u) };
    [u.a[0] + u.a[1], u.a[29], u.a[30], binkr::times().gpu]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    const WARM: u32 = 10;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = args.get(1).map_or("cpu", |a| a.as_str());
    let backend = match mode {
        "metal4" => BackendMode::Metal4,
        "hybrid" => BackendMode::Hybrid,
        "adaptive" => BackendMode::Adaptive,
        _ => BackendMode::Cpu,
    };
    let fps: f64 = args.get(2).map_or(Ok(0.), |a| a.parse())?;
    let open = || -> Result<Decoder, binkr::BinkrError> {
        let mut d = Decoder::open(&args[0], OpenConfig::default())?;
        d.set_backend(backend)?;
        Ok(d)
    };
    let mut d = open()?;
    let info = d.info().clone();
    let frames: u32 = args.get(3).map_or(Ok(info.frame_count as u32), |a| a.parse())?;
    binkr::count_times(true);
    let (mut before, mut start, mut left) = (usage(), Instant::now(), info.frame_count as u32);
    for i in 0..frames + WARM {
        if i == WARM {
            (before, start) = (usage(), Instant::now());
        }
        if left == 0 {
            d = open()?;
            left = info.frame_count as u32;
        }
        left -= 1;
        let ticket = d.submit_next_frame()?;
        d.acquire_frame(ticket, true)?;
        if fps > 0. {
            let due = start + Duration::from_secs_f64(f64::from(if i < WARM { i } else { i - WARM } + 1) / fps);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
    }
    let after = usage();
    let each = |i: usize, unit: f64| (after[i] - before[i]) as f64 / f64::from(frames) / unit;
    println!(
        "{} {}x{} {mode} fps={fps} n={frames} cpu_ms={:.4} instructions_k={:.1} cycles_k={:.1} gpu_ms={:.4}",
        args[0].rsplit('/').next().unwrap_or(""),
        info.width,
        info.height,
        each(0, 24e3),
        each(1, 1e3),
        each(2, 1e3),
        each(3, 1e6)
    );
    Ok(())
}

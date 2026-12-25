// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `bench FILE [PASSES] [THREADS] [FRAMES]`: decodes the clip, or its first frames, several times and prints, a frame: the wall time (for each frame the best pass; also the
//! median pass), the CPU time, instructions and cycles of the process. With the feature `clock` also time and counts by part.
use bink_core::*;

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Usage {
    uuid: [u8; 16],
    a: [u64; 32],
    rest: [u64; 32],
}
unsafe extern "C" {
    fn proc_pid_rusage(pid: i32, flavor: i32, out: *mut Usage) -> i32;
}
/// CPU time in ticks, instructions, cycles (RUSAGE_INFO_V4).
fn usage() -> [u64; 3] {
    let mut u = Usage::default();
    // SAFETY: the buffer is larger than any known form of the answer.
    unsafe { proc_pid_rusage(std::process::id() as i32, 4, &mut u) };
    [u.a[0] + u.a[1], u.a[29], u.a[30]]
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let passes = a.get(1).map_or(9, |v| v.parse().expect("passes"));
    let data = std::fs::read(&a[0]).expect("the file");
    let f = container::File::new(&data).expect("a Bink 2 file");
    let mut d = Decoder::new(f.setup).expect("a supported file");
    d.set_threads(a.get(2).map_or(1, |v| v.parse().expect("threads")));
    let l = d.layout().clone();
    let mut two = [(); 2].map(|_| Picture::new(&l, &f.setup));
    let mut held = [None; 2];
    let frames = a.get(3).map_or(f.len(), |v| v.parse().expect("frames")).min(f.len());
    let mut best = vec![u128::MAX; frames];
    let mut whole = vec![];
    let mut used = [0; 3];
    for pass in 0..passes + 1 {
        let before = usage();
        let mut sum = 0;
        for (i, best) in best.iter_mut().enumerate() {
            let (p, key) = f.video(i).expect("a packet");
            let [a, b] = &mut two;
            let (to, from) = if i % 2 == 0 { (a, b) } else { (b, a) };
            let t = std::time::Instant::now();
            held[i % 2] = Some(d.decode(p, key, from.views(), to.views_mut(), held[i % 2]).expect("a sound packet"));
            let t = t.elapsed().as_nanos();
            sum += t;
            *best = t.min(*best);
        }
        if pass == 0 {
            // Warming up.
            #[cfg(feature = "clock")]
            unsafe {
                (clock::live::TIME, clock::live::COUNT) = ([0; _], [0; _]);
            }
            continue;
        }
        let after = usage();
        whole.push(sum);
        (0..3).for_each(|i| used[i] += after[i] - before[i]);
        if frames % 2 == 1 {
            held = [None; 2];
        }
    }
    whole.sort();
    let n = frames as f64;
    let each = |v: u64| v as f64 / n / passes as f64;
    println!(
        "{} {}x{} frames={} passes={passes} best_ms={:.3} median_ms={:.3} cpu_ms={:.3} instructions_k={:.0} cycles_k={:.0}",
        a[0].rsplit('/').next().unwrap(), f.setup.width, f.setup.height, frames, best.iter().sum::<u128>() as f64 / 1e6 / n, whole[passes / 2] as f64 / 1e6 / n, each(used[0]) * 125.0 / 3.0 / 1e6, each(used[1]) / 1e3, each(used[2]) / 1e3
    );
    #[cfg(feature = "clock")]
    unsafe {
        let time = std::ptr::read(&raw const clock::live::TIME);
        let all: u64 = time.iter().sum();
        clock::PARTS.iter().zip(time).for_each(|(p, t)| println!("  {p:16} {:5.1} %", t as f64 * 100.0 / all as f64));
        let count = std::ptr::read(&raw const clock::live::COUNT);
        println!("  a frame: {}", clock::COUNTS.iter().zip(count).map(|(p, c)| format!("{p}={:.1}", each(c))).collect::<Vec<_>>().join(", "));
    }
}

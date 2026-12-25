// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `judge FILE OUT [--slow]`: decodes every frame and writes one line a plane and frame: frame, plane, hash, or the error of the frame.
//!
//! Planes are numbered in the order of the file (0 luma, 1 first chroma, 2 second chroma, 3 alpha). The hash covers the visible size:
//! width x height, chroma half of it rounded up. `--slow` uses the plain reference instead. `--raw DIR` also writes the visible planes.
use bink_core::*;
use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [file, out, rest @ ..] = &args[..] else {
        eprintln!("judge FILE OUT [--slow] [--raw DIR]");
        std::process::exit(2);
    };
    let slow = rest.iter().any(|a| a == "--slow");
    let raw = rest.iter().position(|a| a == "--raw").and_then(|i| rest.get(i + 1));
    let data = std::fs::read(file).expect("the file");
    let f = container::File::new(&data).expect("a Bink 2 file");
    let mut decoder = Decoder::new(f.setup).expect("a supported size and revision");
    let l = decoder.layout().clone();
    let mut pictures = [(); 2].map(|_| Picture::new(&l, &f.setup));
    let mut held = [None; 2];
    let mut o = std::io::BufWriter::new(std::fs::File::create(out).expect("the output"));
    writeln!(o, "# {}x{} revision {} frames {} alpha {} slices {} decoder {}", f.setup.width, f.setup.height, f.setup.revision as char, f.len(), f.setup.alpha, l.slices.len(), if slow { "slow" } else { "fast" }).unwrap();
    let (mut bad, mut ns) = (0, 0u128);
    for i in 0..f.len() {
        let [a, b] = &mut pictures;
        let (to, from) = if i % 2 == 0 { (a, b) } else { (b, a) };
        let result = match f.video(i) {
            None => Err(Error::Short),
            Some((p, key)) if slow => plain::decode(&f.setup, p, key, from).map(|v| *to = v.0),
            Some((p, key)) => {
                let t = std::time::Instant::now();
                let r = decoder.decode(p, key, from.views(), to.views_mut(), held[i % 2]);
                ns += t.elapsed().as_nanos();
                held[i % 2] = r.ok();
                r.map(|_| ())
            }
        };
        if let Err(e) = result {
            bad += 1;
            writeln!(o, "{i} error {e:?}").unwrap();
            continue;
        }
        for p in (0..5).filter(|&p| !to.planes[p].is_empty()) {
            let (w, h) = if chroma(p) == 1 { (f.setup.width.div_ceil(2), f.setup.height.div_ceil(2)) } else { (f.setup.width, f.setup.height) };
            writeln!(o, "{i} {p} {:016x}", hash_plane(&to.planes[p], to.pitch[p], w, h)).unwrap();
            if let Some(d) = raw {
                let bytes: Vec<u8> = to.planes[p].chunks(to.pitch[p]).take(h).flat_map(|r| &r[..w]).copied().collect();
                std::fs::write(format!("{d}/{i:05}.{p}"), bytes).expect("the raw plane");
            }
        }
    }
    println!("frames={} errors={bad} ms_per_frame={:.3} (wall, one thread, without file and hash)", f.len(), ns as f64 / 1e6 / f.len().max(1) as f64);
}

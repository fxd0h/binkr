// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `checksum FILE [cpu|metal4|hybrid|adaptive] [1|2]`: a line for each frame, its number and a 64-bit hash of its picture.
//!
//! The last argument is the number of frames in flight. All modes must print the same lines. The hash goes over the visible part of luma,
//! Cr, Cb and alpha (if there is one), row by row. What decoded the frames is said on the error output.
use binkr::{BackendMode, BinkrError, Decoder, FrameTicket, OpenConfig, PlaneView};

const PRIME: u64 = 1_099_511_628_211;

fn hash(mut h: u64, plane: &PlaneView) -> u64 {
    for row in plane.data.chunks(plane.pitch) {
        let (words, rest) = row[..plane.width as usize].as_chunks::<8>();
        for w in words {
            h = (h ^ u64::from_le_bytes(*w)).wrapping_mul(PRIME).rotate_left(29);
        }
        for &b in rest {
            h = (h ^ u64::from(b)).wrapping_mul(PRIME);
        }
    }
    h
}

fn print(decoder: &mut Decoder, ticket: FrameTicket) -> Result<(), BinkrError> {
    let f = decoder.acquire_frame(ticket, true)?;
    let h = [Some(&f.y), Some(&f.cr), Some(&f.cb), f.alpha.as_ref()].into_iter().flatten().fold(1_469_598_103_934_665_603, hash);
    println!("{} {h:016x}", f.frame_index);
    Ok(())
}

fn run(path: &str, backend: BackendMode, in_flight: usize) -> Result<(), BinkrError> {
    let mut decoder = Decoder::open(path, OpenConfig::default())?;
    // An error here if there is no Metal 4, where `open` would fall back to the CPU.
    decoder.set_backend(backend)?;
    let mut with_gpu = 0;
    let mut before = None;
    let frames = decoder.info().frame_count;
    for _ in 0..frames {
        let ticket = decoder.submit_next_frame()?;
        with_gpu += u32::from(ticket.used_gpu);
        let ready = if in_flight == 2 { before.replace(ticket) } else { Some(ticket) };
        if let Some(t) = ready {
            print(&mut decoder, t)?;
        }
    }
    if let Some(t) = before {
        print(&mut decoder, t)?;
    }
    eprintln!("{backend:?}, {in_flight} in flight: {frames} frames, {with_gpu} of them with the GPU");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let word = |i: usize, usual: &'static str| args.get(i).map_or(usual, |a| a.as_str());
    let backend = match word(1, "cpu") {
        "cpu" => Some(BackendMode::Cpu),
        "metal4" => Some(BackendMode::Metal4),
        "hybrid" => Some(BackendMode::Hybrid),
        "adaptive" => Some(BackendMode::Adaptive),
        _ => None,
    };
    let in_flight = word(2, "1").parse().ok().filter(|n| matches!(n, 1 | 2));
    let (Some(path), Some(backend), Some(in_flight), true) = (args.first(), backend, in_flight, args.len() <= 3) else {
        eprintln!("usage: checksum FILE [cpu|metal4|hybrid|adaptive] [1|2]");
        std::process::exit(2);
    };
    if let Err(e) = run(path, backend, in_flight) {
        eprintln!("{path}: {e}");
        std::process::exit(1);
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! `judge-audio [--plain] FILE OUT`: decodes every sound track of FILE. Into the folder OUT go the
//! raw samples of each track (`track-0.s16`, interleaved, little-endian) and `hashes.txt`.
//! Exit code 0 = all packets whole, 1 = a packet was damaged, 2 = not decoded.

use packet_audio::{plain::PlainDecoder, tracks, Decoded, Decoder};
use std::path::Path;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let plain = args.first().is_some_and(|a| a == "--plain");
    if plain {
        args.remove(0);
    }
    let [file, out] = &args[..] else {
        eprintln!("usage: judge-audio [--plain] FILE OUT");
        std::process::exit(2);
    };
    match judge(file, Path::new(out), plain) {
        Ok(true) => {}
        Ok(false) => std::process::exit(1),
        Err(e) => {
            eprintln!("judge-audio: {file}: {e}");
            std::process::exit(2);
        }
    }
}

fn judge(path: &str, out: &Path, plain: bool) -> Result<bool, String> {
    let file = std::fs::read(path).map_err(|e| e.to_string())?;
    let list = tracks::list(&file)?;
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut lines = String::new();
    let mut whole = true;
    for (t, track) in list.iter().enumerate() {
        let mut sound: Vec<i16> = Vec::new();
        let mut damaged = 0;
        let mut slow = PlainDecoder::new(track.setup).map_err(|e| e.to_string())?;
        let mut fast = Decoder::new(track.setup).map_err(|e| e.to_string())?;
        for (p, range) in track.packets.iter().enumerate() {
            let packet = &file[range.clone()];
            let done: Result<Decoded, _> = if plain {
                slow.decode(packet, &mut sound)
            } else {
                fast.samples_in(packet).and_then(|n| {
                    let from = sound.len();
                    sound.resize(from + n, 0);
                    fast.decode(packet, &mut sound[from..])
                })
            };
            let done = done.map_err(|e| format!("track {t}, packet {p}: {e}"))?;
            damaged += u32::from(done.intact().is_err());
        }
        let raw: Vec<u8> = sound.iter().flat_map(|v| v.to_le_bytes()).collect();
        std::fs::write(out.join(format!("track-{t}.s16")), &raw).map_err(|e| e.to_string())?;
        let s = track.setup;
        lines += &format!(
            "track={t} rate={} channels={} packets={} damaged={damaged} samples={} sha256={}\n",
            s.rate, s.channels, track.packets.len(), sound.len() / s.channels as usize, tracks::sha256(&raw)
        );
        whole &= damaged == 0;
    }
    std::fs::write(out.join("hashes.txt"), &lines).map_err(|e| e.to_string())?;
    print!("{lines}");
    Ok(whole)
}

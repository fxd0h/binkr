// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Compiles C programs against the header and the built library, and compares what they say with the Rust API.
mod common;
use binkr::c_api::*;
use binkr::*;
use common::*;
use std::mem::{offset_of, size_of};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

/// Builds the library and gives its folder. Where `cargo test` itself leaves it differs between versions of cargo.
fn library() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("library");
        let mut cargo = Command::new(env!("CARGO"));
        cargo.args(["build", "--lib", "--offline", "--quiet", "--manifest-path", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"), "--target-dir"]);
        assert!(cargo.arg(&target).status().unwrap().success(), "the library does not build");
        target.join("debug")
    })
}

fn compile(source: &str, name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let libs = library();
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let done = Command::new("cc")
        .args(["-std=c11", "-Wall", "-Wextra", "-Werror", "-pedantic", "-I"])
        .arg(root.join("include"))
        .arg(root.join(source))
        .arg("-L")
        .arg(libs)
        .arg("-lbinkr")
        .arg(format!("-Wl,-rpath,{}", libs.display()))
        .arg("-o")
        .arg(&out)
        .status()
        .unwrap();
    assert!(done.success(), "{source} does not compile");
    out
}

fn run(program: &Path, args: &[&str]) -> String {
    let done = Command::new(program).args(args).output().unwrap();
    assert!(done.status.success(), "{}: {}", program.display(), String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap()
}

#[test]
fn a_c_program_sees_the_same() {
    let c = clip(Wish { alpha: true, tracks: 2, ..PLAIN });
    let path = c.file("c_api.bk2");
    let mut d = Decoder::open(&path, OpenConfig::default()).unwrap();
    let (mut h, mut sound, mut pcm) = (HASH_START, 0, vec![0i16; 1 << 17]);
    for _ in 0..c.wish.frames {
        h = planes(&d.decode_next_frame().unwrap()).into_iter().flatten().fold(h, hash);
        sound += (0..2).map(|t| d.decode_audio_track(t, &mut pcm).unwrap()).sum::<usize>();
    }
    let sizes = [
        size_of::<BinkrOpenConfig>(),
        size_of::<VideoInfo>(),
        size_of::<AudioTrackInfo>(),
        size_of::<BinkrPlane>(),
        size_of::<BinkrFrame>(),
        size_of::<BinkrTicket>(),
        offset_of!(VideoInfo, audio_track_count),
        offset_of!(VideoInfo, hdr_exposure),
        offset_of!(BinkrFrame, fence_value),
        offset_of!(BinkrTicket, fence_value),
    ];
    let want = format!(
        "{}x{} {} 2 30/1 {h:x} {sound}\n{}\n{} {} {}\n",
        c.wish.width,
        c.wish.height,
        c.wish.frames,
        sizes.map(|s| s.to_string()).join(" "),
        size_of::<BinkrReader>(),
        size_of::<BinkrOutPlane>(),
        size_of::<ColourFactors>()
    );
    let program = compile("tests/c/check.c", "check");
    let backends = if no_metal() { &["0"][..] } else { &["0", "1", "2", "3"] };
    for &backend in backends {
        assert_eq!(run(&program, &[path.to_str().unwrap(), backend]), want, "backend {backend}");
    }
}

#[test]
fn the_c_example_runs() {
    let path = clip(PLAIN).file("c_example.bk2");
    let said = run(&compile("examples/c_example.c", "c_example"), &[path.to_str().unwrap()]);
    assert!(said.contains("200x136 @ 30/1 fps (9 frames") && said.contains("decoded by the "), "{said}");
}

![binkr: scattered blocks of data become a clear film frame, with its sound wave below](https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/banner.webp)

# binkr-core

[![crates.io](https://img.shields.io/crates/v/binkr-core)](https://crates.io/crates/binkr-core)
[![docs.rs](https://img.shields.io/docsrs/binkr-core)](https://docs.rs/binkr-core)
[![licence](https://img.shields.io/badge/licence-GPL--3.0--only-blue)](https://github.com/fxd0h/binkr/blob/main/LICENSE)
![platform](https://img.shields.io/badge/macOS-Apple%20Silicon-black?logo=apple)

The Bink 2 video decoder of binkr for the CPU: one packet in, the finished planes out, with NEON and no dependencies.

**To play Bink files, use [binkr](https://crates.io/crates/binkr)**: it puts all parts together and has the stable interface, in Rust and C. This crate is one of its
parts, for people who need only that part. Its interface may change with every version. In code its name is `bink_core`.

## What is in it

- `Decoder`: decodes a packet into planes of 8 bits (luma, two chroma planes, alpha and HDR planes if the file has them), on one core or with slices on several.
- `container::File`: just enough of the file to walk through its video packets.
- `plain`: the format written down step by step, slow, as the reference for the tests.
- `maker`: random valid packets, so that everything can be tested without a video file.

```rust
use bink_core::{container::File, Decoder, Picture};

fn play(data: &[u8]) {
    let file = File::new(data).expect("a Bink 2 file");
    let mut decoder = Decoder::new(file.setup).expect("a supported file");
    let layout = decoder.layout().clone();
    let mut two = [(); 2].map(|_| Picture::new(&layout, &file.setup)); // the new picture and the one before it
    let mut held = [None; 2];
    for i in 0..file.len() {
        let (packet, key) = file.video(i).expect("a packet");
        let [a, b] = &mut two;
        let (to, from) = if i % 2 == 0 { (a, b) } else { (b, a) };
        held[i % 2] = Some(decoder.decode(packet, key, from.views(), to.views_mut(), held[i % 2]).expect("a sound packet"));
        // `to` holds the picture now
    }
}
```

How it is built, and why: [DESIGN.md](https://github.com/fxd0h/binkr/blob/main/crates/bink-core/DESIGN.md).

## The family

| crate | what it does |
|---|---|
| [binkr](https://crates.io/crates/binkr) | the whole: files, picture, sound, four modes, Rust and C |
| [binkr-core](https://crates.io/crates/binkr-core) | video on the CPU |
| [binkr-gpu](https://crates.io/crates/binkr-gpu) | video on the GPU |
| [binkr-gpu-plan](https://crates.io/crates/binkr-gpu-plan) | the steps for the GPU as plain data |
| [binkr-audio](https://crates.io/crates/binkr-audio) | sound |

![From a file through the reader and one of four modes to planes and sound samples](https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/architecture.svg)

## Licence

GNU General Public License, version 3 only (`GPL-3.0-only`). Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

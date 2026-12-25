![binkr: scattered blocks of data become a clear film frame, with its sound wave below](https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/banner.webp)

# binkr-gpu

[![crates.io](https://img.shields.io/crates/v/binkr-gpu)](https://crates.io/crates/binkr-gpu)
[![docs.rs](https://img.shields.io/docsrs/binkr-gpu)](https://docs.rs/binkr-gpu)
[![licence](https://img.shields.io/badge/licence-GPL--3.0--only-blue)](https://github.com/fxd0h/binkr/blob/main/LICENSE)
![platform](https://img.shields.io/badge/macOS-Apple%20Silicon-black?logo=apple)

The GPU part of the Bink 2 video decoder: the CPU reads a packet into records, and this crate answers with a plan of Metal 4 compute steps.

**To play Bink files, use [binkr](https://crates.io/crates/binkr)**: it puts all parts together and has the stable interface, in Rust and C. This crate is one of its
parts, for people who need only that part. Its interface may change with every version. In code its name is `bink_gpu`.

## What is in it

- `src/kernels.metal`: the eight kernels, specialised by function constants for luma and chroma
- `src/read.rs`: packet to records: only the coefficients that were sent, one index a block
- `src/lib.rs`: buffers, lists of macroblocks by kind, the steps and their barriers
- `src/colour.rs`: chroma on the CPU while the GPU draws the luma (Hybrid)
- `src/chooser.rs`: CPU or GPU for the next frame, by packet size and measured cost (Adaptive)

Intra blocks beside moving ones take their DC from the average of finished samples. The kernel `solve` works those out on the GPU, a thread
for each slice, so the CPU never waits for a picture.

## Tests

`tests/metal.rs` of binkr runs it in all modes. binkr decides in the mode Adaptive by packet size alone and does not use `chooser.rs`, whose
measuring has to wait for the GPU.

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

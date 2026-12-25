![binkr: scattered blocks of data become a clear film frame, with its sound wave below](https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/banner.webp)

# binkr-gpu-plan

[![crates.io](https://img.shields.io/crates/v/binkr-gpu-plan)](https://crates.io/crates/binkr-gpu-plan)
[![docs.rs](https://img.shields.io/docsrs/binkr-gpu-plan)](https://docs.rs/binkr-gpu-plan)
[![licence](https://img.shields.io/badge/licence-GPL--3.0--only-blue)](https://github.com/fxd0h/binkr/blob/main/LICENSE)
![platform](https://img.shields.io/badge/macOS-Apple%20Silicon-black?logo=apple)

A list of GPU compute steps as plain data: buffers, steps, bindings and barriers, without a Metal object.

**To play Bink files, use [binkr](https://crates.io/crates/binkr)**: it puts all parts together and has the stable interface, in Rust and C. This crate is one of its
parts, for people who need only that part. Its interface may change with every version. In code its name is `gpu_plan`.

The format side of binkr ([binkr-gpu](https://crates.io/crates/binkr-gpu)) fills in this data and knows nothing of Metal. The Metal side carries it out and knows
nothing of the format. So each can be tested alone, and another graphics system could take the Metal side's place.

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

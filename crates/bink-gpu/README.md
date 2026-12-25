# binkr-gpu

A part of [binkr](https://crates.io/crates/binkr); programs should use that crate.

The GPU side of the Bink 2 decoder: the CPU reads a packet into records, and this crate answers with a plan of Metal 4 compute steps
(`gpu-plan`). A bridge carries the plan out; it knows nothing about the format, and this crate knows no Metal object.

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

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

![binkr: scattered blocks of data become a clear film frame, with its sound wave below](https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/banner.webp)

# binkr-audio

[![crates.io](https://img.shields.io/crates/v/binkr-audio)](https://crates.io/crates/binkr-audio)
[![docs.rs](https://img.shields.io/docsrs/binkr-audio)](https://docs.rs/binkr-audio)
[![licence](https://img.shields.io/badge/licence-GPL--3.0--only-blue)](https://github.com/fxd0h/binkr/blob/main/LICENSE)
![platform](https://img.shields.io/badge/macOS-Apple%20Silicon-black?logo=apple)

Decoder for Bink Audio packets (cosine transform, second coefficient revision): one packet in, interleaved 16-bit samples out. NEON, no dependencies.

**To play Bink files, use [binkr](https://crates.io/crates/binkr)**: it puts all parts together and has the stable interface, in Rust and C. This crate is one of its
parts, for people who need only that part. Its interface may change with every version. In code its name is `packet_audio`.

## Use

```rust
let mut decoder = Decoder::open(48_000, 2, Revision::Second)?;
let mut out = vec![0i16; DEFAULT_MAX_BYTES / 2];
let told = decoder.decode(packet, &mut out)?;   // told.samples, told.refused, told.past_end
```

After `open` nothing is allocated (tested). A damaged packet gives silence where it cannot be read, as the
format's player does; `told.intact()` turns that into a typed error.

**After a jump** call `reset`: the first 1/16 block of the next packet (2.7 ms at 48 kHz) comes out without a
fade, the rest is as in unbroken playing. To have every sample equal, decode the packet before it
first and throw its sound away. Without `reset` the old place fades into the new one. This is this
crate's own definition: what the format's player does at a jump is not known.


## What it was written from

One text: a description of the format in facts, formulas and tables (`audio.md`, 24 Dec 2026), made by
others who examined a player and the public wiki pages "Bink Audio" and "Bink Container" of
wiki.multimedia.cx. The marks "§" in the comments are that text's sections. The writer of this crate
(Claude, an AI model, working from that text) opened no other decoder's source and no
disassembly. The transform was derived for this crate; the derivation stands in `src/transform.rs`.

## Files

| file | content |
|---|---|
| `src/format.rs` | sizes, tables, limits, errors |
| `src/plain.rs` | slow decoder, the formulas as they stand, binary64: the yardstick |
| `src/coefs.rs` | coefficients, eight at a time, magnitudes and signs side by side |
| `src/transform.rs` | cosine transform through a complex one of half the length |
| `src/decoder.rs` | blocks, overlap, interleaving |
| `src/compose.rs` | writes random valid packets for tests |
| `src/tracks.rs` | sound packets of a container file (`KB2n`, `KB2j`), or of a packet file |

## Tests

    cargo test --release
    cargo test --release --features faults --test faults       # nine faults put in, each must be seen
    FUZZ_ROUNDS=8000 FUZZ_SEED=77 cargo test --release --test damage fuzz

Rule: no sample more than 1 from the plain decoder, at most 2 in 1,000 different. Blocks whose inner values
pass a million (never in real sound) are held to a millionth of the largest inner value instead.

## Tools

    judge-audio [--plain] FILE OUT

writes `OUT/track-N.s16` (raw samples, little-endian) and `OUT/hashes.txt` (SHA-256 of each).
Exit code: 0 all packets whole, 1 some damaged, 2 not decoded. FILE is a container, or a packet file:
`PKTAUDIO`, then 32-bit little-endian rate, channels, packet count, then each packet's length and bytes.

    time-audio [PACKET-FILE-TO-WRITE]

times the decoder against the plain one, and the transform against Accelerate's.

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

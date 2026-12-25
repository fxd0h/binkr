# binkr-audio (library name `packet_audio`)

A part of [binkr](https://crates.io/crates/binkr); programs should use that crate.

Decoder for Bink Audio packets (cosine transform, second coefficient revision) for Apple Silicon.
Rust and NEON, no dependencies. One packet in, interleaved 16-bit samples out.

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

## Licence

GPL-3.0-only, as the rest of binkr.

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

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

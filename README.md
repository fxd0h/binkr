![binkr: scattered blocks of data become a clear film frame, with its sound wave below](https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/banner.webp)

# binkr

[![check](https://github.com/fxd0h/binkr/actions/workflows/check.yml/badge.svg?branch=main)](https://github.com/fxd0h/binkr/actions/workflows/check.yml)
[![crates.io](https://img.shields.io/crates/v/binkr)](https://crates.io/crates/binkr)
[![docs.rs](https://img.shields.io/docsrs/binkr)](https://docs.rs/binkr)
[![downloads](https://img.shields.io/crates/d/binkr)](https://crates.io/crates/binkr)
[![licence](https://img.shields.io/badge/licence-GPL--3.0--only-blue)](https://github.com/fxd0h/binkr/blob/main/LICENSE)
[![rust](https://img.shields.io/badge/rust-%E2%89%A5%201.88-orange)](https://github.com/fxd0h/binkr/blob/main/Cargo.toml)
![platform](https://img.shields.io/badge/macOS-Apple%20Silicon-black?logo=apple)
![API](https://img.shields.io/badge/API-Rust%20%7C%20C-informational)

Decoder for Bink 2 video and Bink Audio on Apple Silicon Macs. It is a library in Rust with a Rust and a C API, uses NEON, has no
dependencies outside this repository, and can put its pictures straight into Metal buffers that the GPU reads without a copy.

This project is not affiliated with Epic Games or RAD.

## What it does

- Video: planes of 8 bits (luma, two chroma planes of half size, optional alpha and HDR planes), without a copy.
- Sound: interleaved 16-bit samples, any number of tracks.
- Two frames in flight, seeking, looping, files from disk or from memory.
- Decoding straight into Metal buffers of your own, so that your textures show the pictures without a copy.
- Pictures into planes of your own, files through your own read functions, and the sound apart from the picture.
- Subtitles from an SRT file: the text for a time, and the time of the next change.
- A Metal 4 shader that turns the planes into RGB, for your own render or compute pass.

<img src="https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/architecture.svg" alt="From a file through the reader and one of four modes to planes and sound samples" width="100%">

[docs/architecture.md](https://github.com/fxd0h/binkr/blob/main/docs/architecture.md) goes through this picture part by part.

### Four modes

The mode can change between any two frames, and the pictures are the same in all of them.

| mode | what happens |
|---|---|
| `Cpu` (default) | everything on one CPU core; the GPU stays free |
| `Metal4` | the CPU reads the bits (up to three threads), the GPU draws all planes |
| `Hybrid` | luma, alpha and HDR on the GPU, chroma on the CPU at the same time |
| `Adaptive` | light frames as `Cpu`; key frames, and packets over 17,000 bytes, as `Metal4` |

<img src="https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/pipeline.svg" alt="Schedule of two frames in flight, and the work of CPU and GPU in each mode" width="100%">

Mean times of a frame in ms, over 43 real files (18,284 frames, most of them 1920x1080) on an M5 Pro with nothing else running:

| mode | CPU time, all threads | to the finished picture, one frame in flight | for each frame, two in flight |
|---|---|---|---|
| `Cpu` | 0.52 | 0.52 | 0.52 |
| `Metal4` | 0.44 | 0.55 | 0.28 |
| `Hybrid` | 0.71 | 0.55 | 0.36 |

<img src="https://raw.githubusercontent.com/fxd0h/binkr/main/docs/assets/times.svg" alt="The times of the table above as bars" width="100%">

- `Metal4` pays when two frames are in flight, or when CPU time matters more than the GPU's. For one small or light frame at a time `Cpu` is better.
- `Hybrid` costs the most CPU time and is slower than `Metal4` with two frames in flight. It beats `Cpu` only with two frames
  in flight; its one advantage over `Metal4` is that the chroma stays off the GPU.

A frame with very many coefficients is decoded by the CPU in every mode. In all but `Cpu` the planes lie in shared Metal buffers, and a shared event tells a Metal queue when a picture is finished.
`Decoder::backend_in_use()` (C: `binkr_get_backend_in_use()`) says what really decoded the last frame.

### What was tested

| | with real files | only with made-up files |
|---|---|---|
| Revision (4th letter of the file) | `n`, `j` | `f` to `i`, `k`, `m` |
| Slices in a picture | 4 and 8 | 1, 2 and 3 |
| Alpha plane | yes, also constant alpha | |
| HDR plane | | yes; the header fields for it are unconfirmed |
| Header words | revisions `n` and `j` | where the track list starts in the other revisions, and the extra fields for custom colours, are unconfirmed |
| Sound | second coding, stereo, 48 kHz, in files of revision `n` | mono and other rates |

"With real files" means that the decoder crates were compared with the output of an existing decoder. The library around them was
tested with made-up files only. Revision `l` was not tested at all, and other revisions are refused. The first coding of the sound (bit 18 of the
header flags clear) and tracks without the cosine transform give an "unsupported" error; the picture still plays.

Damaged files are tested for safety only: they give an error, or a wrong picture or silence, and no access outside the buffers was
found. What another player would show for them is not known. A picture must be over 16 lines high, and at most 16384 wide and high.

### Speed

Numbers follow.

## Build

macOS on Apple Silicon and Rust 1.88 or later (tested with 1.99). The Metal modes need macOS 26 or later; without it, `open` falls back to
ordinary memory and `set_backend` gives an error.

```bash
cargo build --release
```

This makes `target/release/libbinkr.dylib` for C (header: `include/binkr.h`) and the Rust library.

Try it without any video file:

```bash
cargo run --release --example make_file target/made.bk2
cargo run --release --example decode_cpu target/made.bk2
cargo run --release --example metal4_pipelined target/made.bk2
cargo run --release --example checksum target/made.bk2 hybrid 2

clang -Iinclude examples/c_example.c -Ltarget/release -lbinkr -Wl,-rpath,@executable_path -o target/release/c_example
target/release/c_example target/made.bk2
```

`checksum` prints a hash of every picture; the lines are the same in all modes. The made-up file holds random blocks and noise. It exercises the decoder and shows nothing.

## Use

### Rust

```bash
cargo add binkr
```

```rust,no_run
use binkr::{BackendMode, Decoder, OpenConfig};

fn main() -> Result<(), binkr::BinkrError> {
    let config = OpenConfig { backend: BackendMode::Hybrid, ..Default::default() };
    let mut decoder = Decoder::open("video.bk2", config)?;
    let mut pcm = vec![0i16; 72960];

    // Two frames in flight.
    let mut shown = decoder.submit_next_frame()?;
    for _ in 1..decoder.info().frame_count {
        if decoder.info().audio_track_count > 0 {
            let _bytes = decoder.decode_audio_track(0, &mut pcm)?;
        }
        let next = decoder.submit_next_frame()?;
        let frame = decoder.acquire_frame(shown, true)?;
        let _luma: &[u8] = frame.y.data;
        let _for_shaders: u64 = frame.y.gpu_address;
        shown = next;
    }
    Ok(())
}
```

### C

```c
#include "binkr.h"

BinkrOpenConfig cfg = { .backend = BINKR_BACKEND_HYBRID };
BinkrDecoder* dec = NULL;
if (binkr_open_file("video.bk2", &cfg, &dec) == BINKR_OK) {
    BinkrFrame frame;
    while (binkr_decode_next_frame(dec, &frame) == BINKR_OK) {
        /* frame.y.data, frame.y.mtl_buffer, frame.shared_event, frame.fence_value */
    }
    binkr_close(dec);
}
```

All functions are in [docs/c-api.md](https://github.com/fxd0h/binkr/blob/main/docs/c-api.md).

### Good to know

- When a frame cannot be decoded, the position stays. `seek_frame` to the next one skips it.
- After `seek_frame` to a frame that is no key frame, pictures are wrong until the next key frame.
- Ask for the sound of every frame, once. The end of a packet is faded into the next, and the sound runs ahead of the picture.
- A decoder can move to another thread. Different decoders can work at the same time.
- `copy_frame` and `decode_next_frame_into` write your planes one after the other, row by row. Give them to a GPU or another thread only after the
  call has returned: whoever reads earlier gets rows of two pictures, or new brightness with old colour, seen as magenta or green bands.
  And keep more than one set of planes, so that the next picture does not go into a set that a GPU still reads:

```rust,ignore
let set = &mut sets[n % sets.len()];
set.wait_until_unused();                        // your fence: the GPU has finished the picture that lay here
decoder.decode_next_frame_into(&mut set.planes())?;
upload(set);                                    // from here on it may be read
```

`BackendMode::from_env()` reads these variables, if a program calls it:

| variable | values |
|---|---|
| `BINKR_BACKEND` | `cpu`, `neon`, `metal4`, `gpu`, `metal`, `hybrid`, `adaptive`, `auto` |
| `BINKR_HYBRID` | `1`, `true`, `yes`, `on` |
| `BINKR_USE_METAL4` | `1`, `true`, `yes`, `on` |

## Parts

| part | what it is |
|---|---|
| `src/`, `include/` | container, Rust and C API, Metal 4 bridge, colour shader, subtitles |
| `crates/bink-core` | video decoder; its design is in [DESIGN.md](https://github.com/fxd0h/binkr/blob/main/crates/bink-core/DESIGN.md) |
| `crates/bink-audio` | sound decoder, with its own cosine transform |
| `crates/bink-gpu` | the GPU part of the video decoder: reads a packet into records and gives the steps, with the Metal kernels |
| `crates/gpu-plan` | the border between the format and Metal: kernels, buffers and steps as plain data |

`./check.sh` runs the format check, clippy, all tests and the examples; `./check.sh --gpu` adds a test of the Metal bridge alone.
On a Mac without Metal 4 set `BINKR_TEST_NO_METAL=1`; the tests of the shared buffers are then left out.
The tests make their own files and compare with a second, slow decoder in each crate.

## How it was made

The interface, the Metal bridge and the tools were written with Gemini from the owner's prompts. An earlier video core and audio decoder were
taken out completely. The present ones were written anew with Claude, an AI model, from a written description of the format.

That description was made from public documentation (the pages "Bink Video 2", "Bink Audio" and "Bink Container" of
wiki.multimedia.cx) and from examining an existing decoder: its compiled code in converted form was read, and its output was compared. For
the sound, three format facts were first known from FFmpeg's published decoder and then confirmed that way. No source code of others was
copied. The sessions that wrote the two decoders worked from the description and did not open another decoder's source or
disassembly; the video core also builds on an earlier kernel library of the author. Numbers in the comments such as "(04, 4.3)" or "§6" are sections of the description, which is not part of this repository.

The GPU part was written by Claude on top of the new video core.

Claude also joined the parts and wrote the subtitle search, the container checks, the tests and this text.

## Contributing

See [CONTRIBUTING.md](https://github.com/fxd0h/binkr/blob/main/CONTRIBUTING.md). Report a file that crashes binkr [privately](https://github.com/fxd0h/binkr/blob/main/SECURITY.md).

## Licence

GNU General Public License, version 3 only (`GPL-3.0-only`), for all parts. See [LICENSE](https://github.com/fxd0h/binkr/blob/main/LICENSE).

Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

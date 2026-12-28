# Changes

## Not released yet

The documentation says when planes that `copy_frame` fills may be read by a GPU, with an example.

## 0.5.0

`Cpu` needs fewer processor cycles for the same pictures: levels and flat blocks are read and added in fewer steps, and the luma filter has
fewer instructions. Measured on an M5 Pro in `Cpu` mode at 30 frames a second, 80 frames of each of four files, five runs in turn with 0.4.0, medians:

| file | instructions | cycles |
|---|---|---|
| 1920x1080, light | -12 % | -7 % |
| 1920x1080, middle | -11 % | -6 % |
| 1920x1080, heavy | -13 % | -4 % |
| 3840x2160 | -9 % | -4 % |

The runs of one file differ by 2 to 20 % in cycles, so some of the ranges overlap. This is no promise of less time: at the pace of a film the system
chooses slower cores and a lower clock when there is less to do, and the milliseconds stayed about the same.

New: the example `cost` prints CPU time, instructions, cycles and GPU time of a frame, as fast as it goes or at a given number of frames a second.
Nothing changes in the Rust and C APIs.

## 0.4.0

`set_pictures` decodes into 2 to 8 pictures in Metal buffers of the caller, in every mode, so that textures over them need no copy.
`submit_next_frame_to` chooses the picture, `picture_layout` tells the size a plane needs, and `is_finished` looks at a picture without waiting.

## 0.3.1

Only the pages of the four parts: banner, what each part is for, and the way to `binkr`.

## 0.3.0

The first version on crates.io. The parts are packages of their own there (`binkr-core`, `binkr-audio`, `binkr-gpu`, `binkr-gpu-plan`); programs need only `binkr`.

For programs that bring their own memory and files: `copy_frame` and `decode_next_frame_into` put pictures into planes of the caller,
`from_reader` reads through a trait (in C through three functions), `from_memory` uses a file in memory in place, and `file_length` tells its
length from the first bytes. `decode_sound` with `separate_sound` gives the sound apart from the picture. `times` tells the
CPU time of helper threads and the GPU time. Also key-frame questions, colour factors and
`leave_out_alpha`. `OpenConfig` has two new fields, so write `..Default::default()` in it. In C the two spare bytes of `BinkrOpenConfig` have become `separate_sound` and `leave_out_alpha`.

## 0.2.0

The video core and the audio decoder were written anew, for the CPU and for Metal 4. The Rust and C APIs keep their names. New:
`backend_in_use`, subtitles from SRT files, the example `checksum`, and tests that need no video file. Tickets of overwritten pictures are
now refused. The first Bink Audio coding is not supported.

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

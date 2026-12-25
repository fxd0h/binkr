# How binkr is built

![From a file through the reader and one of four modes to planes and sound samples](assets/architecture.svg)

**Reader** (`src/io.rs`, `src/api.rs`). The bytes come from a file, one packet a frame, or from memory. The header and the frame table
are checked when the video is opened. Each packet starts with the sound of every track; what is left is the picture.

**Video.** `bink-core` decodes a whole frame on one CPU core. For the GPU, `bink-gpu` reads the packet into records and answers with a list
of compute steps. That list is plain data (`gpu-plan`). The bridge in `src/metal4` carries it out on a Metal 4 queue and knows nothing
about the format, just as `bink-gpu` holds no Metal object. All modes leave the same samples and share one count of pictures, which is
why the mode can change between any two frames.

**Pictures.** There are two, used in turn, and each new frame is predicted from the other one. In `Cpu` they start in ordinary memory.
The first GPU mode moves them into shared Metal buffers, and they stay there. `PlaneView` hands out the address and the Metal buffer of a
plane; nothing is copied.

**Sound** (`bink-audio`) runs on the CPU when you ask for a track, apart from the picture.

## Two frames in flight

![Schedule of two frames in flight, and the work of CPU and GPU in each mode](assets/pipeline.svg)

`submit_next_frame` returns once the GPU has its work, so the CPU can read the next packet while the GPU draws. Each of the two
submissions has its own command allocator and its own record buffers. A barrier on the queue keeps the second draw behind the first.
When a picture is finished, a shared event reaches the value in its ticket: `acquire_frame` waits for that value, or gives it to you so that
your own Metal queue can wait. The third frame overwrites the first picture, and an old ticket is then refused.

`Hybrid` has one more wait. If the frame before was drawn by `Metal4`, the CPU waits for it before it touches the chroma.

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

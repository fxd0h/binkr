# C API Reference (`include/binkr.h`)

## Lifecycle

```c
int32_t binkr_open_file(const char* path, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
int32_t binkr_open_memory(const uint8_t* data, size_t len, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
int32_t binkr_open_memory_in_place(const uint8_t* data, size_t len, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
int32_t binkr_open_reader(const BinkrReader* reader, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
uint64_t binkr_file_length(const uint8_t* first, size_t len);
void    binkr_close(BinkrDecoder* handle);
```

Passing `NULL` for `cfg` selects `BINKR_BACKEND_CPU` with all other fields 0.

- `binkr_open_memory` copies the bytes. `binkr_open_memory_in_place` does not: they must stay unchanged until `binkr_close`. With `len = 0` the length comes from the header.
- `binkr_open_reader` reads through three functions of yours, for a file inside an archive. `read` may give fewer bytes than asked for; 0 is the end. `close` is called once, also when the opening fails, but not after `BINKR_ERR_INVALID_ARG`.
- `separate_sound = 1`: the sound comes from `binkr_decode_sound`, and the picture can seek and loop without disturbing it.
- `leave_out_alpha = 1`: the alpha plane is not offered. It is still decoded.

## Stream Info & Backend Control

```c
int32_t  binkr_get_info(BinkrDecoder* handle, BinkrVideoInfo* out_info);
int32_t  binkr_set_backend(BinkrDecoder* handle, uint32_t backend);
uint32_t binkr_get_backend(BinkrDecoder* handle);
uint32_t binkr_get_backend_in_use(BinkrDecoder* handle);
```

`binkr_get_backend` gives the mode that was chosen, `binkr_get_backend_in_use` what decoded the frame submitted last: `CPU`, `METAL4`
or `HYBRID`. They differ for the light frames of `ADAPTIVE`, and where there is no Metal 4.

| Constant | Value | Behavior |
|---|---:|---|
| `BINKR_BACKEND_CPU` | `0` | CPU, pictures in ordinary memory |
| `BINKR_BACKEND_METAL4` | `1` | the CPU reads the bits, the GPU draws all planes |
| `BINKR_BACKEND_HYBRID` | `2` | luma, alpha and HDR on the GPU, chroma on the CPU at the same time |
| `BINKR_BACKEND_ADAPTIVE` | `3` | light frames on the CPU, key frames and heavy frames as `METAL4` |

The first change away from `CPU` moves the pictures into the shared buffers, where they stay. Pointers taken before are no longer good.

## Frame Decoding

### Two frames in flight

```c
int32_t binkr_submit_next_frame(BinkrDecoder* handle, BinkrTicket* out_ticket);
int32_t binkr_acquire_frame(BinkrDecoder* handle, const BinkrTicket* ticket, uint8_t wait_cpu, BinkrFrame* out_frame);
```

- Set `wait_cpu = 1` before reading `frame.{y,cr,cb}.data` from the CPU.
- Set `wait_cpu = 0` to let a Metal queue wait: pass `frame.shared_event` (`id<MTLSharedEvent>`) and `frame.fence_value` to your Metal 4 queue via `waitForEvent`. Without Metal buffers `frame.has_gpu_sync` is 0 and the event is `NULL`.
- A ticket is good until two more frames were submitted; after that `binkr_acquire_frame` gives `BINKR_ERR_DECODE`.
- When a frame cannot be decoded the position stays. `binkr_seek_frame` to the next one skips it.

### Planes of the caller

```c
int32_t binkr_copy_frame(BinkrDecoder* handle, const BinkrTicket* ticket, const BinkrOutPlane* planes);
```

`planes` are five: luma, Cr, Cb, alpha, HDR; `data = NULL` leaves one out. Each gets the whole drawn size (`buf_width` x `buf_height`, chroma half of both), with the pitch you say. The decoder predicts from pictures of its own, so your memory can change with every frame and can be freed when the call returns. A plane that is too small gives `BINKR_ERR_INVALID_ARG`, and nothing is written. The planes are written one after the
other, row by row: do not let a GPU or another thread read them before the call returns.

### Metal buffers of the caller

```c
uint8_t binkr_picture_layout(BinkrDecoder* handle, uint32_t plane, size_t* out_columns, size_t* out_rows);
int32_t binkr_set_pictures(BinkrDecoder* handle, void* const* buffers, size_t count, const size_t* pitches);
int32_t binkr_submit_next_frame_to(BinkrDecoder* handle, size_t picture, BinkrTicket* out_ticket);
uint8_t binkr_is_finished(BinkrDecoder* handle, const BinkrTicket* ticket);
```

For a renderer that samples the pictures: make 2 to 8 pictures of shared `MTLBuffer`s, put linear textures over them, and give the buffers to `binkr_set_pictures`. The decoder then writes there in every mode, and nothing is copied. Each frame goes into the picture you name. It must not be the one decoded last, and the GPU must be done with reading it. In the GPU modes a queue of yours waits for `shared_event` and `fence_value` of the frame.

### Key frames and colour

```c
uint8_t  binkr_is_key_frame(BinkrDecoder* handle, uint32_t frame_index);
uint32_t binkr_key_frame_before(BinkrDecoder* handle, uint32_t frame_index);
uint32_t binkr_nearest_key_frame(BinkrDecoder* handle, uint32_t frame_index);
int32_t  binkr_get_colour_factors(BinkrDecoder* handle, BinkrColourFactors* out);
```

These read only the header. `UINT32_MAX` means that there is no key frame. To show frame `n` right, seek to `binkr_key_frame_before(n)` and decode up to `n`. The colour factors are those of BT.601, for limited or full range as the file says; files that bring their own numbers get the same ones.

### Synchronous Convenience

```c
int32_t binkr_decode_next_frame(BinkrDecoder* handle, BinkrFrame* out_frame);
int32_t binkr_seek_frame(BinkrDecoder* handle, uint32_t frame_index);
```

## Audio

```c
uint32_t  binkr_audio_track_count(BinkrDecoder* handle);
int32_t   binkr_audio_track_info(BinkrDecoder* handle, uint32_t track_index, BinkrAudioTrackInfo* out_info);
ptrdiff_t binkr_decode_audio(BinkrDecoder* handle, uint32_t track_index, int16_t* out_pcm, size_t max_samples);
```

`binkr_decode_audio` decodes the embedded audio packet for the most recently submitted frame into interleaved signed 16-bit PCM samples. On success it returns the number of **bytes** written; on error it returns a negative `BINKR_ERR_*` code. Call it once for every frame: the end of a packet is faded into the next. The first packet of a file is long; 72,960 samples were the most in the files known. Samples without room are lost. Tracks in the first Bink Audio coding give `BINKR_ERR_UNSUPPORTED`.

### Sound apart from the picture

```c
ptrdiff_t binkr_sound_samples(BinkrDecoder* handle, uint32_t frame_index, uint32_t track_index);
ptrdiff_t binkr_decode_sound(BinkrDecoder* handle, uint32_t frame_index, uint32_t track_index, int16_t* out_pcm, size_t max_samples);
void      binkr_restart_sound(BinkrDecoder* handle);
```

With `separate_sound` the sound has a position of its own. Ask for the frames in order, each once. `binkr_restart_sound` comes before a jump. `binkr_sound_samples` gives the room needed in samples, `binkr_decode_sound` the bytes written.

## Times

```c
void binkr_count_times(uint8_t on);
void binkr_get_times(BinkrTimes* out);
```

For comparing the modes: sums over all decoders in nanoseconds, of the CPU time of the library's own threads and of the time the GPU worked. The CPU time of the calling thread is not in them. A GPU report arrives a little after its picture.

## Embedded YCbCr Shader

```c
const char* binkr_ycbcr_metal4_shader(size_t* out_len);
```

Returns a static pointer to the MSL 4.0 YCbCr sampling shader (not null-terminated; length is written to `*out_len`).

## Error Codes

| Constant | Value | Meaning |
|---|---:|---|
| `BINKR_OK` | `0` | Success |
| `BINKR_ERR_IO` | `-1` | File read/open error |
| `BINKR_ERR_INVALID_HEADER` | `-2` | Invalid or truncated container header |
| `BINKR_ERR_UNSUPPORTED` | `-3` | Unsupported revision, size or sound coding |
| `BINKR_ERR_DECODE` | `-4` | Frame or sound could not be decoded, or the ticket is too old |
| `BINKR_ERR_INVALID_TRACK` | `-5` | Audio track index out of range |
| `BINKR_ERR_EOF` | `-6` | End of stream |
| `BINKR_ERR_METAL_UNAVAILABLE` | `-7` | Metal 4 device/API unavailable |
| `BINKR_ERR_INVALID_ARG` | `-8` | Null pointer or invalid argument |

<!-- SPDX-License-Identifier: GPL-3.0-only
     Copyright (C) 2026 fxd0h <weimaraner@gmail.com> -->

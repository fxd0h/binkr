# C API Reference (`include/binkr.h`)

## Lifecycle

```c
int32_t binkr_open_file(const char* path, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
int32_t binkr_open_memory(const uint8_t* data, size_t len, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
void    binkr_close(BinkrDecoder* handle);
```

Passing `NULL` for `cfg` selects `BINKR_BACKEND_CPU` with `preload_all = 0` and `looping = 0`.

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
| `BINKR_BACKEND_ADAPTIVE` | `3` | light frames on the CPU, key frames and heavy frames as `HYBRID` |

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

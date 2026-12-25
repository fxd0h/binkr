#ifndef BINKR_H
#define BINKR_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct BinkrDecoder BinkrDecoder;

/* Backend selection modes (can be switched between any two frames). The pictures are the same in all.
   binkr_get_backend_in_use() tells what decoded the frame submitted last. */
enum {
    BINKR_BACKEND_CPU      = 0, /* CPU only (default) */
    BINKR_BACKEND_METAL4   = 1, /* all planes on the GPU */
    BINKR_BACKEND_HYBRID   = 2, /* luma, alpha and HDR on the GPU, chroma on the CPU */
    BINKR_BACKEND_ADAPTIVE = 3, /* light frames on the CPU, key and heavy frames as hybrid */
};

/* Error codes */
enum {
    BINKR_OK                    =  0,
    BINKR_ERR_IO                = -1,
    BINKR_ERR_INVALID_HEADER    = -2,
    BINKR_ERR_UNSUPPORTED       = -3,
    BINKR_ERR_DECODE            = -4,
    BINKR_ERR_INVALID_TRACK     = -5,
    BINKR_ERR_EOF               = -6,
    BINKR_ERR_METAL_UNAVAILABLE = -7,
    BINKR_ERR_INVALID_ARG       = -8,
};

typedef struct BinkrOpenConfig {
    uint32_t backend;
    uint8_t  preload_all;
    uint8_t  looping;
    uint8_t  pad0;
    uint8_t  pad1;
} BinkrOpenConfig;

typedef struct BinkrVideoInfo {
    uint32_t width;
    uint32_t height;
    uint32_t buf_width;
    uint32_t buf_height;
    uint32_t fps_num;
    uint32_t fps_den;
    uint32_t frame_count;
    uint8_t  has_alpha;
    uint8_t  has_hdr;
    uint32_t audio_track_count;
    float    max_hdr_nits;
    float    hdr_exposure;
} BinkrVideoInfo;

typedef struct BinkrAudioTrackInfo {
    uint32_t id;
    uint32_t sample_rate;
    uint16_t channels;
    uint8_t  is_bink_audio2;
    uint32_t max_packet_bytes;
} BinkrAudioTrackInfo;

typedef struct BinkrPlane {
    const uint8_t* data;
    uint32_t       width;
    uint32_t       height;
    size_t         pitch;
    void*          mtl_buffer;  /* id<MTLBuffer> (StorageModeShared) or NULL */
    uint64_t       gpu_address; /* MTLGPUAddress or 0 */
} BinkrPlane;

typedef struct BinkrFrame {
    uint32_t   frame_index;
    uint8_t    is_keyframe;
    uint8_t    has_alpha;
    uint8_t    has_hdr;
    uint8_t    has_gpu_sync;
    BinkrPlane y;
    BinkrPlane cr;
    BinkrPlane cb;
    BinkrPlane alpha;
    BinkrPlane hdr;
    void*      shared_event; /* id<MTLSharedEvent> or NULL */
    uint64_t   fence_value;  /* the event has this value once the picture is finished */
} BinkrFrame;

typedef struct BinkrTicket {
    size_t   fb_slot;
    uint32_t frame_index;
    uint8_t  is_keyframe;
    uint8_t  has_fence;
    uint8_t  used_gpu;
    uint8_t  pad0;
    uint64_t fence_value;
} BinkrTicket;

int32_t binkr_open_file(const char* path, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
int32_t binkr_open_memory(const uint8_t* data, size_t len, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
void    binkr_close(BinkrDecoder* handle);

int32_t  binkr_get_info(BinkrDecoder* handle, BinkrVideoInfo* out_info);
int32_t  binkr_set_backend(BinkrDecoder* handle, uint32_t backend);
uint32_t binkr_get_backend(BinkrDecoder* handle);        /* the mode that was chosen */
uint32_t binkr_get_backend_in_use(BinkrDecoder* handle); /* what decoded the frame submitted last: CPU, METAL4 or HYBRID */

/* Two frames in flight. A ticket is good until two more frames were submitted. When a frame cannot be decoded the
   position stays; binkr_seek_frame() to the next one skips it. */
int32_t binkr_submit_next_frame(BinkrDecoder* handle, BinkrTicket* out_ticket);
int32_t binkr_acquire_frame(BinkrDecoder* handle, const BinkrTicket* ticket, uint8_t wait_cpu, BinkrFrame* out_frame);

/* Synchronous convenience wrapper */
int32_t binkr_decode_next_frame(BinkrDecoder* handle, BinkrFrame* out_frame);
int32_t binkr_seek_frame(BinkrDecoder* handle, uint32_t frame_index);

/* Audio API. binkr_decode_audio() takes the packet of the frame submitted last and gives the number of bytes written.
   Call it at most once a frame: the end of each packet is faded into the next. */
uint32_t binkr_audio_track_count(BinkrDecoder* handle);
int32_t  binkr_audio_track_info(BinkrDecoder* handle, uint32_t track_index, BinkrAudioTrackInfo* out_info);
ptrdiff_t binkr_decode_audio(BinkrDecoder* handle, uint32_t track_index, int16_t* out_pcm, size_t max_samples);

/* Returns embedded Metal 4 YCbCr sampling shader (MSL source, not null-terminated; length written to *out_len). */
const char* binkr_ycbcr_metal4_shader(size_t* out_len);

#ifdef __cplusplus
}
#endif

#endif /* BINKR_H */

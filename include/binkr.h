// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>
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
    uint8_t  separate_sound;  /* 1 = the sound comes from binkr_decode_sound(); picture seeks and loops leave it alone */
    uint8_t  leave_out_alpha; /* 1 = as if the file had no alpha plane */
} BinkrOpenConfig;

/* Reads the bytes of a file that lies somewhere else. They are called by the thread that uses the decoder. */
typedef struct BinkrReader {
    void*  user;
    size_t (*read)(void* user, uint8_t* to, size_t bytes); /* from the position on; gives the number read, 0 = end */
    void   (*seek)(void* user, uint64_t position);
    void   (*close)(void* user);                           /* once, also when the opening fails; can be NULL */
} BinkrReader;

/* Memory of the caller for one plane. data = NULL: this plane is not wanted. */
typedef struct BinkrOutPlane {
    uint8_t* data;
    size_t   size;  /* bytes that can be written */
    size_t   pitch; /* bytes from row to row */
} BinkrOutPlane;

/* With samples as 0 to 1: rgb = luma * Y + cr * Cr + cb * Cb + add; the first three numbers of each are for red, green, blue. */
typedef struct BinkrColourFactors {
    float cr[4];
    float cb[4];
    float add[4];
    float luma[4];
} BinkrColourFactors;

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
/* Uses the bytes in place; they must stay as they are until binkr_close(). len = 0: the length is taken from the header. */
int32_t binkr_open_memory_in_place(const uint8_t* data, size_t len, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
/* On BINKR_ERR_INVALID_ARG the reader was not taken and is not closed. */
int32_t binkr_open_reader(const BinkrReader* reader, const BinkrOpenConfig* cfg, BinkrDecoder** out_handle);
/* The length of the file by its first 8 bytes, or 0. */
uint64_t binkr_file_length(const uint8_t* first, size_t len);
void    binkr_close(BinkrDecoder* handle);

int32_t  binkr_get_info(BinkrDecoder* handle, BinkrVideoInfo* out_info);
int32_t  binkr_set_backend(BinkrDecoder* handle, uint32_t backend);
uint32_t binkr_get_backend(BinkrDecoder* handle);        /* the mode that was chosen */
uint32_t binkr_get_backend_in_use(BinkrDecoder* handle); /* what decoded the frame submitted last: CPU, METAL4 or HYBRID */

/* Two frames in flight. A ticket is good until two more frames were submitted. When a frame cannot be decoded the
   position stays; binkr_seek_frame() to the next one skips it. */
int32_t binkr_submit_next_frame(BinkrDecoder* handle, BinkrTicket* out_ticket);
int32_t binkr_acquire_frame(BinkrDecoder* handle, const BinkrTicket* ticket, uint8_t wait_cpu, BinkrFrame* out_frame);

/* Copies a picture into five planes of the caller (luma, Cr, Cb, alpha, HDR), buf_width x buf_height, chroma half of both.
   Waits for the GPU. Nothing keeps the addresses afterwards. The planes are written one after the other, row by row: a GPU or another
   thread must not read them before the call returns, or it gets rows of two pictures and the colour of the one before. */
int32_t binkr_copy_frame(BinkrDecoder* handle, const BinkrTicket* ticket, const BinkrOutPlane* planes);

/* Decoding into Metal buffers of the caller, so that textures over them show the pictures without a copy.
   binkr_picture_layout() gives the least bytes a row and rows of a plane; 0 = this plane is not decoded.
   binkr_set_pictures() takes count (2 to 8) x 5 id<MTLBuffer> with shared storage, by picture in the order luma, Cr, Cb, alpha, HDR
   (NULL for planes that are not decoded), and five pitches, each a multiple of 64. The last picture is copied into picture 0. Nobody
   may read a picture while it is written. binkr_submit_next_frame_to() chooses the picture; the one decoded last is refused.
   binkr_is_finished() looks without waiting. */
uint8_t binkr_picture_layout(BinkrDecoder* handle, uint32_t plane, size_t* out_columns, size_t* out_rows);
int32_t binkr_set_pictures(BinkrDecoder* handle, void* const* buffers, size_t count, const size_t* pitches);
int32_t binkr_submit_next_frame_to(BinkrDecoder* handle, size_t picture, BinkrTicket* out_ticket);
uint8_t binkr_is_finished(BinkrDecoder* handle, const BinkrTicket* ticket);

/* Key frames, without decoding. UINT32_MAX = none. Of two at the same distance the earlier one is the nearest. */
uint8_t  binkr_is_key_frame(BinkrDecoder* handle, uint32_t frame_index);
uint32_t binkr_key_frame_before(BinkrDecoder* handle, uint32_t frame_index);
uint32_t binkr_nearest_key_frame(BinkrDecoder* handle, uint32_t frame_index);
int32_t  binkr_get_colour_factors(BinkrDecoder* handle, BinkrColourFactors* out);

/* Synchronous convenience wrapper */
int32_t binkr_decode_next_frame(BinkrDecoder* handle, BinkrFrame* out_frame);
int32_t binkr_seek_frame(BinkrDecoder* handle, uint32_t frame_index);

/* Audio API. binkr_decode_audio() takes the packet of the frame submitted last and gives the number of bytes written.
   Call it at most once a frame: the end of each packet is faded into the next. */
uint32_t binkr_audio_track_count(BinkrDecoder* handle);
int32_t  binkr_audio_track_info(BinkrDecoder* handle, uint32_t track_index, BinkrAudioTrackInfo* out_info);
ptrdiff_t binkr_decode_audio(BinkrDecoder* handle, uint32_t track_index, int16_t* out_pcm, size_t max_samples);

/* The sound of any frame without its picture; meant for separate_sound. Ask for the frames in order, each once, and call
   binkr_restart_sound() before going to another place. binkr_sound_samples() says how much room is needed (all channels). */
ptrdiff_t binkr_sound_samples(BinkrDecoder* handle, uint32_t frame_index, uint32_t track_index);
ptrdiff_t binkr_decode_sound(BinkrDecoder* handle, uint32_t frame_index, uint32_t track_index, int16_t* out_pcm, size_t max_samples);
void      binkr_restart_sound(BinkrDecoder* handle);

/* Nanoseconds of all decoders since the start of the program, counted only while binkr_count_times(1) is on:
   CPU time of the library's own threads (not of the calling one), and time the GPU worked. */
typedef struct BinkrTimes {
    uint64_t helpers;
    uint64_t gpu;
} BinkrTimes;
void binkr_count_times(uint8_t on);
void binkr_get_times(BinkrTimes* out);

/* Returns embedded Metal 4 YCbCr sampling shader (MSL source, not null-terminated; length written to *out_len). */
const char* binkr_ycbcr_metal4_shader(size_t* out_len);

#ifdef __cplusplus
}
#endif

#endif /* BINKR_H */

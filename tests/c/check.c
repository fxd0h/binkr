// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>
/* Walks through a file with every function of the C API and prints what the Rust side compares. */
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>

#include "binkr.h"

#define NEED(x) do { if (!(x)) { fprintf(stderr, "line %d: %s\n", __LINE__, #x); return 1; } } while (0)

static uint64_t hash(uint64_t h, const BinkrPlane* p) {
    for (uint32_t y = 0; p->data && y < p->height; y++)
        for (uint32_t x = 0; x < p->width; x++)
            h = (h ^ p->data[y * p->pitch + x]) * 0x100000001b3ull;
    return h;
}

static size_t read_file(void* user, uint8_t* to, size_t bytes) { return fread(to, 1, bytes, *(FILE**)user); }
static void seek_file(void* user, uint64_t position) { fseek(*(FILE**)user, (long)position, SEEK_SET); }
static void close_file(void* user) { fclose(*(FILE**)user); *(FILE**)user = NULL; }

/* The functions for memory and files of the caller, against the ones above. */
static int check_library(const char* path) {
    FILE* file = fopen(path, "rb");
    NEED(file);
    NEED(fseek(file, 0, SEEK_END) == 0);
    size_t size = (size_t)ftell(file);
    rewind(file);
    uint8_t* bytes = malloc(size);
    NEED(bytes && fread(bytes, 1, size, file) == size);
    NEED(binkr_file_length(bytes, 8) == size && binkr_file_length(bytes, 7) == 0);

    BinkrTimes times = { 1, 1 };
    binkr_get_times(&times);
    NEED(times.helpers == 0 && times.gpu == 0);
    BinkrOpenConfig cfg = { .separate_sound = 1 };
    BinkrReader reader = { &file, read_file, seek_file, close_file };
    BinkrReader none = { &file, NULL, seek_file, close_file };
    BinkrDecoder *a = NULL, *b = NULL;
    NEED(binkr_open_reader(&none, &cfg, &a) == BINKR_ERR_INVALID_ARG && file);
    NEED(binkr_open_reader(&reader, &cfg, &a) == BINKR_OK);
    NEED(binkr_open_memory_in_place(bytes, 0, &cfg, &b) == BINKR_OK);
    BinkrVideoInfo info;
    NEED(binkr_get_info(a, &info) == BINKR_OK && info.has_alpha);
    BinkrColourFactors colour;
    NEED(binkr_get_colour_factors(a, &colour) == BINKR_OK && colour.add[3] == 1 && colour.luma[0] > 1.16f);
    NEED(binkr_is_key_frame(a, 4) == 1 && binkr_is_key_frame(a, 5) == 0);
    NEED(binkr_key_frame_before(a, 7) == 4 && binkr_nearest_key_frame(a, 7) == 8 && binkr_nearest_key_frame(a, 2) == 0);
    size_t columns = 0, rows = 0, pitches[5] = { 0 };
    void* no_buffers[10] = { NULL };
    NEED(binkr_picture_layout(a, 0, &columns, &rows) == 1 && columns == info.buf_width && rows >= info.buf_height);
    NEED(binkr_picture_layout(a, 4, &columns, &rows) == 0 && binkr_picture_layout(a, 9, &columns, &rows) == 0);
    NEED(binkr_set_pictures(a, no_buffers, 2, pitches) == BINKR_ERR_INVALID_ARG);
    for (uint32_t i = 0; i < info.frame_count; i++) {
        BinkrTicket ticket;
        BinkrFrame frame;
        NEED(binkr_submit_next_frame_to(a, 1 - i % 2, &ticket) == BINKR_OK && binkr_decode_next_frame(b, &frame) == BINKR_OK);
        NEED(ticket.fb_slot == 1 - i % 2 && binkr_is_finished(a, &ticket) == 1);
        NEED(binkr_submit_next_frame_to(a, ticket.fb_slot, &ticket) == BINKR_ERR_INVALID_ARG);
        const BinkrPlane* want[5] = { &frame.y, &frame.cr, &frame.cb, &frame.alpha, &frame.hdr };
        BinkrOutPlane mine[5] = { { 0 } };
        for (int p = 0; p < 4; p++) {
            uint32_t half = p == 1 || p == 2;
            mine[p].pitch = (info.buf_width >> half) + 13;
            mine[p].size = mine[p].pitch * (info.buf_height >> half);
            NEED((mine[p].data = malloc(mine[p].size)));
        }
        mine[0].size /= 2;
        NEED(binkr_copy_frame(a, &ticket, mine) == BINKR_ERR_INVALID_ARG);
        mine[0].size *= 2;
        NEED(binkr_copy_frame(a, &ticket, mine) == BINKR_OK);
        for (int p = 0; p < 4; p++) {
            BinkrPlane got = { mine[p].data, want[p]->width, want[p]->height, mine[p].pitch, NULL, 0 };
            NEED(hash(1, &got) == hash(1, want[p]));
            free(mine[p].data);
        }
        ptrdiff_t n = binkr_sound_samples(a, i, 1);
        int16_t *x = calloc((size_t)n + 1, 2), *y = calloc((size_t)n + 1, 2);
        NEED(n >= 0 && x && y && binkr_decode_sound(a, i, 1, x, (size_t)n) == 2 * n && binkr_decode_audio(b, 1, y, (size_t)n) == 2 * n);
        for (ptrdiff_t s = 0; s < n; s++) NEED(x[s] == y[s]);
        free(x);
        free(y);
    }
    binkr_restart_sound(a);
    binkr_close(b);
    NEED(file);
    binkr_close(a);
    NEED(!file);
    free(bytes);
    return 0;
}

int main(int argc, char** argv) {
    NEED(argc == 3);
    BinkrOpenConfig cfg = { .backend = (uint32_t)atoi(argv[2]) };
    BinkrDecoder* d = NULL;
    BinkrTicket ticket;
    BinkrFrame frame;
    BinkrVideoInfo info;
    BinkrAudioTrackInfo track;

    NEED(binkr_open_file("/nowhere/at/all", NULL, &d) == BINKR_ERR_IO);
    NEED(binkr_open_file(NULL, NULL, &d) == BINKR_ERR_INVALID_ARG);
    NEED(binkr_open_memory((const uint8_t*)"KB2n", 4, NULL, &d) == BINKR_ERR_INVALID_HEADER);
    NEED(binkr_submit_next_frame(NULL, &ticket) == BINKR_ERR_INVALID_ARG);
    binkr_close(NULL);

    NEED(binkr_open_file(argv[1], &cfg, &d) == BINKR_OK && d);
    NEED(binkr_get_backend(d) == cfg.backend);
    NEED(binkr_get_backend_in_use(d) == BINKR_BACKEND_CPU); /* no frame yet */
    NEED(binkr_set_backend(d, 9) == BINKR_ERR_INVALID_ARG);
    NEED(binkr_get_info(d, &info) == BINKR_OK);
    NEED(binkr_audio_track_count(d) == info.audio_track_count);
    NEED(binkr_audio_track_info(d, 99, &track) == BINKR_ERR_INVALID_TRACK);

    size_t room = 1 << 17;
    int16_t* pcm = malloc(room * sizeof *pcm);
    NEED(pcm);
    uint64_t h = 0xcbf29ce484222325ull;
    long long sound = 0;
    for (uint32_t i = 0; i < info.frame_count; i++) {
        if (i % 2) {
            NEED(binkr_decode_next_frame(d, &frame) == BINKR_OK);
        } else {
            NEED(binkr_submit_next_frame(d, &ticket) == BINKR_OK);
            NEED(binkr_acquire_frame(d, &ticket, 1, &frame) == BINKR_OK);
            NEED(ticket.used_gpu == (binkr_get_backend_in_use(d) != BINKR_BACKEND_CPU) && ticket.has_fence == (cfg.backend != 0) && ticket.fence_value == frame.fence_value);
        }
        NEED(frame.frame_index == i && frame.has_gpu_sync == (cfg.backend != 0));
        NEED((frame.y.mtl_buffer != NULL) == (cfg.backend != 0) && (frame.shared_event != NULL) == (cfg.backend != 0));
        h = hash(hash(hash(hash(hash(h, &frame.y), &frame.cr), &frame.cb), &frame.alpha), &frame.hdr);
        for (uint32_t t = 0; t < info.audio_track_count; t++) {
            ptrdiff_t n = binkr_decode_audio(d, t, pcm, room);
            NEED(n >= 0);
            sound += n;
        }
    }
    NEED(binkr_decode_next_frame(d, &frame) == BINKR_ERR_EOF);
    NEED(binkr_seek_frame(d, info.frame_count) == BINKR_ERR_EOF);
    NEED(binkr_seek_frame(d, 0) == BINKR_OK && binkr_decode_next_frame(d, &frame) == BINKR_OK && frame.is_keyframe);
    ticket.fb_slot = 1000;
    NEED(binkr_acquire_frame(d, &ticket, 1, &frame) == BINKR_ERR_DECODE);
    size_t shader = 0;
    NEED(binkr_ycbcr_metal4_shader(&shader) && shader > 1000);
    binkr_close(d);
    free(pcm);
    NEED(check_library(argv[1]) == 0);

    printf("%ux%u %u %u %u/%u %llx %lld\n", info.width, info.height, info.frame_count, info.audio_track_count, info.fps_num, info.fps_den,
           (unsigned long long)h, sound);
    printf("%zu %zu %zu %zu %zu %zu %zu %zu %zu %zu\n", sizeof(BinkrOpenConfig), sizeof(BinkrVideoInfo), sizeof(BinkrAudioTrackInfo), sizeof(BinkrPlane),
           sizeof(BinkrFrame), sizeof(BinkrTicket), offsetof(BinkrVideoInfo, audio_track_count), offsetof(BinkrVideoInfo, hdr_exposure),
           offsetof(BinkrFrame, fence_value), offsetof(BinkrTicket, fence_value));
    printf("%zu %zu %zu\n", sizeof(BinkrReader), sizeof(BinkrOutPlane), sizeof(BinkrColourFactors));
    return 0;
}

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

    printf("%ux%u %u %u %u/%u %llx %lld\n", info.width, info.height, info.frame_count, info.audio_track_count, info.fps_num, info.fps_den,
           (unsigned long long)h, sound);
    printf("%zu %zu %zu %zu %zu %zu %zu %zu %zu %zu\n", sizeof(BinkrOpenConfig), sizeof(BinkrVideoInfo), sizeof(BinkrAudioTrackInfo), sizeof(BinkrPlane),
           sizeof(BinkrFrame), sizeof(BinkrTicket), offsetof(BinkrVideoInfo, audio_track_count), offsetof(BinkrVideoInfo, hdr_exposure),
           offsetof(BinkrFrame, fence_value), offsetof(BinkrTicket, fence_value));
    return 0;
}

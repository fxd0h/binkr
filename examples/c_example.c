// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>
#include <stdio.h>
#include <stdlib.h>

#include "binkr.h"

int main(int argc, char** argv) {
    if (argc < 2) {
        fprintf(stderr, "usage: c_example <file.bk2>\n");
        return 2;
    }

    BinkrOpenConfig cfg = {
        .backend = BINKR_BACKEND_CPU,
        .preload_all = 0,
        .looping = 0,
        .separate_sound = 0,
        .leave_out_alpha = 0,
    };

    BinkrDecoder* dec = NULL;
    int32_t rc = binkr_open_file(argv[1], &cfg, &dec);
    if (rc != BINKR_OK || !dec) {
        fprintf(stderr, "binkr_open_file failed: %d\n", rc);
        return 1;
    }

    BinkrVideoInfo info;
    binkr_get_info(dec, &info);
    printf("%ux%u @ %u/%u fps (%u frames, %u audio tracks)\n",
           info.width, info.height, info.fps_num, info.fps_den,
           info.frame_count, info.audio_track_count);

    /* Pictures in shared Metal buffers from here on, if there is Metal 4. */
    (void)binkr_set_backend(dec, BINKR_BACKEND_HYBRID);

    size_t shader_len = 0;
    const char* shader_src = binkr_ycbcr_metal4_shader(&shader_len);
    printf("embedded YCbCr Metal 4 shader: %zu bytes (ptr=%p)\n", shader_len, (const void*)shader_src);

    if (info.frame_count > 0) {
        BinkrTicket ticket;
        rc = binkr_submit_next_frame(dec, &ticket);
        if (rc == BINKR_OK) {
            printf("decoded by the %s\n", ticket.used_gpu ? "GPU and the CPU" : "CPU");
            BinkrFrame frame;
            rc = binkr_acquire_frame(dec, &ticket, 1, &frame);
            if (rc == BINKR_OK) {
                printf("frame %u: Y=%ux%u (pitch=%zu) gpu_addr=0x%llx fence=%llu\n",
                       frame.frame_index, frame.y.width, frame.y.height, frame.y.pitch,
                       (unsigned long long)frame.y.gpu_address,
                       (unsigned long long)frame.fence_value);
            }
        }
    }

    binkr_close(dec);
    return 0;
}

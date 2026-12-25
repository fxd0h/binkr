// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

// Bink 2 on the GPU. "(06, 6.3)" names a part and section of the format contract.
//
// The CPU has read the packet. Here are only samples, and the DC values that need them. Every kernel checks list places, macroblock
// numbers and coefficient places against the sizes in `Plane`, and every loop has a limit that is known at compile time.
#include <metal_stdlib>
using namespace metal;

// Blocks a side in a macroblock: 4, or 2 in a chroma plane.
constant uint N [[function_constant(0)]];
// `residual`: the residual is filtered before it is added (06, 6.4).
constant uint FILTER [[function_constant(1)]];

constant uint GROUP = 32;
constant uint MOST_MACROBLOCKS = 1u << 18;
constant ushort INTRA = 0x8000;

// The same struct stands in lib.rs.
struct Plane {
    uint cols, rows, drawn;       // in blocks; rows that are in the packet, rows that are drawn
    uint mb_cols, mbs;
    uint pitch, old_pitch;        // bytes
    uint coefs;                   // words in the coefficient buffer that hold something
    int limit;                    // of the slopes
    uint flags;                   // 1, 2: filter vertical, horizontal edges in the residual; 4: signed limits of positions
    int lim_x, lim_y;             // twice the drawn size of the luma
    uint copies, motions, residuals, intras; // lengths of the lists
    uint marks_down;              // where the marks of the horizontal edges start
    uint value;                   // constant alpha
    uint slices;
    uint spare;
    uint4 slice[8];               // first entry in the list of open DC values, entries, first macroblock row
};
// Each list has room for all macroblocks.
enum List { COPY, MOTION, RESIDUAL, INTRAS, OPEN };
constant uint WANTED = 1u << 31;  // the averages of this macroblock are asked for

struct Block { uint mb, x, y, at; bool inside, wanted; };

// Block `i` of the macroblocks in a list, sixteen or four for each entry.
static Block block_of(constant Plane &p, device const uint *lists, List list, uint count, uint i) {
    Block b;
    uint entry = i / (N * N), k = i % (N * N);
    b.inside = entry < min(count, p.mbs);
    uint v = b.inside ? lists[list * p.mbs + entry] : 0;
    b.wanted = v & WANTED;
    b.mb = v & ~WANTED;
    b.inside = b.inside && b.mb < p.mbs;
    b.x = b.mb % p.mb_cols * N + k % N;
    b.y = b.mb / p.mb_cols * N + k / N;
    b.at = b.y * p.cols + b.x;
    return b;
}
// The word of block (x, y); there is a border of zeros around the plane.
static uint word_at(constant Plane &p, uint x, uint y) { return (y + 1) * (p.cols + 2) + x + 1; }

// Eight samples of a row.
struct Row { short4 a, b; };

static Row load(device const uchar *s) {
    return { short4(uchar4(*(device const packed_uchar4 *)s)), short4(uchar4(*(device const packed_uchar4 *)(s + 4))) };
}
static void store(device uchar *d, Row r) {
    device uint *w = (device uint *)d;
    w[0] = as_type<uint>(uchar4(clamp(r.a, short4(0), short4(255))));
    w[1] = as_type<uint>(uchar4(clamp(r.b, short4(0), short4(255))));
}

// ---- Prediction (04)

static int limited(int v, int lim, bool with_sign) {
    int odd = v & 1, least = (with_sign ? 5 : 4) * odd, room = lim - 32 - 10 * odd;
    if (with_sign) return clamp(v, least, least + room);
    if (uint(v - least) <= uint(room)) return v;
    return uint(v) < uint(least) ? least : room;
}

static short4 six(short4 a, short4 b, short4 c, short4 d, short4 e, short4 f) {
    return (((19 * (c + d)) >> 1) + ((a + f) >> 1) - 2 * (b + e) + 8) >> 4;
}
// Half samples of a row (04, 4.4): from the thirteen samples -2 to 10.
static Row six_across(device const uchar *s) {
    short4 a = short4(uchar4(*(device const packed_uchar4 *)(s - 2)));
    short4 b = short4(uchar4(*(device const packed_uchar4 *)(s + 2)));
    short4 c = short4(uchar4(*(device const packed_uchar4 *)(s + 6)));
    short e = s[10];
    return { six(a, short4(a.yzw, b.x), short4(a.zw, b.xy), short4(a.w, b.xyz), b, short4(b.yzw, c.x)),
             six(b, short4(b.yzw, c.x), short4(b.zw, c.xy), short4(b.w, c.xyz), c, short4(c.yzw, e)) };
}

static void predict_luma(device const uchar *old, int pitch, int2 pos, int2 in_quarter, thread Row *out) {
    device const uchar *s = old + ((pos.y >> 1) + in_quarter.y) * pitch + (pos.x >> 1) + in_quarter.x;
    bool across = pos.x & 1;
    if (!(pos.y & 1)) {
        for (int y = 0; y < 8; y++) out[y] = across ? six_across(s + y * pitch) : load(s + y * pitch);
        return;
    }
    Row t[13];
    for (int y = 0; y < 13; y++) t[y] = across ? six_across(s + (y - 2) * pitch) : load(s + (y - 2) * pitch);
    for (int y = 0; y < 8; y++) {
        out[y].a = six(t[y].a, t[y + 1].a, t[y + 2].a, t[y + 3].a, t[y + 4].a, t[y + 5].a);
        out[y].b = six(t[y].b, t[y + 1].b, t[y + 2].b, t[y + 3].b, t[y + 4].b, t[y + 5].b);
    }
}

static void predict_chroma(device const uchar *old, int pitch, int2 pos, thread Row *out) {
    device const uchar *s = old + (pos.y >> 2) * pitch + (pos.x >> 2);
    short fx = pos.x & 3, fy = pos.y & 3;
    Row before;
    for (int y = 0; y < 9; y++) {
        if (y == 8 && fy == 0) break;
        Row r = load(s + y * pitch), h;
        // The ninth sample is read only when it counts: it may lie outside.
        short next = fx ? short(s[y * pitch + 8]) : short(0);
        h.a = (4 - fx) * r.a + fx * short4(r.a.yzw, r.b.x);
        h.b = (4 - fx) * r.b + fx * short4(r.b.yzw, next);
        if (y > 0) {
            out[y - 1].a = ((4 - fy) * before.a + fy * h.a + 8) >> 4;
            out[y - 1].b = ((4 - fy) * before.b + fy * h.b + 8) >> 4;
        }
        before = h;
    }
    if (fy == 0) {
        out[7].a = (4 * before.a + 8) >> 4;
        out[7].b = (4 * before.b + 8) >> 4;
    }
}

static void predict(constant Plane &p, Block b, device const packed_short2 *vectors, device const uchar *old, thread Row *out) {
    uint half_side = N / 2;
    uint2 in_mb = uint2(b.x % N, b.y % N), quarter = in_mb / half_side;
    int2 corner = int2(uint2(b.mb % p.mb_cols, b.mb / p.mb_cols) * 64 + quarter * 32);
    int2 pos = int2(short2(vectors[4 * b.mb + 2 * quarter.y + quarter.x])) + corner;
    bool with_sign = p.flags & 4;
    pos = int2(limited(pos.x, p.lim_x, with_sign), limited(pos.y, p.lim_y, with_sign));
    if (N == 4) predict_luma(old, p.old_pitch, pos, int2(in_mb % half_side) * 8, out);
    else predict_chroma(old, p.old_pitch, pos, out);
}

// (03, 3.4)
static short average(thread const Row *r) {
    Row m[4];
    for (int i = 0; i < 4; i++) m[i] = { rhadd(r[2 * i].a, r[2 * i + 1].a), rhadd(r[2 * i].b, r[2 * i + 1].b) };
    short4 a = rhadd(rhadd(m[0].a, m[1].a), rhadd(m[2].a, m[3].a)), b = rhadd(rhadd(m[0].b, m[1].b), rhadd(m[2].b, m[3].b));
    short4 s = a + b;
    return s.x + s.y + s.z + s.w;
}

// ---- Transform (05)

// 16 bits that wrap; every shift rounds down.
static short4 add(short4 a, short4 b) { return as_type<short4>(as_type<ushort4>(a) + as_type<ushort4>(b)); }
static short4 sub(short4 a, short4 b) { return as_type<short4>(as_type<ushort4>(a) - as_type<ushort4>(b)); }

static void lines(thread short4 *s) {
    #define A(v) add(v, (v) >> 2)
    #define C(v) sub(sub(v, (v) >> 2), (v) >> 4)
    #define D(v) sub(A(v), (v) >> 4)
    short4 sum = add(s[0], s[4]), dif = sub(s[0], s[4]);
    short4 big = add(A(s[2]), s[6] >> 1), small = sub(s[2] >> 1, A(s[6]));
    short4 e0 = add(sum, big), e1 = add(dif, small), e2 = sub(dif, small), e3 = sub(sum, big);
    short4 p = add(s[3], s[5]), t = sub(s[3], s[5]);
    short4 m = add(s[1], p), j = sub(s[1], p), n = add(t, s[7]), r = sub(t, s[7]);
    short4 o0 = add(D(m), n >> 2), o1 = add(j, C(r)), o2 = sub(C(j), r), o3 = sub(m >> 2, D(n));
    s[0] = add(e0, o0); s[1] = add(e1, o1); s[2] = add(e2, o2); s[3] = add(e3, o3);
    s[4] = sub(e3, o3); s[5] = sub(e2, o2); s[6] = sub(e1, o1); s[7] = sub(e0, o0);
}

// The samples of a block with levels; `first` = coefficient 0.
static void transform(device const uint *coefs, uint words, uint index, short first, thread Row *out) {
    // c[h][v]: horizontal frequency h, vertical frequency v
    short c[64] = {};
    c[0] = first;
    uint from = index >> 6, count = index & 63;
    for (uint i = 0; i < 63; i++) {
        if (i >= count || from + i >= words) break;
        uint w = coefs[from + i], place = w >> 16 & 63;
        // Place 0 is the DC and never sent.
        if (place != 0) c[place] = short(w & 0xffff);
    }
    short4 low[8], high[8];
    for (int h = 0; h < 8; h++) {
        low[h] = short4(c[8 * h], c[8 * h + 1], c[8 * h + 2], c[8 * h + 3]);
        high[h] = short4(c[8 * h + 4], c[8 * h + 5], c[8 * h + 6], c[8 * h + 7]);
    }
    lines(low);
    lines(high);
    // Now low[x][v]; turned round, so that a vector runs along x.
    short4 left[8], right[8];
    for (int v = 0; v < 4; v++) {
        left[v] = short4(low[0][v], low[1][v], low[2][v], low[3][v]);
        right[v] = short4(low[4][v], low[5][v], low[6][v], low[7][v]);
        left[v + 4] = short4(high[0][v], high[1][v], high[2][v], high[3][v]);
        right[v + 4] = short4(high[4][v], high[5][v], high[6][v], high[7][v]);
    }
    lines(left);
    lines(right);
    for (int y = 0; y < 8; y++) out[y] = { left[y] >> 6, right[y] >> 6 };
}

// ---- Kernels. The buffers have the same numbers everywhere.

// Unchanged macroblocks, a row of samples a thread.
kernel void copy(constant Plane &p [[buffer(0)]], device const uint *lists [[buffer(6)]],
                 device const uchar *old [[buffer(9)]], device uchar *now [[buffer(10)]],
                 uint g [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]]) {
    uint side = 8 * N, i = g * GROUP + t, entry = i / side;
    if (entry >= min(p.copies, p.mbs)) return;
    uint mb = lists[COPY * p.mbs + entry];
    if (mb >= p.mbs) return;
    uint x = mb % p.mb_cols * side, y = mb / p.mb_cols * side + i % side;
    if (y >= 8 * p.drawn) return;
    device const uint4 *s = (device const uint4 *)(old + y * p.old_pitch + x);
    device uint4 *d = (device uint4 *)(now + y * p.pitch + x);
    d[0] = s[0];
    if (N == 4) d[1] = s[1];
}

// Prediction alone, a block a thread.
kernel void motion(constant Plane &p [[buffer(0)]], device short *averages [[buffer(3)]], device const uint *lists [[buffer(6)]],
                   device const packed_short2 *vectors [[buffer(7)]], device const uchar *old [[buffer(9)]], device uchar *now [[buffer(10)]],
                   uint g [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]]) {
    Block b = block_of(p, lists, MOTION, p.motions, g * GROUP + t);
    if (!b.inside || (b.y >= p.drawn && !b.wanted)) return;
    Row r[8];
    predict(p, b, vectors, old, r);
    for (uint y = 0; y < 8; y++) r[y] = { clamp(r[y].a, short4(0), short4(255)), clamp(r[y].b, short4(0), short4(255)) };
    if (b.wanted) averages[b.at] = average(r);
    if (b.y >= p.drawn) return;
    for (uint y = 0; y < 8; y++) store(now + (8 * b.y + y) * p.pitch + 8 * b.x, r[y]);
}

static ushort class_of(uint levels) { return ushort(levels < 1) + ushort(levels < 4) + ushort(levels < 8); }

// Which sides of an edge change: x = class of the first block, y of the second (06, 6.6); 0, 0 = no filter.
static ushort2 sides(ushort2 c) { return c.x == c.y && (c.x == 0 || c.x == 3) ? ushort2(0) : c; }

// p1 p0 q0 q1
static short4 filtered(short4 v, ushort2 c) {
    short d = v.z - v.y, outer = (d + 4) >> 3, inner = (d + 2) >> 2;
    return v + short4(c.x >= 2 ? outer : short(0), c.x >= 1 ? inner : short(0), c.y >= 1 ? short(-inner) : short(0), c.y >= 2 ? short(-outer) : short(0));
}
// (06, 6.4)
static ushort2 residual_sides(ushort2 p, ushort2 q) {
    if (p.x == 3 && q.x == 3) return abs(int(p.y & 0xfff) - int(q.y & 0xfff)) > 32 ? ushort2(3) : ushort2(0);
    return sides(ushort2(p.x, q.x));
}

// Prediction and residual. With FILTER a group holds the residual of two macroblocks (chroma: eight).
kernel void residual(constant Plane &p [[buffer(0)]], device const short *dcs [[buffer(2)]], device short *averages [[buffer(3)]],
                     device const uint *index [[buffer(4)]], device const uint *coefs [[buffer(5)]], device const uint *lists [[buffer(6)]],
                     device const packed_short2 *vectors [[buffer(7)]], device const uchar *old [[buffer(9)]], device uchar *now [[buffer(10)]],
                     uint g [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]]) {
    threadgroup short square[2048];
    threadgroup ushort2 known[32];
    Block b = block_of(p, lists, RESIDUAL, p.residuals, g * GROUP + t);
    Row r[8];
    for (int y = 0; y < 8; y++) r[y] = { short4(0), short4(0) };
    uint levels = 0;
    short dc = 0;
    if (b.inside) {
        dc = dcs[b.at];
        uint i = index[b.at];
        levels = i & 63;
        if (levels > 0) {
            transform(coefs, p.coefs, i, short(8 * dc + 32), r);
        } else {
            short v = (dc + 4) >> 3;
            for (int y = 0; y < 8; y++) r[y] = { short4(v), short4(v) };
        }
    }
    if (FILTER) {
        uint side = 8 * N, i = t % (N * N), bx = i % N, by = i / N;
        uint at = t / (N * N) * side * side + 8 * by * side + 8 * bx;
        for (uint y = 0; y < 8; y++) {
            for (uint x = 0; x < 4; x++) {
                square[at + y * side + x] = r[y].a[x];
                square[at + y * side + x + 4] = r[y].b[x];
            }
        }
        known[t] = ushort2(class_of(levels), as_type<ushort>(dc));
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (bx > 0 && (p.flags & 1)) {
            ushort2 c = residual_sides(known[t - 1], known[t]);
            if (any(c != 0)) {
                for (uint y = 0; y < 8; y++) {
                    threadgroup short *s = square + at + y * side - 2;
                    short4 v = filtered(short4(s[0], s[1], s[2], s[3]), c);
                    s[0] = v.x; s[1] = v.y; s[2] = v.z; s[3] = v.w;
                }
            }
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        if (by > 0 && (p.flags & 2)) {
            ushort2 c = residual_sides(known[t - N], known[t]);
            if (any(c != 0)) {
                for (uint x = 0; x < 8; x++) {
                    threadgroup short *s = square + at + x - 2 * side;
                    short4 v = filtered(short4(s[0], s[side], s[2 * side], s[3 * side]), c);
                    s[0] = v.x; s[side] = v.y; s[2 * side] = v.z; s[3 * side] = v.w;
                }
            }
        }
        threadgroup_barrier(mem_flags::mem_threadgroup);
        for (uint y = 0; y < 8; y++) {
            for (uint x = 0; x < 4; x++) {
                r[y].a[x] = square[at + y * side + x];
                r[y].b[x] = square[at + y * side + x + 4];
            }
        }
    }
    if (!b.inside || (b.y >= p.drawn && !b.wanted)) return;
    Row q[8];
    predict(p, b, vectors, old, q);
    for (uint y = 0; y < 8; y++) {
        q[y] = { clamp(clamp(q[y].a, short4(0), short4(255)) + r[y].a, short4(0), short4(255)),
                 clamp(clamp(q[y].b, short4(0), short4(255)) + r[y].b, short4(0), short4(255)) };
    }
    if (b.wanted) averages[b.at] = average(q);
    if (b.y >= p.drawn) return;
    for (uint y = 0; y < 8; y++) store(now + (8 * b.y + y) * p.pitch + 8 * b.x, q[y]);
}

// The DC values that need averages (03, 3.2). One thread a slice, since each value hangs on the ones before it.
kernel void solve(constant Plane &p [[buffer(0)]], device ushort *words [[buffer(1)]], device const short *dcs [[buffer(2)]],
                  device const short *averages [[buffer(3)]], device const uint *lists [[buffer(6)]], uint s [[threadgroup_position_in_grid]]) {
    if (s >= min(p.slices, 8u)) return;
    uint first = p.slice[s].x, count = p.slice[s].y, top = p.slice[s].z;
    for (uint i = 0; i < MOST_MACROBLOCKS; i++) {
        if (i >= count || first + i >= p.mbs) break;
        uint mb = lists[OPEN * p.mbs + first + i];
        if (mb >= p.mbs) break;
        uint m = mb % p.mb_cols, r = mb / p.mb_cols;
        bool has_above = r > top, has_left = m > 0;
        // Row 0 and column 0 are the neighbours.
        short v[5][5] = {};
        for (uint k = 0; k < 9; k++) {
            // k = 0 to 3 above, 4 to 7 left, 8 the corner
            bool is_above = k < 4, corner = k == 8;
            uint j = k % 4;
            if ((!corner && j >= N) || ((is_above || corner) && !has_above) || (!is_above && !has_left)) continue;
            uint x = is_above ? N * m + j : N * m - 1, y = is_above || corner ? N * r - 1 : N * r + j;
            ushort w = words[word_at(p, x, y)];
            short value = w & INTRA ? short(w & 0x1fff) : averages[y * p.cols + x];
            if (corner) v[0][0] = value;
            else if (is_above) v[0][j + 1] = value;
            else v[j + 1][0] = value;
        }
        for (uint k = 0; k < 16; k++) {
            if (k >= N * N) break;
            uint x = (k & 1) | (k >> 1 & 2), y = (k >> 1 & 1) | (k >> 2 & 2);
            bool above = y > 0 || has_above, left = x > 0 || has_left;
            int a = v[y][x + 1], l = v[y + 1][x], guess = 1024;
            if (above && left) {
                int c = v[y][x];
                guess = clamp(a + l - c, min3(a, l, c), max3(a, l, c));
            } else if (above) {
                // Only column 0 has nothing on its left.
                int o = v[y][min(x + 2, 4u)];
                guess = clamp(2 * a - o, min(a, o), max(a, o));
            } else if (left) {
                int o = v[min(y + 2, 4u)][x];
                guess = x % 2 == 0 ? clamp(2 * l - o, min(l, o), max(l, o)) : l;
            }
            uint bx = N * m + x, by = N * r + y;
            int value = clamp(guess + dcs[by * p.cols + bx], 0, 2047);
            v[y + 1][x + 1] = value;
            words[word_at(p, bx, by)] = (words[word_at(p, bx, by)] & 0xe000) | ushort(value);
        }
    }
}

static int part(int v, int f) { return (v * f) >> 16; }
// Eight steps from a over m to z (06, 6.3).
static void steps(int a, int m, int z, thread int *o) {
    a -= m;
    z -= m;
    o[0] = m + part(a, 26624);
    o[1] = m + part(a, 18432) + (z >> 7);
    o[2] = m + part(a, 12288) + (z >> 5);
    o[3] = m + part(a, 7168) + (z >> 4);
    o[4] = m + part(z, 7168) + (a >> 4);
    o[5] = m + part(z, 12288) + (a >> 5);
    o[6] = m + part(z, 18432) + (a >> 7);
    o[7] = m + part(z, 26624);
}

// Intra blocks, one a thread. A flat one is drawn once, as its slope.
kernel void intra(constant Plane &p [[buffer(0)]], device const ushort *words [[buffer(1)]], device const uint *index [[buffer(4)]],
                  device const uint *coefs [[buffer(5)]], device const uint *lists [[buffer(6)]], device uchar *now [[buffer(10)]],
                  uint g [[threadgroup_position_in_grid]], uint t [[thread_index_in_threadgroup]]) {
    Block b = block_of(p, lists, INTRAS, p.intras, g * GROUP + t);
    if (!b.inside || b.y >= p.drawn) return;
    device const ushort *w = words + word_at(p, b.x, b.y);
    int own = w[0], dc = own & 0x1fff;
    device uchar *to = now + 8 * b.y * p.pitch + 8 * b.x;
    if ((own & 0xe000) != 0xe000) {
        Row r[8];
        transform(coefs, p.coefs, index[b.at], as_type<short>(ushort(8 * dc + 32)), r);
        for (uint y = 0; y < 8; y++) store(to + y * p.pitch, r[y]);
        return;
    }
    // Words of flat intra blocks have the same three upper bits, and those of all others are further away than any limit.
    int row = p.cols + 2;
    #define NEAR(v, other) (abs(int(v) - own) < p.limit ? int(v) & 0x1fff : (other))
    int left = NEAR(w[-1], dc), right = NEAR(w[1], dc), up = NEAR(w[-row], dc), down = NEAR(w[row], dc);
    int ul = NEAR(w[-row - 1], left), ur = NEAR(w[-row + 1], right), dl = NEAR(w[row - 1], left), dr = NEAR(w[row + 1], right);
    int top[8], middle[8], low[8];
    steps(ul, up, ur, top);
    steps(left, dc, right, middle);
    steps(dl, down, dr, low);
    Row r[8];
    for (int x = 0; x < 8; x++) {
        int o[8];
        steps(top[x] + 4, middle[x] + 4, low[x] + 4, o);
        for (int y = 0; y < 8; y++) {
            short v = o[y] >> 3;
            if (x < 4) r[y].a[x] = v;
            else r[y].b[x - 4] = v;
        }
    }
    for (uint y = 0; y < 8; y++) store(to + y * p.pitch, r[y]);
}

// What the edge between blocks (x, y) and the one before it changes (06, 6.5).
static ushort2 picture_sides(constant Plane &p, device const ushort *words, device const packed_short2 *vectors, uint2 q, uint2 step) {
    uint2 o = q - step;
    ushort a = words[word_at(p, o.x, o.y)], b = words[word_at(p, q.x, q.y)];
    if ((a | b) & INTRA) return sides(ushort2(a >> 13 & 3, b >> 13 & 3));
    uint half_side = N / 2;
    if ((q.x * step.x + q.y * step.y) % half_side != 0) return ushort2(0);
    uint2 i = o / half_side, j = q / half_side;
    int2 v = int2(short2(vectors[4 * (i.y / 2 * p.mb_cols + i.x / 2) + 2 * (i.y % 2) + i.x % 2]));
    int2 u = int2(short2(vectors[4 * (j.y / 2 * p.mb_cols + j.x / 2) + 2 * (j.y % 2) + j.x % 2]));
    return any(abs(v - u) > 1) ? ushort2(3) : ushort2(0);
}

// Vertical edges: the left side of each block.
kernel void across(constant Plane &p [[buffer(0)]], device const ushort *words [[buffer(1)]], device const packed_short2 *vectors [[buffer(7)]],
                   device const uchar *marks [[buffer(8)]], device uchar *now [[buffer(10)]], uint2 at [[thread_position_in_grid]]) {
    if (at.x == 0 || at.x >= p.cols || at.y >= p.drawn || marks[at.x * (4 / N)]) return;
    ushort2 c = picture_sides(p, words, vectors, at, uint2(1, 0));
    if (all(c == 0)) return;
    for (uint y = 0; y < 8; y++) {
        device packed_uchar4 *s = (device packed_uchar4 *)(now + (8 * at.y + y) * p.pitch + 8 * at.x - 2);
        *s = uchar4(clamp(filtered(short4(uchar4(*s)), c), short4(0), short4(255)));
    }
}

// Horizontal edges: the upper side of each block.
kernel void down(constant Plane &p [[buffer(0)]], device const ushort *words [[buffer(1)]], device const packed_short2 *vectors [[buffer(7)]],
                 device const uchar *marks [[buffer(8)]], device uchar *now [[buffer(10)]], uint2 at [[thread_position_in_grid]]) {
    if (at.y == 0 || at.x >= p.cols || at.y >= p.drawn || marks[p.marks_down + at.y * (4 / N)]) return;
    ushort2 c = picture_sides(p, words, vectors, at, uint2(0, 1));
    if (all(c == 0)) return;
    device uchar *s = now + (8 * at.y - 2) * p.pitch + 8 * at.x;
    Row v[4];
    for (uint y = 0; y < 4; y++) v[y] = load(s + y * p.pitch);
    short4 da = v[2].a - v[1].a, db = v[2].b - v[1].b;
    Row outer = { (da + 4) >> 3, (db + 4) >> 3 }, inner = { (da + 2) >> 2, (db + 2) >> 2 };
    if (c.x >= 2) store(s, { v[0].a + outer.a, v[0].b + outer.b });
    if (c.x >= 1) store(s + p.pitch, { v[1].a + inner.a, v[1].b + inner.b });
    if (c.y >= 1) store(s + 2 * p.pitch, { v[2].a - inner.a, v[2].b - inner.b });
    if (c.y >= 2) store(s + 3 * p.pitch, { v[3].a - outer.a, v[3].b - outer.b });
}

// A constant alpha plane, sixteen samples a thread.
kernel void fill(constant Plane &p [[buffer(0)]], device uchar *now [[buffer(10)]], uint2 at [[thread_position_in_grid]]) {
    if (at.x >= p.cols / 2 || at.y >= 8 * p.drawn) return;
    *(device uint4 *)(now + at.y * p.pitch + 16 * at.x) = uint4(p.value * 0x01010101u);
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The modes with shared Metal buffers, and the runner for compute steps. Needs a Mac with Metal 4.
mod common;
use binkr::metal4::{Metal4Context, Metal4VideoState};
use binkr::{BackendMode, Decoder, OpenConfig};
use common::*;
use gpu_plan::{At, Groups, Kernel, Place, Program, Step};

const SHARED: [BackendMode; 3] = [BackendMode::Metal4, BackendMode::Hybrid, BackendMode::Adaptive];
const TWO: Wish = Wish { alpha: true, hdr: true, ..PLAIN };

fn open(c: &Clip, backend: BackendMode) -> Decoder {
    Decoder::from_bytes(c.bytes.clone(), OpenConfig { backend, ..Default::default() }).unwrap()
}

#[test]
fn shared_buffers_hold_the_same_pictures() {
    if no_metal() {
        return;
    }
    let c = clip(TWO);
    for mode in SHARED {
        let mut d = open(&c, mode);
        assert_eq!((d.backend(), d.backend_in_use()), (mode, BackendMode::Cpu), "no frame yet");
        let mut last = 0;
        for i in 0..c.wish.frames {
            let ticket = d.submit_next_frame().unwrap();
            assert_eq!(ticket.used_gpu, d.backend_in_use() != BackendMode::Cpu);
            // Without a wait only the handles may be used: the GPU may still be drawing.
            let frame = d.acquire_frame(ticket, false).unwrap();
            assert!(planes(&frame).into_iter().flatten().all(|p| !p.mtl_buffer.is_null() && p.gpu_address != 0));
            let sync = frame.gpu_sync.unwrap();
            assert!(!sync.shared_event.is_null() && sync.fence_value > last && Some(sync.fence_value) == ticket.fence_value);
            last = sync.fence_value;
            c.check(&d.acquire_frame(ticket, true).unwrap(), i);
        }
    }
}

#[test]
fn another_mode_for_every_frame() {
    if no_metal() {
        return;
    }
    let c = clip(TWO);
    let mut d = open(&c, BackendMode::Cpu);
    let first = d.submit_next_frame().unwrap();
    let mut before = d.submit_next_frame().unwrap();
    // Both pictures move into the shared buffers, and their tickets stay good.
    d.set_backend(BackendMode::Hybrid).unwrap();
    c.check(&d.acquire_frame(first, true).unwrap(), 0);
    for i in 2..c.wish.frames {
        d.set_backend(BackendMode::from_u32(i as u32 % 4).unwrap()).unwrap();
        let next = d.submit_next_frame().unwrap();
        assert_eq!(next.fence_value.is_some(), i % 4 != 0);
        c.check(&d.acquire_frame(before, true).unwrap(), i - 1);
        before = next;
    }
    c.check(&d.acquire_frame(before, true).unwrap(), c.wish.frames - 1);
}

#[test]
fn threads_with_shared_buffers() {
    if no_metal() {
        return;
    }
    let c = clip(TWO);
    std::thread::scope(|s| {
        for i in 0..6 {
            let c = &c;
            s.spawn(move || c.check_all(&mut open(c, SHARED[i % 3])));
        }
    });
}

/// Each mode does its work where it says.
#[test]
fn gpu_modes_are_real() {
    if no_metal() {
        return;
    }
    // Light frames after the first: `Adaptive` must use both ways.
    let c = clip(Wish { key_every: 3, light: true, ..TWO });
    // Less than `HEAVY_PACKET` in src/api.rs.
    let most = 17_000;
    assert!(c.starts.windows(2).enumerate().all(|(i, s)| i % 3 == 0 || s[1] - s[0] <= most), "the light frames are not light");
    let mut wrong = vec![];
    for mode in SHARED {
        let mut d = open(&c, mode);
        for i in 0..c.wish.frames {
            let ticket = d.submit_next_frame().unwrap();
            let want = match mode {
                BackendMode::Adaptive if i % 3 != 0 => BackendMode::Cpu,
                BackendMode::Adaptive => BackendMode::Metal4,
                chosen => chosen,
            };
            if (d.backend_in_use(), ticket.used_gpu) != (want, want != BackendMode::Cpu) {
                wrong.push(format!("{mode:?} frame {i}: {:?} instead of {want:?}", d.backend_in_use()));
            }
            c.check(&d.acquire_frame(ticket, true).unwrap(), i);
        }
    }
    assert!(wrong.is_empty(), "GPU modes that are not real:\n{}", wrong.join("\n"));
}

const SOURCE: &str = "#include <metal_stdlib>
using namespace metal;
constant uint FACTOR [[function_constant(0)]];
constant uint PLUS [[function_constant(3)]];
kernel void turn(device const uint* a [[buffer(0)]], device uint* b [[buffer(1)]], threadgroup uint* t [[threadgroup(0)]],
                 uint i [[thread_position_in_grid]], uint k [[thread_index_in_threadgroup]]) {
    t[k] = FACTOR * a[i];
    threadgroup_barrier(mem_flags::mem_threadgroup);
    b[i] = t[k] + PLUS;
}
kernel void count(device uint* groups [[buffer(0)]]) { groups[0] = 128; groups[1] = 1; groups[2] = 1; }
";

/// Many shapes of file, a random mode for each frame, one or two frames in flight.
#[test]
fn random_files_and_random_modes() {
    if no_metal() {
        return;
    }
    let rounds = std::env::var("ROUNDS").ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    let mut with_gpu = 0;
    for seed in 0..rounds {
        let mut r = bink_core::maker::Random(seed * 0x9e37_79b9 + 1);
        let mut below = |n: u32| r.below(n) as usize;
        let c = clip(Wish {
            width: 17 + below(400),
            height: 17 + below(300),
            revision: b"njnnfghk"[below(8)],
            slices: below(4) as u32,
            alpha: below(3) == 0,
            hdr: below(5) == 0,
            frames: 12,
            key_every: 1 + below(12),
            seed,
            ..PLAIN
        });
        let mut d = open(&c, BackendMode::Hybrid);
        let mut waiting = vec![];
        for i in 0..c.wish.frames {
            d.set_backend(BackendMode::from_u32(below(4) as u32).unwrap()).unwrap();
            let ticket = d.submit_next_frame().unwrap();
            with_gpu += u32::from(ticket.used_gpu);
            waiting.push((ticket, i));
            while waiting.len() > below(2) {
                let (ticket, i) = waiting.remove(0);
                c.check(&d.acquire_frame(ticket, true).unwrap(), i);
            }
        }
    }
    assert!(with_gpu > rounds as u32 * 5, "only {with_gpu} frames with the GPU");
}

/// Damaged frames give an error or a wrong picture; from the next sound key frame on everything is right again.
#[test]
fn damaged_frames_on_the_gpu() {
    if no_metal() {
        return;
    }
    let mut refused = 0;
    for seed in 0..60 {
        let mut c = clip(Wish { seed, alpha: seed % 3 == 0, ..PLAIN });
        let mut r = bink_core::maker::Random(seed + 77);
        for _ in 0..4 {
            let at = c.starts[1] + r.below((c.starts[4] - c.starts[1]) as u32) as usize;
            c.bytes[at] = r.next() as u8;
        }
        let mut d = open(&c, SHARED[seed as usize % 3]);
        for i in 0..c.wish.frames {
            d.seek_frame(i as u32).unwrap();
            let ticket = d.submit_next_frame();
            refused += u32::from(ticket.is_err());
            if i == 0 || i >= 4 {
                c.check(&d.acquire_frame(ticket.unwrap(), true).unwrap(), i);
            }
        }
    }
    assert!(refused > 0);
}

fn turn(factor: u32, plus: u32) -> Kernel {
    Kernel { name: "turn", constants: vec![(0, factor), (3, plus)] }
}

/// Only compiles. What cannot be compiled is an error, and the program lives on.
#[test]
fn pipelines() {
    if no_metal() {
        return;
    }
    let context = Metal4Context::global().unwrap();
    let plain = |name| Kernel { name, constants: vec![] };
    context.pipeline(SOURCE, &turn(3, 1)).unwrap();
    context.pipeline(SOURCE, &plain("count")).unwrap();
    context.pipeline(binkr::ycbcr_metal4_shader(), &plain("binkr_ycbcr_to_rgba")).unwrap();
    assert!(context.pipeline("no shader", &turn(1, 1)).is_err());
    assert!(context.pipeline(SOURCE, &plain("missing")).is_err());
}

#[test]
#[ignore = "runs work on the GPU"]
fn the_bridge_carries_out_a_plan() {
    if no_metal() {
        return;
    }
    const N: usize = 4096;
    let program = Program { source: SOURCE, kernels: vec![turn(3, 1), turn(5, 2), Kernel { name: "count", constants: vec![] }], own_buffers: vec![4 * N, 64] };
    let mut metal = Metal4VideoState::new().unwrap();
    metal.load(&program).unwrap();
    let pictures = [(); 2].map(|_| metal.buffer(4 * N).unwrap());
    let planes = |i: usize| [Some(&pictures[i]), None, None, None, None];
    let step = |kernel, from, to, groups, after_earlier| Step {
        kernel,
        buffers: vec![At(from, 0), At(to, 0)],
        threadgroup_memory: vec![128],
        groups,
        threads_per_group: [32, 1, 1],
        after_earlier,
    };
    let count = Step {
        kernel: 2,
        buffers: vec![At(Place::Own(1), 16)],
        threadgroup_memory: vec![],
        groups: Groups::Fixed([1; 3]),
        threads_per_group: [1; 3],
        after_earlier: false,
    };
    let all = Groups::Fixed([N / 32, 1, 1]);
    // new = 5 * (3 * own + 1) + 2, then new = 3 * old + 1 for every later frame, the second half of them by counted groups.
    let mut want: Vec<u32> = (0..N as u32).collect();
    let mut value = metal.signal();
    for frame in 0..7 {
        let steps = if frame == 0 {
            let mut own = metal.next_own().unwrap();
            assert_eq!(own.len(), 2);
            own[0].chunks_mut(4).zip(&want).for_each(|(b, v)| b.copy_from_slice(&v.to_le_bytes()));
            want.iter_mut().for_each(|v| *v = 5 * (3 * *v + 1) + 2);
            // Through the old picture, which nobody needs yet.
            vec![step(0, Place::Own(0), Place::Old(0), all, false), step(1, Place::Old(0), Place::New(0), all, true)]
        } else {
            want.iter_mut().for_each(|v| *v = v.wrapping_mul(3).wrapping_add(1));
            match frame {
                1..4 => vec![step(0, Place::Old(0), Place::New(0), all, false)],
                _ => vec![count.clone(), step(0, Place::Old(0), Place::New(0), Groups::Indirect(At(Place::Own(1), 16)), true)],
            }
        };
        let (old, new) = (planes(1 - frame % 2), planes(frame % 2));
        // SAFETY: the kernels stay inside N words, and the pictures are read after the wait.
        let next = unsafe { metal.run(&steps, &old, &new) }.unwrap();
        assert!(next > value);
        value = next;
    }
    assert!(metal.wait_event(value));
    // SAFETY: N words, and the GPU has finished.
    let got = unsafe { std::slice::from_raw_parts(pictures[0].ptr.cast::<u32>(), N) };
    assert!(got == want, "first words {:?} instead of {:?}", &got[..4], &want[..4]);

    // Steps that name what is not there.
    let none = [None; 5];
    for (steps, old) in [
        (vec![step(9, Place::Old(0), Place::New(0), all, false)], planes(0)),
        (vec![step(0, Place::Own(7), Place::New(0), all, false)], planes(0)),
        (vec![step(0, Place::Old(0), Place::New(0), all, false)], none),
        (vec![], planes(0)),
    ] {
        // SAFETY: nothing is submitted.
        assert!(unsafe { metal.run(&steps, &old, &planes(1)) }.is_none());
    }
}

/// The only test here that counts, but others decode at the same time: more may be added, never less.
#[test]
fn times_of_the_gpu() {
    if no_metal() {
        return;
    }
    let c = clip(Wish { width: 640, height: 480, ..PLAIN });
    binkr::count_times(true);
    c.check_all(&mut open(&c, BackendMode::Metal4));
    let limit = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while binkr::times().gpu == 0 && std::time::Instant::now() < limit {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let gpu = binkr::times().gpu;
    assert!(gpu > 10_000 && gpu < 60_000_000_000, "{gpu} ns");
    binkr::count_times(false);
}

/// Buffers as a renderer would make them, with a pitch of its own.
fn buffers(d: &Decoder, state: &Metal4VideoState, count: usize, spare: usize) -> (Vec<[Option<binkr::metal4::SharedBuffer>; 5]>, [usize; 5]) {
    let layout: [_; 5] = std::array::from_fn(|p| d.picture_layout(p));
    let pitch = layout.map(|l| l.map_or(0, |l| l.0.next_multiple_of(64) + spare));
    let make = || std::array::from_fn(|p| layout[p].map(|l| state.buffer(pitch[p] * l.1).unwrap()));
    ((0..count).map(|_| make()).collect(), pitch)
}
fn raw(all: &[[Option<binkr::metal4::SharedBuffer>; 5]]) -> Vec<[*mut std::ffi::c_void; 5]> {
    all.iter().map(|s| s.each_ref().map(|b| b.as_ref().map_or(std::ptr::null_mut(), |b| b.obj.as_ptr()))).collect()
}

#[test]
fn pictures_in_buffers_of_the_caller() {
    if no_metal() {
        return;
    }
    let state = Metal4VideoState::new().unwrap();
    for mode in [BackendMode::Cpu, BackendMode::Metal4, BackendMode::Hybrid, BackendMode::Adaptive] {
        for (count, spare) in [(2, 0), (3, 64), (4, 256)] {
            let c = clip(Wish { frames: 14, seed: count as u64, ..TWO });
            let mut d = open(&c, mode);
            // From the middle of the file on, and once more later with others: the pictures go on.
            c.check(&d.decode_next_frame().unwrap(), 0);
            c.check(&d.decode_next_frame().unwrap(), 1);
            let (mut mine, pitch) = buffers(&d, &state, count, spare);
            unsafe { d.set_pictures(&raw(&mine), pitch) }.unwrap();
            assert_eq!(d.picture_count(), count);
            let mut last = 0;
            for i in 2..c.wish.frames {
                if i == 7 {
                    let (others, pitch) = buffers(&d, &state, count, spare + 128);
                    unsafe { d.set_pictures(&raw(&others), pitch) }.unwrap();
                    (mine, last) = (others, 0);
                }
                let to = (last + 1 + i % (count - 1)) % count;
                assert!(matches!(d.submit_next_frame_to(last), Err(binkr::BinkrError::BadPlane)));
                assert!(matches!(d.submit_next_frame_to(count), Err(binkr::BinkrError::BadPlane)));
                let ticket = d.submit_next_frame_to(to).unwrap();
                assert_eq!(ticket.fb_slot, to);
                c.check(&d.acquire_frame(ticket, true).unwrap(), i);
                assert!(d.is_finished(&ticket));
                assert_eq!(d.acquire_frame(ticket, true).unwrap().y.data.as_ptr(), mine[to][0].as_ref().unwrap().ptr.cast_const(), "really there");
                last = to;
            }
            // Another mode, in the same buffers.
            d.seek_frame(0).unwrap();
            for (i, m) in [BackendMode::Metal4, BackendMode::Cpu, BackendMode::Hybrid].into_iter().enumerate() {
                d.set_backend(m).unwrap();
                c.check(&d.decode_next_frame().unwrap(), i);
            }
            assert_eq!(d.picture_count(), count);
        }
    }
}

#[test]
fn buffers_that_do_not_fit() {
    if no_metal() {
        return;
    }
    let state = Metal4VideoState::new().unwrap();
    let c = clip(TWO);
    let mut d = open(&c, BackendMode::Metal4);
    let (mine, pitch) = buffers(&d, &state, 3, 0);
    let good = raw(&mine);
    let mut try_with = |pictures: &[[*mut std::ffi::c_void; 5]], pitch| matches!(unsafe { d.set_pictures(pictures, pitch) }, Err(binkr::BinkrError::BadPlane));
    assert!(try_with(&good[..1], pitch) && try_with(&[good[0]; 9], pitch));
    let mut one_missing = good.clone();
    one_missing[2][3] = std::ptr::null_mut();
    assert!(try_with(&one_missing, pitch));
    for p in 0..5 {
        for wrong in [pitch[p] + 64, pitch[p] + 1, pitch[p].saturating_sub(64)] {
            let mut other = pitch;
            other[p] = wrong;
            assert!(try_with(&good, other), "plane {p} pitch {wrong}");
        }
    }
    // Nothing has changed.
    c.check_all(&mut d);
}

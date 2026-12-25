// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The C API (`binkr_*`) of `include/binkr.h`.

// Every function says in the header what its pointers must be.
#![allow(clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref)]

use core::ffi::{c_char, c_void, CStr};

use crate::api::Decoder;
use crate::io::{file_length, Reader};
use crate::metal4::ycbcr_metal4_shader;
use crate::times::{count_times, times, Times};
use crate::types::*;

pub type BinkrHandle = *mut Decoder;

pub const BINKR_OK: i32 = 0;
pub const BINKR_ERR_IO: i32 = -1;
pub const BINKR_ERR_INVALID_HEADER: i32 = -2;
pub const BINKR_ERR_UNSUPPORTED: i32 = -3;
pub const BINKR_ERR_DECODE: i32 = -4;
pub const BINKR_ERR_INVALID_TRACK: i32 = -5;
pub const BINKR_ERR_EOF: i32 = -6;
pub const BINKR_ERR_METAL_UNAVAILABLE: i32 = -7;
pub const BINKR_ERR_INVALID_ARG: i32 = -8;

fn err_code(e: BinkrError) -> i32 {
    match e {
        BinkrError::Io(_) => BINKR_ERR_IO,
        BinkrError::InvalidHeader => BINKR_ERR_INVALID_HEADER,
        BinkrError::UnsupportedFormat => BINKR_ERR_UNSUPPORTED,
        BinkrError::DecodeFailed => BINKR_ERR_DECODE,
        BinkrError::InvalidTrack => BINKR_ERR_INVALID_TRACK,
        BinkrError::EndOfStream => BINKR_ERR_EOF,
        BinkrError::MetalUnavailable => BINKR_ERR_METAL_UNAVAILABLE,
        BinkrError::BadPlane => BINKR_ERR_INVALID_ARG,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BinkrOpenConfig {
    pub backend: u32,
    pub preload_all: u8,
    pub looping: u8,
    pub separate_sound: u8,
    pub leave_out_alpha: u8,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BinkrPlane {
    pub data: *const u8,
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    pub mtl_buffer: *mut c_void,
    pub gpu_address: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BinkrFrame {
    pub frame_index: u32,
    pub is_keyframe: u8,
    pub has_alpha: u8,
    pub has_hdr: u8,
    pub has_gpu_sync: u8,
    pub y: BinkrPlane,
    pub cr: BinkrPlane,
    pub cb: BinkrPlane,
    pub alpha: BinkrPlane,
    pub hdr: BinkrPlane,
    pub shared_event: *mut c_void,
    pub fence_value: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BinkrTicket {
    pub fb_slot: usize,
    pub frame_index: u32,
    pub is_keyframe: u8,
    pub has_fence: u8,
    pub used_gpu: u8,
    pub pad0: u8,
    pub fence_value: u64,
}

fn fill_plane(dst: &mut BinkrPlane, src: &PlaneView<'_>) {
    dst.data = src.data.as_ptr();
    dst.width = src.width;
    dst.height = src.height;
    dst.pitch = src.pitch;
    dst.mtl_buffer = src.mtl_buffer;
    dst.gpu_address = src.gpu_address;
}

fn fill_frame(dst: &mut BinkrFrame, src: &FrameView<'_>) {
    dst.frame_index = src.frame_index;
    dst.is_keyframe = src.is_keyframe as u8;
    dst.has_alpha = src.alpha.is_some() as u8;
    dst.has_hdr = src.hdr.is_some() as u8;
    fill_plane(&mut dst.y, &src.y);
    fill_plane(&mut dst.cr, &src.cr);
    fill_plane(&mut dst.cb, &src.cb);
    if let Some(ref a) = src.alpha {
        fill_plane(&mut dst.alpha, a);
    } else {
        dst.alpha = BinkrPlane::default();
    }
    if let Some(ref h) = src.hdr {
        fill_plane(&mut dst.hdr, h);
    } else {
        dst.hdr = BinkrPlane::default();
    }
    if let Some(sync) = src.gpu_sync {
        dst.has_gpu_sync = 1;
        dst.shared_event = sync.shared_event;
        dst.fence_value = sync.fence_value;
    } else {
        dst.has_gpu_sync = 0;
        dst.shared_event = core::ptr::null_mut();
        dst.fence_value = 0;
    }
}

fn parse_config(cfg: *const BinkrOpenConfig) -> OpenConfig {
    if cfg.is_null() {
        return OpenConfig::default();
    }
    let c = unsafe { *cfg };
    OpenConfig {
        backend: BackendMode::from_u32(c.backend).unwrap_or(BackendMode::Cpu),
        preload_all: c.preload_all != 0,
        looping: c.looping != 0,
        separate_sound: c.separate_sound != 0,
        leave_out_alpha: c.leave_out_alpha != 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_open_file(path: *const c_char, cfg: *const BinkrOpenConfig, out_handle: *mut BinkrHandle) -> i32 {
    if path.is_null() || out_handle.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    let Ok(p) = CStr::from_ptr(path).to_str() else {
        return BINKR_ERR_INVALID_ARG;
    };
    match Decoder::open(p, parse_config(cfg)) {
        Ok(dec) => {
            *out_handle = Box::into_raw(Box::new(dec));
            BINKR_OK
        }
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_open_memory(data: *const u8, len: usize, cfg: *const BinkrOpenConfig, out_handle: *mut BinkrHandle) -> i32 {
    if data.is_null() || len == 0 || out_handle.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    let owned = core::slice::from_raw_parts(data, len).to_vec();
    match Decoder::from_bytes(owned, parse_config(cfg)) {
        Ok(dec) => {
            *out_handle = Box::into_raw(Box::new(dec));
            BINKR_OK
        }
        Err(e) => err_code(e),
    }
}

fn give(opened: Result<Decoder, BinkrError>, out_handle: *mut BinkrHandle) -> i32 {
    match opened {
        Ok(dec) => {
            unsafe { *out_handle = Box::into_raw(Box::new(dec)) };
            BINKR_OK
        }
        Err(e) => err_code(e),
    }
}

/// 0 if the bytes are not the start of a Bink 2 file.
#[no_mangle]
pub unsafe extern "C" fn binkr_file_length(first: *const u8, len: usize) -> u64 {
    if first.is_null() {
        return 0;
    }
    file_length(core::slice::from_raw_parts(first, len)).unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn binkr_open_memory_in_place(data: *const u8, len: usize, cfg: *const BinkrOpenConfig, out_handle: *mut BinkrHandle) -> i32 {
    if data.is_null() || out_handle.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    give(Decoder::from_memory(data, (len != 0).then_some(len), parse_config(cfg)), out_handle)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BinkrReader {
    pub user: *mut c_void,
    pub read: Option<unsafe extern "C" fn(*mut c_void, *mut u8, usize) -> usize>,
    pub seek: Option<unsafe extern "C" fn(*mut c_void, u64)>,
    pub close: Option<unsafe extern "C" fn(*mut c_void)>,
}

/// The three functions of a C program as a [`Reader`].
struct Called {
    c: BinkrReader,
    at: Option<u64>,
}
// SAFETY: the header says that the functions are called by the thread that uses the decoder.
unsafe impl Send for Called {}

impl Reader for Called {
    fn read_at(&mut self, at: u64, into: &mut [u8]) -> std::io::Result<usize> {
        let (Some(read), Some(seek)) = (self.c.read, self.c.seek) else { return Ok(0) };
        if self.at != Some(at) {
            unsafe { seek(self.c.user, at) };
        }
        let n = unsafe { read(self.c.user, into.as_mut_ptr(), into.len()) }.min(into.len());
        self.at = Some(at + n as u64);
        Ok(n)
    }
}

impl Drop for Called {
    fn drop(&mut self) {
        if let Some(close) = self.c.close {
            unsafe { close(self.c.user) };
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_open_reader(reader: *const BinkrReader, cfg: *const BinkrOpenConfig, out_handle: *mut BinkrHandle) -> i32 {
    if reader.is_null() || out_handle.is_null() || (*reader).read.is_none() || (*reader).seek.is_none() {
        return BINKR_ERR_INVALID_ARG;
    }
    give(Decoder::from_reader(Box::new(Called { c: *reader, at: None }), parse_config(cfg)), out_handle)
}

#[no_mangle]
pub unsafe extern "C" fn binkr_close(handle: BinkrHandle) {
    if !handle.is_null() {
        drop(Box::from_raw(handle));
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_get_info(handle: BinkrHandle, out_info: *mut VideoInfo) -> i32 {
    if handle.is_null() || out_info.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    *out_info = *(*handle).info();
    BINKR_OK
}

#[no_mangle]
pub unsafe extern "C" fn binkr_set_backend(handle: BinkrHandle, backend: u32) -> i32 {
    if handle.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    let Some(mode) = BackendMode::from_u32(backend) else {
        return BINKR_ERR_INVALID_ARG;
    };
    match (*handle).set_backend(mode) {
        Ok(()) => BINKR_OK,
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_get_backend(handle: BinkrHandle) -> u32 {
    if handle.is_null() {
        return BackendMode::Cpu as u32;
    }
    (*handle).backend() as u32
}

#[no_mangle]
pub unsafe extern "C" fn binkr_get_backend_in_use(handle: BinkrHandle) -> u32 {
    if handle.is_null() {
        return BackendMode::Cpu as u32;
    }
    (*handle).backend_in_use() as u32
}

#[no_mangle]
pub unsafe extern "C" fn binkr_submit_next_frame(handle: BinkrHandle, out_ticket: *mut BinkrTicket) -> i32 {
    if handle.is_null() || out_ticket.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    give_ticket((*handle).submit_next_frame(), out_ticket)
}

unsafe fn give_ticket(ticket: Result<FrameTicket, BinkrError>, out_ticket: *mut BinkrTicket) -> i32 {
    match ticket {
        Ok(t) => {
            *out_ticket = BinkrTicket {
                fb_slot: t.fb_slot,
                frame_index: t.frame_index,
                is_keyframe: t.is_keyframe as u8,
                has_fence: t.fence_value.is_some() as u8,
                used_gpu: t.used_gpu as u8,
                pad0: 0,
                fence_value: t.fence_value.unwrap_or(0),
            };
            BINKR_OK
        }
        Err(e) => err_code(e),
    }
}

fn rust_ticket(tk: &BinkrTicket) -> FrameTicket {
    FrameTicket {
        fb_slot: tk.fb_slot,
        frame_index: tk.frame_index,
        is_keyframe: tk.is_keyframe != 0,
        fence_value: if tk.has_fence != 0 { Some(tk.fence_value) } else { None },
        used_gpu: tk.used_gpu != 0,
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BinkrOutPlane {
    pub data: *mut u8,
    pub size: usize,
    pub pitch: usize,
}

#[no_mangle]
pub unsafe extern "C" fn binkr_copy_frame(handle: BinkrHandle, ticket: *const BinkrTicket, planes: *const BinkrOutPlane) -> i32 {
    if handle.is_null() || ticket.is_null() || planes.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    let mut to = PlanesMut::default();
    for (to, from) in to.planes.iter_mut().zip(core::slice::from_raw_parts(planes, MAX_PLANES)) {
        if !from.data.is_null() {
            *to = Some(PlaneMut { data: core::slice::from_raw_parts_mut(from.data, from.size), pitch: from.pitch });
        }
    }
    match (*handle).copy_frame(rust_ticket(&*ticket), &mut to) {
        Ok(()) => BINKR_OK,
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_is_key_frame(handle: BinkrHandle, frame_index: u32) -> u8 {
    (!handle.is_null() && (*handle).is_key_frame(frame_index)) as u8
}

/// `UINT32_MAX` if there is none.
#[no_mangle]
pub unsafe extern "C" fn binkr_key_frame_before(handle: BinkrHandle, frame_index: u32) -> u32 {
    if handle.is_null() {
        return u32::MAX;
    }
    (*handle).key_frame_before(frame_index).unwrap_or(u32::MAX)
}

/// `UINT32_MAX` if there is none.
#[no_mangle]
pub unsafe extern "C" fn binkr_nearest_key_frame(handle: BinkrHandle, frame_index: u32) -> u32 {
    if handle.is_null() {
        return u32::MAX;
    }
    (*handle).nearest_key_frame(frame_index).unwrap_or(u32::MAX)
}

#[no_mangle]
pub unsafe extern "C" fn binkr_get_colour_factors(handle: BinkrHandle, out: *mut ColourFactors) -> i32 {
    if handle.is_null() || out.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    *out = (*handle).colour_factors();
    BINKR_OK
}

#[no_mangle]
pub unsafe extern "C" fn binkr_sound_samples(handle: BinkrHandle, frame_index: u32, track_index: u32) -> isize {
    if handle.is_null() {
        return BINKR_ERR_INVALID_ARG as isize;
    }
    match (*handle).sound_samples(frame_index, track_index as usize) {
        Ok(n) => n as isize,
        Err(e) => err_code(e) as isize,
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_decode_sound(handle: BinkrHandle, frame_index: u32, track_index: u32, out_pcm: *mut i16, max_samples: usize) -> isize {
    if handle.is_null() || out_pcm.is_null() {
        return BINKR_ERR_INVALID_ARG as isize;
    }
    let slice = core::slice::from_raw_parts_mut(out_pcm, max_samples);
    match (*handle).decode_sound(frame_index, track_index as usize, slice) {
        Ok(bytes) => bytes as isize,
        Err(e) => err_code(e) as isize,
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_restart_sound(handle: BinkrHandle) {
    if !handle.is_null() {
        (*handle).restart_sound();
    }
}

/// 0 if the plane is not decoded.
#[no_mangle]
pub unsafe extern "C" fn binkr_picture_layout(handle: BinkrHandle, plane: u32, out_columns: *mut usize, out_rows: *mut usize) -> u8 {
    if handle.is_null() || out_columns.is_null() || out_rows.is_null() {
        return 0;
    }
    let Some((columns, rows)) = (*handle).picture_layout(plane as usize) else { return 0 };
    (*out_columns, *out_rows) = (columns, rows);
    1
}

#[no_mangle]
pub unsafe extern "C" fn binkr_set_pictures(handle: BinkrHandle, buffers: *const *mut c_void, count: usize, pitches: *const usize) -> i32 {
    if handle.is_null() || buffers.is_null() || pitches.is_null() || count > 8 {
        return BINKR_ERR_INVALID_ARG;
    }
    let pictures = core::slice::from_raw_parts(buffers.cast::<[*mut c_void; MAX_PLANES]>(), count);
    match (*handle).set_pictures(pictures, *pitches.cast()) {
        Ok(()) => BINKR_OK,
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_submit_next_frame_to(handle: BinkrHandle, picture: usize, out_ticket: *mut BinkrTicket) -> i32 {
    if handle.is_null() || out_ticket.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    give_ticket((*handle).submit_next_frame_to(picture), out_ticket)
}

#[no_mangle]
pub unsafe extern "C" fn binkr_is_finished(handle: BinkrHandle, ticket: *const BinkrTicket) -> u8 {
    (!handle.is_null() && !ticket.is_null() && (*handle).is_finished(&rust_ticket(&*ticket))) as u8
}

#[no_mangle]
pub unsafe extern "C" fn binkr_acquire_frame(handle: BinkrHandle, ticket: *const BinkrTicket, wait_cpu: u8, out_frame: *mut BinkrFrame) -> i32 {
    if handle.is_null() || ticket.is_null() || out_frame.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    match (*handle).acquire_frame(rust_ticket(&*ticket), wait_cpu != 0) {
        Ok(f) => {
            fill_frame(&mut *out_frame, &f);
            BINKR_OK
        }
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_decode_next_frame(handle: BinkrHandle, out_frame: *mut BinkrFrame) -> i32 {
    if handle.is_null() || out_frame.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    match (*handle).decode_next_frame() {
        Ok(f) => {
            fill_frame(&mut *out_frame, &f);
            BINKR_OK
        }
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_seek_frame(handle: BinkrHandle, frame_index: u32) -> i32 {
    if handle.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    match (*handle).seek_frame(frame_index) {
        Ok(()) => BINKR_OK,
        Err(e) => err_code(e),
    }
}

#[no_mangle]
pub unsafe extern "C" fn binkr_audio_track_count(handle: BinkrHandle) -> u32 {
    if handle.is_null() {
        return 0;
    }
    (*handle).info().audio_track_count
}

#[no_mangle]
pub unsafe extern "C" fn binkr_audio_track_info(handle: BinkrHandle, track_index: u32, out_info: *mut AudioTrackInfo) -> i32 {
    if handle.is_null() || out_info.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    let Some(info) = (*handle).audio_track_info(track_index as usize) else {
        return BINKR_ERR_INVALID_TRACK;
    };
    *out_info = info;
    BINKR_OK
}

#[no_mangle]
pub unsafe extern "C" fn binkr_decode_audio(handle: BinkrHandle, track_index: u32, out_pcm: *mut i16, max_samples: usize) -> isize {
    if handle.is_null() || out_pcm.is_null() {
        return BINKR_ERR_INVALID_ARG as isize;
    }
    let slice = core::slice::from_raw_parts_mut(out_pcm, max_samples);
    match (*handle).decode_audio_track(track_index as usize, slice) {
        Ok(bytes) => bytes as isize,
        Err(e) => err_code(e) as isize,
    }
}

#[no_mangle]
pub extern "C" fn binkr_count_times(on: u8) {
    count_times(on != 0);
}

#[no_mangle]
pub unsafe extern "C" fn binkr_get_times(out: *mut Times) {
    if !out.is_null() {
        *out = times();
    }
}

#[no_mangle]
pub extern "C" fn binkr_ycbcr_metal4_shader(out_len: *mut usize) -> *const c_char {
    let s = ycbcr_metal4_shader();
    if !out_len.is_null() {
        unsafe { *out_len = s.len() };
    }
    s.as_ptr() as *const c_char
}

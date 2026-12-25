//! The C API (`binkr_*`) of `include/binkr.h`.

// Every function says in the header what its pointers must be.
#![allow(clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref)]

use core::ffi::{c_char, c_void, CStr};

use crate::api::Decoder;
use crate::metal4::ycbcr_metal4_shader;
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
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct BinkrOpenConfig {
    pub backend: u32,
    pub preload_all: u8,
    pub looping: u8,
    pub pad0: u8,
    pub pad1: u8,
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
    OpenConfig { backend: BackendMode::from_u32(c.backend).unwrap_or(BackendMode::Cpu), preload_all: c.preload_all != 0, looping: c.looping != 0 }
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
    match (*handle).submit_next_frame() {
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

#[no_mangle]
pub unsafe extern "C" fn binkr_acquire_frame(handle: BinkrHandle, ticket: *const BinkrTicket, wait_cpu: u8, out_frame: *mut BinkrFrame) -> i32 {
    if handle.is_null() || ticket.is_null() || out_frame.is_null() {
        return BINKR_ERR_INVALID_ARG;
    }
    let tk = *ticket;
    let rust_ticket = FrameTicket {
        fb_slot: tk.fb_slot,
        frame_index: tk.frame_index,
        is_keyframe: tk.is_keyframe != 0,
        fence_value: if tk.has_fence != 0 { Some(tk.fence_value) } else { None },
        used_gpu: tk.used_gpu != 0,
    };
    match (*handle).acquire_frame(rust_ticket, wait_cpu != 0) {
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
pub extern "C" fn binkr_ycbcr_metal4_shader(out_len: *mut usize) -> *const c_char {
    let s = ycbcr_metal4_shader();
    if !out_len.is_null() {
        unsafe { *out_len = s.len() };
    }
    s.as_ptr() as *const c_char
}

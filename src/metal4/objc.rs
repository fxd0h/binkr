// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Zero-dependency Objective-C runtime and Metal 4 C-ABI bindings.
//!
//! Uses only Apple's system `libobjc`, `Foundation`, and `Metal` frameworks.
//! All Metal 4 selectors are verified against the macOS 27.3 SDK headers.

use core::ffi::{c_char, c_void, CStr};
use std::ffi::CString;

pub type Id = *mut c_void;
pub type Sel = *mut c_void;
pub type Class = *mut c_void;

pub const NIL: Id = core::ptr::null_mut();

/// `MTLResourceStorageModeShared = MTLStorageModeShared << MTLResourceStorageModeShift` (0).
/// Unified memory accessible to both CPU and Apple Silicon GPU with zero copies.
pub const MTL_RESOURCE_STORAGE_MODE_SHARED: usize = 0;

/// `MTLStageDispatch = 1 << 27` (verified from `MTLCommandEncoder.h`).
pub const MTL_STAGE_DISPATCH: usize = 1 << 27;

/// `MTL4VisibilityOptionDevice = 1 << 0` (verified from `MTL4CommandEncoder.h`).
pub const MTL4_VISIBILITY_OPTION_DEVICE: usize = 1 << 0;
/// `MTLDataTypeUInt`
pub const MTL_DATA_TYPE_UINT: usize = 33;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MTLSize {
    pub width: usize,
    pub height: usize,
    pub depth: usize,
}

impl MTLSize {
    #[inline(always)]
    pub const fn new(width: usize, height: usize, depth: usize) -> Self {
        Self { width, height, depth }
    }
}

#[link(name = "objc")]
extern "C" {
    pub fn objc_getClass(name: *const c_char) -> Class;
    pub fn sel_registerName(name: *const c_char) -> Sel;
    pub fn objc_msgSend();
    pub fn objc_retain(obj: Id) -> Id;
    pub fn objc_release(obj: Id);
    pub fn objc_autoreleasePoolPush() -> *mut c_void;
    pub fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "Metal", kind = "framework")]
extern "C" {
    pub fn MTLCreateSystemDefaultDevice() -> Id;
}

/// RAII wrapper for an Objective-C autorelease pool.
pub struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    #[inline(always)]
    pub fn new() -> Self {
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    #[inline(always)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_autoreleasePoolPop(self.0) };
        }
    }
}

/// RAII wrapper for a retained Objective-C object.
pub struct ObjPtr(pub Id);

unsafe impl Send for ObjPtr {}
unsafe impl Sync for ObjPtr {}

impl ObjPtr {
    #[inline(always)]
    pub fn from_retained(ptr: Id) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    #[inline(always)]
    pub fn retain_from_autoreleased(ptr: Id) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            unsafe { objc_retain(ptr) };
            Some(Self(ptr))
        }
    }

    #[inline(always)]
    pub fn as_ptr(&self) -> Id {
        self.0
    }
}

impl Drop for ObjPtr {
    #[inline(always)]
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { objc_release(self.0) };
        }
    }
}

#[inline(always)]
pub unsafe fn class(name: &[u8]) -> Class {
    debug_assert!(name.last() == Some(&0));
    objc_getClass(name.as_ptr() as *const c_char)
}

#[inline(always)]
pub unsafe fn sel(name: &[u8]) -> Sel {
    debug_assert!(name.last() == Some(&0));
    sel_registerName(name.as_ptr() as *const c_char)
}

#[inline(always)]
pub unsafe fn msg0_id(obj: Id, s: Sel) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s)
}

#[inline(always)]
pub unsafe fn msg0_void(obj: Id, s: Sel) {
    let f: unsafe extern "C" fn(Id, Sel) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s)
}

#[inline(always)]
pub unsafe fn msg0_u64(obj: Id, s: Sel) -> u64 {
    let f: unsafe extern "C" fn(Id, Sel) -> u64 = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s)
}

#[inline(always)]
pub unsafe fn msg0_usize(obj: Id, s: Sel) -> usize {
    let f: unsafe extern "C" fn(Id, Sel) -> usize = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s)
}

#[inline(always)]
pub unsafe fn msg0_ptr(obj: Id, s: Sel) -> *mut u8 {
    let f: unsafe extern "C" fn(Id, Sel) -> *mut u8 = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s)
}

#[inline(always)]
pub unsafe fn msg0_bool(obj: Id, s: Sel) -> bool {
    let f: unsafe extern "C" fn(Id, Sel) -> i8 = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s) != 0
}

#[inline(always)]
pub unsafe fn msg1_void_id(obj: Id, s: Sel, a: Id) {
    let f: unsafe extern "C" fn(Id, Sel, Id) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a)
}

#[inline(always)]
pub unsafe fn msg1_void_bool(obj: Id, s: Sel, a: bool) {
    let f: unsafe extern "C" fn(Id, Sel, i8) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a as i8)
}

#[inline(always)]
pub unsafe fn msg1_void_usize(obj: Id, s: Sel, a: usize) {
    let f: unsafe extern "C" fn(Id, Sel, usize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a)
}

#[inline(always)]
pub unsafe fn msg1_id_id(obj: Id, s: Sel, a: Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id) -> Id = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a)
}

#[inline(always)]
pub unsafe fn msg1_id_cstr(obj: Id, s: Sel, a: *const c_char) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, *const c_char) -> Id = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a)
}

#[inline(always)]
pub unsafe fn msg2_id_usize_usize(obj: Id, s: Sel, a: usize, b: usize) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, usize, usize) -> Id = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg2_id_id_err(obj: Id, s: Sel, a: Id, err: *mut Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id, *mut Id) -> Id = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, err)
}

#[inline(always)]
pub unsafe fn msg3_id_id_id_err(obj: Id, s: Sel, a: Id, b: Id, err: *mut Id) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, Id, Id, *mut Id) -> Id = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b, err)
}

#[inline(always)]
pub unsafe fn msg2_void_u64_usize(obj: Id, s: Sel, a: u64, b: usize) {
    let f: unsafe extern "C" fn(Id, Sel, u64, usize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg2_void_ptr_usize(obj: Id, s: Sel, a: *const Id, b: usize) {
    let f: unsafe extern "C" fn(Id, Sel, *const Id, usize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg2_void_id_u64(obj: Id, s: Sel, a: Id, b: u64) {
    let f: unsafe extern "C" fn(Id, Sel, Id, u64) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg2_bool_u64_u64(obj: Id, s: Sel, a: u64, b: u64) -> bool {
    let f: unsafe extern "C" fn(Id, Sel, u64, u64) -> i8 = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b) != 0
}

#[inline(always)]
pub unsafe fn msg2_void_size_size(obj: Id, s: Sel, a: MTLSize, b: MTLSize) {
    let f: unsafe extern "C" fn(Id, Sel, MTLSize, MTLSize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg3_void_usize_usize_usize(obj: Id, s: Sel, a: usize, b: usize, c: usize) {
    let f: unsafe extern "C" fn(Id, Sel, usize, usize, usize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b, c)
}

#[inline(always)]
pub unsafe fn msg1_bool_id(obj: Id, s: Sel, a: Id) -> bool {
    let f: unsafe extern "C" fn(Id, Sel, Id) -> bool = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a)
}

#[inline(always)]
pub unsafe fn msg2_void_usize_usize(obj: Id, s: Sel, a: usize, b: usize) {
    let f: unsafe extern "C" fn(Id, Sel, usize, usize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg2_void_u64_size(obj: Id, s: Sel, a: u64, b: MTLSize) {
    let f: unsafe extern "C" fn(Id, Sel, u64, MTLSize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b)
}

#[inline(always)]
pub unsafe fn msg3_void_ptr_usize_usize(obj: Id, s: Sel, a: *const c_void, b: usize, c: usize) {
    let f: unsafe extern "C" fn(Id, Sel, *const c_void, usize, usize) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b, c)
}

#[inline(always)]
pub unsafe fn responds_to_selector(obj: Id, s: Sel) -> bool {
    let f: unsafe extern "C" fn(Id, Sel, Sel) -> i8 = core::mem::transmute(objc_msgSend as *const ());
    f(obj, sel(b"respondsToSelector:\0"), s) != 0
}

#[inline(always)]
pub unsafe fn alloc_init(class_name: &[u8]) -> Option<ObjPtr> {
    let cls = class(class_name);
    if cls.is_null() {
        return None;
    }
    let raw = msg0_id(cls, sel(b"alloc\0"));
    if raw.is_null() {
        return None;
    }
    let init = msg0_id(raw, sel(b"init\0"));
    ObjPtr::from_retained(init)
}

/// Returns an autoreleased `NSString*` for the given UTF-8 string.
pub unsafe fn ns_string(s: &str) -> Id {
    let c = CString::new(s).unwrap_or_default();
    let cls = class(b"NSString\0");
    msg1_id_cstr(cls, sel(b"stringWithUTF8String:\0"), c.as_ptr())
}

/// Extracts a human-readable message from an `NSError*` if non-null.
pub unsafe fn describe_error(err: Id) -> String {
    if err.is_null() {
        return "unknown error".to_string();
    }
    let desc = msg0_id(err, sel(b"localizedDescription\0"));
    if desc.is_null() {
        return "unknown error".to_string();
    }
    let cstr = msg0_ptr(desc, sel(b"UTF8String\0")) as *const c_char;
    if cstr.is_null() {
        return "unknown error".to_string();
    }
    CStr::from_ptr(cstr).to_string_lossy().into_owned()
}

#[inline(always)]
pub unsafe fn msg0_f64(obj: Id, s: Sel) -> f64 {
    let f: unsafe extern "C" fn(Id, Sel) -> f64 = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s)
}

#[inline(always)]
pub unsafe fn msg3_void_ptr_usize_id(obj: Id, s: Sel, a: *const Id, b: usize, c: Id) {
    let f: unsafe extern "C" fn(Id, Sel, *const Id, usize, Id) = core::mem::transmute(objc_msgSend as *const ());
    f(obj, s, a, b, c)
}

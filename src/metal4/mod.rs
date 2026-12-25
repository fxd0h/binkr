// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Metal 4: buffers that CPU and GPU share, the shared event, and a runner for compute steps.
//!
//! This side knows nothing about the video format: it carries out the steps of a `gpu_plan`.
//!
//! - Unified memory (`MTLResourceStorageModeShared`): no copies between CPU and GPU
//! - One `MTLResidencySet` for each video, attached to the queue
//! - A ring of two `MTL4CommandAllocator`s, reset and not made anew
//! - One compute encoder for each submission, with barriers only where a step asks for one
//! - An `MTLSharedEvent` whose value only grows

// Thin calls into the Objective-C runtime: each needs a live object that has the selector.
#[allow(clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref, clippy::new_without_default)]
pub mod objc;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use gpu_plan::{At, Groups, Kernel, Place, Program, Step};
use objc::*;

use crate::types::MAX_PLANES;

const RING_SLOTS: usize = 2;
/// Buffers that one step can have.
const MAX_BINDINGS: usize = 16;

/// Metal 4 shader (MSL 4.0) that turns the planes of a [`crate::FrameView`] into RGB, for a game's own render and compute passes.
pub fn ycbcr_metal4_shader() -> &'static str {
    include_str!("ycbcr_sample.msl")
}

/// Shared unified-memory buffer (`MTLResourceStorageModeShared`).
pub struct SharedBuffer {
    pub obj: ObjPtr,
    pub ptr: *mut u8,
    pub gpu_addr: u64,
    pub len: usize,
}

// SAFETY: the pointer is to the memory of `obj`, which any thread may use.
unsafe impl Send for SharedBuffer {}
unsafe impl Sync for SharedBuffer {}

impl SharedBuffer {
    unsafe fn new(device: Id, len: usize) -> Option<Self> {
        let len = len.max(256);
        let raw = msg2_id_usize_usize(device, sel(b"newBufferWithLength:options:\0"), len, MTL_RESOURCE_STORAGE_MODE_SHARED);
        let obj = ObjPtr::from_retained(raw)?;
        let ptr = msg0_ptr(obj.as_ptr(), sel(b"contents\0"));
        let gpu_addr = msg0_u64(obj.as_ptr(), sel(b"gpuAddress\0"));
        if ptr.is_null() || gpu_addr == 0 {
            return None;
        }
        core::ptr::write_bytes(ptr, 0, len);
        Some(Self { obj, ptr, gpu_addr, len })
    }

    /// A buffer that somebody else made; it is kept alive. `None` if the CPU cannot reach it.
    ///
    /// # Safety
    /// `buffer` is null or an `id<MTLBuffer>`.
    pub unsafe fn of_caller(buffer: *mut core::ffi::c_void) -> Option<Self> {
        if buffer.is_null() {
            return None;
        }
        let obj = ObjPtr::from_retained(msg0_id(buffer, sel(b"retain\0")))?;
        let ptr = msg0_ptr(buffer, sel(b"contents\0"));
        let gpu_addr = msg0_u64(buffer, sel(b"gpuAddress\0"));
        let len = msg0_usize(buffer, sel(b"length\0"));
        (!ptr.is_null()).then_some(Self { obj, ptr, gpu_addr, len })
    }
}

/// Device, queue and compiler, made once for the whole program.
pub struct Metal4Context {
    pub device: ObjPtr,
    pub queue: ObjPtr,
    compiler: ObjPtr,
    /// Every pipeline is compiled once, however many videos use it.
    pipelines: Mutex<HashMap<(&'static str, Kernel), Arc<ObjPtr>>>,
}

static GLOBAL_CONTEXT: OnceLock<Option<Metal4Context>> = OnceLock::new();

impl Metal4Context {
    /// `None` if this Mac or this macOS has no Metal 4.
    pub fn global() -> Option<&'static Metal4Context> {
        GLOBAL_CONTEXT.get_or_init(|| unsafe { Self::init() }).as_ref()
    }

    unsafe fn init() -> Option<Self> {
        let _pool = AutoreleasePool::new();
        let device = ObjPtr::from_retained(MTLCreateSystemDefaultDevice())?;
        if !responds_to_selector(device.as_ptr(), sel(b"newMTL4CommandQueue\0")) {
            return None;
        }
        let queue = ObjPtr::from_retained(msg0_id(device.as_ptr(), sel(b"newMTL4CommandQueue\0")))?;
        let desc = alloc_init(b"MTL4CompilerDescriptor\0")?;
        let mut err: Id = NIL;
        let raw = msg2_id_id_err(device.as_ptr(), sel(b"newCompilerWithDescriptor:error:\0"), desc.as_ptr(), &mut err);
        Some(Self { queue, compiler: ObjPtr::from_retained(raw)?, device, pipelines: Mutex::default() })
    }

    /// The compute pipeline of a kernel in MSL 4.0 source.
    pub fn pipeline(&self, source: &'static str, kernel: &Kernel) -> Result<Arc<ObjPtr>, String> {
        let mut made = self.pipelines.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (source, kernel.clone());
        if let Some(p) = made.get(&key) {
            return Ok(p.clone());
        }
        // SAFETY: the compiler belongs to the device of this context.
        let p = Arc::new(unsafe { self.compile(source, kernel) }?);
        made.insert(key, p.clone());
        Ok(p)
    }

    unsafe fn compile(&self, source: &str, kernel: &Kernel) -> Result<ObjPtr, String> {
        let _pool = AutoreleasePool::new();
        let new = |class: &[u8]| alloc_init(class).ok_or("a Metal 4 class is missing".to_string());
        let options = new(b"MTLCompileOptions\0")?;
        // MTLLanguageVersion4_0
        msg1_void_usize(options.as_ptr(), sel(b"setLanguageVersion:\0"), 4 << 16);
        let desc = new(b"MTL4LibraryDescriptor\0")?;
        msg1_void_id(desc.as_ptr(), sel(b"setSource:\0"), ns_string(source));
        msg1_void_id(desc.as_ptr(), sel(b"setName:\0"), ns_string("binkr"));
        msg1_void_id(desc.as_ptr(), sel(b"setOptions:\0"), options.as_ptr());
        let mut err: Id = NIL;
        let raw = msg2_id_id_err(self.compiler.as_ptr(), sel(b"newLibraryWithDescriptor:error:\0"), desc.as_ptr(), &mut err);
        let library = ObjPtr::from_retained(raw).ok_or_else(|| describe_error(err))?;

        // Metal ends the program over a name that is not in the library, so ask first.
        let names = msg0_id(library.as_ptr(), sel(b"functionNames\0"));
        if !msg1_bool_id(names, sel(b"containsObject:\0"), ns_string(kernel.name)) {
            return Err(format!("no kernel {}", kernel.name));
        }
        let mut function = new(b"MTL4LibraryFunctionDescriptor\0")?;
        msg1_void_id(function.as_ptr(), sel(b"setName:\0"), ns_string(kernel.name));
        msg1_void_id(function.as_ptr(), sel(b"setLibrary:\0"), library.as_ptr());
        if !kernel.constants.is_empty() {
            let values = new(b"MTLFunctionConstantValues\0")?;
            for (index, value) in &kernel.constants {
                msg3_void_ptr_usize_usize(values.as_ptr(), sel(b"setConstantValue:type:atIndex:\0"), (value as *const u32).cast(), MTL_DATA_TYPE_UINT, *index);
            }
            let special = new(b"MTL4SpecializedFunctionDescriptor\0")?;
            msg1_void_id(special.as_ptr(), sel(b"setFunctionDescriptor:\0"), function.as_ptr());
            msg1_void_id(special.as_ptr(), sel(b"setConstantValues:\0"), values.as_ptr());
            function = special;
        }
        let desc = new(b"MTL4ComputePipelineDescriptor\0")?;
        msg1_void_id(desc.as_ptr(), sel(b"setComputeFunctionDescriptor:\0"), function.as_ptr());
        err = NIL;
        let raw =
            msg3_id_id_id_err(self.compiler.as_ptr(), sel(b"newComputePipelineStateWithDescriptor:compilerTaskOptions:error:\0"), desc.as_ptr(), NIL, &mut err);
        ObjPtr::from_retained(raw).ok_or_else(|| describe_error(err))
    }
}

/// The planes of one picture, for [`Place::Old`] and [`Place::New`].
pub type Planes<'a> = [Option<&'a SharedBuffer>; MAX_PLANES];

/// Adds up how long the GPU worked, if somebody wants to know.
pub(crate) mod gpu_time {
    use super::*;
    use core::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};

    pub static TOTAL: AtomicU64 = AtomicU64::new(0);

    #[repr(C)]
    struct Descriptor {
        reserved: usize,
        size: usize,
    }
    /// An Objective-C block without captured variables.
    #[repr(C)]
    struct Block {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: unsafe extern "C" fn(*const Block, Id),
        descriptor: &'static Descriptor,
    }
    // SAFETY: it never changes.
    unsafe impl Sync for Block {}
    extern "C" {
        static _NSConcreteGlobalBlock: [*const c_void; 32];
    }
    const BLOCK_IS_GLOBAL: i32 = 1 << 28;
    static DESCRIPTOR: Descriptor = Descriptor { reserved: 0, size: size_of::<Block>() };
    static HANDLER: Block =
        Block { isa: &raw const _NSConcreteGlobalBlock as *const c_void, flags: BLOCK_IS_GLOBAL, reserved: 0, invoke: finished, descriptor: &DESCRIPTOR };

    unsafe extern "C" fn finished(_: *const Block, feedback: Id) {
        let time = msg0_f64(feedback, sel(b"GPUEndTime\0")) - msg0_f64(feedback, sel(b"GPUStartTime\0"));
        TOTAL.fetch_add((time.max(0.0) * 1e9) as u64, Ordering::Relaxed);
    }

    /// For a commit that is to be timed; `None` while nobody counts.
    pub unsafe fn options() -> Option<ObjPtr> {
        if !bink_core::pool::COUNT_TIME.load(Ordering::Relaxed) {
            return None;
        }
        let options = alloc_init(b"MTL4CommitOptions\0")?;
        msg1_void_id(options.as_ptr(), sel(b"addFeedbackHandler:\0"), &raw const HANDLER as Id);
        Some(options)
    }
}

struct RingSlot {
    allocator: ObjPtr,
    cmd_buf: ObjPtr,
    arg_table: ObjPtr,
    /// The program's own buffers, filled by the CPU for each frame.
    own: Vec<SharedBuffer>,
    /// Event value of the submission that used the slot last.
    fence: u64,
}

/// The Metal objects of one video.
pub struct Metal4VideoState {
    ctx: &'static Metal4Context,
    residency_set: ObjPtr,
    shared_event: ObjPtr,
    fence_value: u64,
    ring_cursor: usize,
    ring: [RingSlot; RING_SLOTS],
    pipelines: Vec<Arc<ObjPtr>>,
}

impl Metal4VideoState {
    /// `None` if there is no Metal 4 here.
    pub fn new() -> Option<Self> {
        let ctx = Metal4Context::global()?;
        // SAFETY: the selectors belong to the device and the descriptors made here.
        unsafe {
            let _pool = AutoreleasePool::new();
            let dev = ctx.device.as_ptr();
            let slot = || -> Option<RingSlot> {
                let desc = alloc_init(b"MTL4ArgumentTableDescriptor\0")?;
                msg1_void_usize(desc.as_ptr(), sel(b"setMaxBufferBindCount:\0"), MAX_BINDINGS);
                let mut err: Id = NIL;
                let table = msg2_id_id_err(dev, sel(b"newArgumentTableWithDescriptor:error:\0"), desc.as_ptr(), &mut err);
                Some(RingSlot {
                    allocator: ObjPtr::from_retained(msg0_id(dev, sel(b"newCommandAllocator\0")))?,
                    cmd_buf: ObjPtr::from_retained(msg0_id(dev, sel(b"newCommandBuffer\0")))?,
                    arg_table: ObjPtr::from_retained(table)?,
                    own: Vec::new(),
                    fence: 0,
                })
            };
            let ring = [slot()?, slot()?];
            let shared_event = ObjPtr::from_retained(msg0_id(dev, sel(b"newSharedEvent\0")))?;
            let desc = alloc_init(b"MTLResidencySetDescriptor\0")?;
            let mut err: Id = NIL;
            let set = msg2_id_id_err(dev, sel(b"newResidencySetWithDescriptor:error:\0"), desc.as_ptr(), &mut err);
            let residency_set = ObjPtr::from_retained(set)?;
            msg1_void_id(ctx.queue.as_ptr(), sel(b"addResidencySet:\0"), residency_set.as_ptr());
            Some(Self { ctx, residency_set, shared_event, fence_value: 0, ring_cursor: 0, ring, pipelines: Vec::new() })
        }
    }

    /// A buffer of zeros that the GPU can reach in [`Metal4VideoState::run`].
    pub fn buffer(&self, len: usize) -> Option<SharedBuffer> {
        // SAFETY: the buffer is a new allocation of the same device as the set.
        unsafe {
            let _pool = AutoreleasePool::new();
            let buffer = SharedBuffer::new(self.ctx.device.as_ptr(), len)?;
            msg1_void_id(self.residency_set.as_ptr(), sel(b"addAllocation:\0"), buffer.obj.as_ptr());
            msg0_void(self.residency_set.as_ptr(), sel(b"commit\0"));
            Some(buffer)
        }
    }

    /// Lets the GPU reach a buffer that was made elsewhere.
    pub fn adopt(&self, buffer: &SharedBuffer) {
        // SAFETY: the set takes any allocation of its device.
        unsafe {
            msg1_void_id(self.residency_set.as_ptr(), sel(b"addAllocation:\0"), buffer.obj.as_ptr());
            msg0_void(self.residency_set.as_ptr(), sel(b"commit\0"));
        }
    }

    /// The opposite. The GPU must be done with it.
    pub fn forget(&self, buffer: &SharedBuffer) {
        // SAFETY: as above.
        unsafe {
            msg1_void_id(self.residency_set.as_ptr(), sel(b"removeAllocation:\0"), buffer.obj.as_ptr());
            msg0_void(self.residency_set.as_ptr(), sel(b"commit\0"));
        }
    }

    /// The event has this value.
    pub fn reached(&self, value: u64) -> bool {
        // SAFETY: `signaledValue` is a 64-bit property.
        unsafe { msg0_u64(self.shared_event.as_ptr(), sel(b"signaledValue\0")) >= value }
    }

    /// The `id<MTLSharedEvent>`.
    pub fn shared_event_ptr(&self) -> *mut core::ffi::c_void {
        self.shared_event.as_ptr()
    }

    /// For a picture that the CPU has finished: raises the event to its next value and returns that. All submissions before
    /// must have ended, or the event would go back.
    pub fn signal(&mut self) -> u64 {
        self.fence_value += 1;
        // SAFETY: `signaledValue` is a 64-bit property, and `usize` has 64 bits here.
        unsafe { msg1_void_usize(self.shared_event.as_ptr(), sel(b"setSignaledValue:\0"), self.fence_value as usize) };
        self.fence_value
    }

    /// Compiles the kernels of a program and makes its own buffers, a set for each ring slot. Waits for the GPU first.
    pub fn load(&mut self, program: &Program) -> Result<(), String> {
        let last = self.ring.iter().map(|s| s.fence).max().unwrap_or(0);
        if !self.wait_event(last) {
            return Err("the GPU does not finish".to_string());
        }
        let pipelines = program.kernels.iter().map(|k| self.ctx.pipeline(program.source, k)).collect::<Result<_, _>>()?;
        for i in 0..RING_SLOTS {
            let own: Option<Vec<_>> = program.own_buffers.iter().map(|&len| self.buffer(len)).collect();
            self.ring[i].own = own.ok_or("no memory for the buffers")?;
        }
        self.pipelines = pipelines;
        Ok(())
    }

    /// The program's own buffers for the next [`Metal4VideoState::run`], once the GPU no longer reads them. What an earlier
    /// frame left is still in them. `None` if the GPU does not finish.
    pub fn next_own(&mut self) -> Option<Vec<&mut [u8]>> {
        if !self.wait_event(self.ring[self.ring_cursor].fence) {
            return None;
        }
        let own = self.ring[self.ring_cursor].own.iter_mut();
        // SAFETY: each buffer has `len` bytes, is borrowed once, and the GPU is done with it.
        Some(own.map(|b| unsafe { std::slice::from_raw_parts_mut(b.ptr, b.len) }).collect())
    }

    /// Submits the steps in their order and returns the event value that marks their end. `None` if there is nothing to do, if a
    /// step names something that does not exist, or if Metal refused; nothing was submitted then.
    ///
    /// # Safety
    /// The kernels must stay inside the buffers that the steps name. The planes must live until the event has the value, and
    /// until then the CPU must not write what the steps read, nor touch what they write.
    pub unsafe fn run(&mut self, steps: &[Step], old: &Planes, new: &Planes) -> Option<u64> {
        if steps.is_empty() || !self.wait_event(self.ring[self.ring_cursor].fence) {
            return None;
        }
        let slot = &mut self.ring[self.ring_cursor];
        let address = |&At(place, offset): &At| {
            let buffer = match place {
                Place::Old(p) => old.get(p).copied().flatten(),
                Place::New(p) => new.get(p).copied().flatten(),
                Place::Own(i) => slot.own.get(i),
            };
            buffer.filter(|b| offset < b.len).map(|b| b.gpu_addr + offset as u64)
        };
        // Everything is looked up before the first command.
        let mut ready = Vec::with_capacity(steps.len());
        for step in steps {
            let addresses: Vec<u64> = step.buffers.iter().map(address).collect::<Option<_>>()?;
            if addresses.len() > MAX_BINDINGS {
                return None;
            }
            let indirect = match &step.groups {
                Groups::Fixed(_) => 0,
                Groups::Indirect(at) => address(at)?,
            };
            ready.push((step, self.pipelines.get(step.kernel)?.as_ptr(), addresses, indirect));
        }

        let _pool = AutoreleasePool::new();
        let cb = slot.cmd_buf.as_ptr();
        msg0_void(slot.allocator.as_ptr(), sel(b"reset\0"));
        msg1_void_id(cb, sel(b"beginCommandBufferWithAllocator:\0"), slot.allocator.as_ptr());
        let enc = msg0_id(cb, sel(b"computeCommandEncoder\0"));
        if enc.is_null() {
            msg0_void(cb, sel(b"endCommandBuffer\0"));
            return None;
        }
        // Command buffers of one queue can overlap: wait for what the submission before wrote.
        let barrier = |name: &[u8]| msg3_void_usize_usize_usize(enc, sel(name), MTL_STAGE_DISPATCH, MTL_STAGE_DISPATCH, MTL4_VISIBILITY_OPTION_DEVICE);
        barrier(b"barrierAfterQueueStages:beforeStages:visibilityOptions:\0");
        let table = slot.arg_table.as_ptr();
        // A selector is looked up by its name: once a frame, not once a buffer.
        let set_address = sel(b"setAddress:atIndex:\0");
        let set_pipeline = sel(b"setComputePipelineState:\0");
        let set_table = sel(b"setArgumentTable:\0");
        let set_memory = sel(b"setThreadgroupMemoryLength:atIndex:\0");
        let dispatch = sel(b"dispatchThreadgroups:threadsPerThreadgroup:\0");
        for (step, pipeline, addresses, indirect) in ready {
            if step.after_earlier {
                barrier(b"barrierAfterEncoderStages:beforeEncoderStages:visibilityOptions:\0");
            }
            for (i, address) in addresses.into_iter().enumerate() {
                msg2_void_u64_usize(table, set_address, address, i);
            }
            msg1_void_id(enc, set_pipeline, pipeline);
            // The encoder takes the table's contents at each dispatch.
            msg1_void_id(enc, set_table, table);
            for (i, &len) in step.threadgroup_memory.iter().enumerate() {
                msg2_void_usize_usize(enc, set_memory, len, i);
            }
            let [x, y, z] = step.threads_per_group;
            let per_group = MTLSize::new(x, y, z);
            match step.groups {
                Groups::Fixed([x, y, z]) => msg2_void_size_size(enc, dispatch, MTLSize::new(x, y, z), per_group),
                Groups::Indirect(_) => msg2_void_u64_size(enc, sel(b"dispatchThreadgroupsWithIndirectBuffer:threadsPerThreadgroup:\0"), indirect, per_group),
            }
        }
        msg0_void(enc, sel(b"endEncoding\0"));
        msg0_void(cb, sel(b"endCommandBuffer\0"));
        let queue = self.ctx.queue.as_ptr();
        match gpu_time::options() {
            Some(options) => msg3_void_ptr_usize_id(queue, sel(b"commit:count:options:\0"), [cb].as_ptr(), 1, options.as_ptr()),
            None => msg2_void_ptr_usize(queue, sel(b"commit:count:\0"), [cb].as_ptr(), 1),
        }
        self.fence_value += 1;
        msg2_void_id_u64(queue, sel(b"signalEvent:value:\0"), self.shared_event.as_ptr(), self.fence_value);
        slot.fence = self.fence_value;
        self.ring_cursor = (self.ring_cursor + 1) % RING_SLOTS;
        Some(self.fence_value)
    }

    /// Waits until the event has reached a value. False after five seconds.
    pub fn wait_event(&self, value: u64) -> bool {
        // SAFETY: the selector belongs to the event.
        unsafe { msg2_bool_u64_u64(self.shared_event.as_ptr(), sel(b"waitUntilSignaledValue:timeoutMS:\0"), value, 5000) }
    }
}

impl Drop for Metal4VideoState {
    fn drop(&mut self) {
        // The GPU may still be at work on objects that go away now.
        let last = self.ring.iter().map(|s| s.fence).max().unwrap_or(0);
        self.wait_event(last);
        // SAFETY: the set was added to this queue in `new`.
        unsafe { msg1_void_id(self.ctx.queue.as_ptr(), sel(b"removeResidencySet:\0"), self.residency_set.as_ptr()) };
    }
}

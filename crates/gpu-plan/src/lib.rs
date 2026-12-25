// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The border between the video format and Metal. The format side fills in this plain data and knows no Metal object; the
//! bridge (`binkr::metal4`) carries it out and knows nothing about the format.

/// Known once a file is open: what to compile and how much memory to have ready.
#[derive(Clone, Debug, Default)]
pub struct Program {
    /// MSL 4.0 source of all kernels.
    pub source: &'static str,
    pub kernels: Vec<Kernel>,
    /// Bytes of each buffer that the CPU fills for a frame. Every submission in flight has its own set.
    pub own_buffers: Vec<usize>,
}

/// One pipeline. The same function may stand here several times with other constants.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Kernel {
    pub name: &'static str,
    /// Function constants of type `uint`: index and value.
    pub constants: Vec<(usize, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// A plane of the picture before; read only.
    Old(usize),
    /// A plane of the picture that is made.
    New(usize),
    /// One of [`Program::own_buffers`].
    Own(usize),
}

/// A place and a distance in bytes from its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At(pub Place, pub usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Groups {
    Fixed([usize; 3]),
    /// Three `uint` in a buffer, which an earlier step may write.
    Indirect(At),
}

/// One dispatch.
#[derive(Clone, Debug)]
pub struct Step {
    /// Place in [`Program::kernels`].
    pub kernel: usize,
    /// For `[[buffer(0)]]`, `[[buffer(1)]]`, .., at most 16.
    pub buffers: Vec<At>,
    /// Bytes for `[[threadgroup(0)]]`, .., each a multiple of 16.
    pub threadgroup_memory: Vec<usize>,
    pub groups: Groups,
    pub threads_per_group: [usize; 3],
    /// Wait for all steps before this one in the same frame. Without it the step may run at the same time as they do.
    /// Waiting for the frame before is always done.
    pub after_earlier: bool,
}

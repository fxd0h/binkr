// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The bit string of a slice (01, 1.2): bit 0 of the first byte comes first.
//!
//! Readers call [`Bits::room`] before a piece of bounded length, then read without more checks. Near the end of the packet the rest is
//! moved to a buffer with zeros behind it, so a damaged string can run on into zeros but never outside.
use crate::Error;

/// No piece between two calls of `room` is longer: a group of four blocks is 4 x (63 x 37 + 3) bits, and a plane's pattern and DC values
/// or a macroblock's head are read in the same piece as one group.
pub const PIECE: usize = 1400;
const AHEAD: usize = 16;
pub type Tail = [u8; 2 * (PIECE + AHEAD)];

/// The place in the string. A loop copies it out and back, so that it stays in registers.
#[derive(Clone, Copy)]
pub struct Cursor {
    /// The low `have` bits are the next ones; bits above are zero or equal to what `next` holds.
    pub acc: u64,
    pub have: u32,
    pub next: *const u8,
}

pub struct Bits<'a> {
    pub at: Cursor,
    /// Pieces that start at or before this address are whole inside the packet. Null once the tail is in use.
    safe: *const u8,
    end: *const u8,
    start: *const u8,
    /// Bytes of the string before `start`.
    before: usize,
    tail: &'a mut Tail,
    _data: std::marker::PhantomData<&'a [u8]>,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8], tail: &'a mut Tail) -> Bits<'a> {
        let r = data.as_ptr_range();
        let safe = if data.len() >= PIECE + AHEAD { r.end.wrapping_sub(PIECE + AHEAD) } else { std::ptr::null() };
        Bits { at: Cursor { acc: 0, have: 0, next: r.start }, safe, end: r.end, start: r.start, before: 0, tail, _data: std::marker::PhantomData }
    }
    /// Goes on at bit `n`, from the start.
    pub fn skip(&mut self, n: usize) -> Result<(), Error> {
        let bytes = n / 8;
        if bytes > self.end as usize - self.start as usize {
            return Err(Error::PastEnd);
        }
        // SAFETY: inside the string or at its end.
        self.next = unsafe { self.start.add(bytes) };
        (self.acc, self.have) = (0, 0);
        self.room()?;
        self.fill();
        self.drop(n as u32 % 8);
        Ok(())
    }
    /// Bits used so far.
    pub fn used(&self) -> usize {
        (self.before + self.next as usize - self.start as usize) * 8 - self.have as usize
    }
    /// The next PIECE bytes can be read. An error when the string was read past its end already.
    #[inline(always)]
    pub fn room(&mut self) -> Result<(), Error> {
        if self.next <= self.safe { Ok(()) } else { self.room_at_end() }
    }
    #[cold]
    #[inline(never)]
    fn room_at_end(&mut self) -> Result<(), Error> {
        // Whole bytes that wait in `acc` go back, so that `next` is at most one byte ahead of the place.
        let back = self.have / 8;
        self.next = self.next.wrapping_sub(back as usize);
        self.have -= 8 * back;
        let keep = (1 << self.have) - 1;
        self.acc &= keep;
        if self.next > self.end {
            return Err(Error::PastEnd);
        }
        let in_tail = self.start == self.tail.as_ptr();
        if !in_tail && self.next > self.safe {
            let left = self.end as usize - self.next as usize;
            debug_assert!(left < PIECE + AHEAD);
            self.tail.fill(0);
            // SAFETY: `left` bytes from `next` are inside the packet, and fewer than the tail holds.
            unsafe { std::ptr::copy_nonoverlapping(self.next, self.tail.as_mut_ptr(), left) };
            self.before += self.next as usize - self.start as usize;
            self.start = self.tail.as_ptr();
            self.next = self.start;
            self.end = self.start.wrapping_add(left);
            self.safe = std::ptr::null();
        }
        Ok(())
    }
}

impl Cursor {
    /// At least 56 bits in `acc`. Always the same work: eight bytes are joined on, and `next` moves by those that found room whole.
    #[inline(always)]
    pub fn fill(&mut self) {
        // SAFETY: inside a piece that `room` allowed, plus eight bytes, which AHEAD covers.
        unsafe {
            let bytes = *self.next.cast::<[u8; 8]>();
            self.acc |= u64::from_le_bytes(bytes) << self.have;
            self.next = self.next.add(7 - (self.have / 8) as usize);
        }
        self.have |= 56;
    }
    #[inline(always)]
    pub fn drop(&mut self, n: u32) {
        debug_assert!(n <= self.have);
        self.acc >>= n;
        self.have -= n;
    }
    /// The next n bits (n < 32) out of those `fill` made ready.
    #[inline(always)]
    pub fn read(&mut self, n: u32) -> u32 {
        let field = self.acc as u32 & !(!0 << n);
        self.drop(n);
        field
    }
    #[inline(always)]
    pub fn flag(&mut self) -> bool {
        self.read(1) == 1
    }
    /// Counts bits equal to `bit` up to the first other one, at most `most`; does not use them up.
    #[inline(always)]
    pub fn count(&self, bit: bool, most: u32) -> u32 {
        let v = if bit { !self.acc } else { self.acc };
        (v | 1 << most).trailing_zeros()
    }}

impl<'a> Bits<'a> {
    /// The same tail for another string.
    pub fn restart(self, data: &'a [u8]) -> Bits<'a> {
        Bits::new(data, self.tail)
    }
}
impl std::ops::Deref for Bits<'_> {
    type Target = Cursor;
    #[inline(always)]
    fn deref(&self) -> &Cursor {
        &self.at
    }
}
impl std::ops::DerefMut for Bits<'_> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut Cursor {
        &mut self.at
    }
}

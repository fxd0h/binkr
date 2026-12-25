// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Decoder for Bink Audio packets (cosine transform, second coefficient revision) on Apple Silicon.
//!
//! Open a [`Decoder`] with rate, channels and [`Revision`]; then one packet in, interleaved 16-bit samples
//! out. All memory is taken at the opening, none per packet.
//!
//! ```
//! use packet_audio::{Decoder, Revision, DEFAULT_MAX_BYTES};
//!
//! let mut decoder = Decoder::open(48_000, 2, Revision::Second)?;
//! let mut samples = vec![0i16; DEFAULT_MAX_BYTES / 2];
//!
//! // A packet as it stands in the file, without the container's length in front. This one announces
//! // 7680 bytes of sound and holds nothing else but zeros: 1920 silent samples for each channel.
//! let mut packet = vec![0u8; 400];
//! packet[..4].copy_from_slice(&7680u32.to_le_bytes());
//!
//! let told = decoder.decode(&packet, &mut samples)?;
//! assert_eq!(told.samples, 3840);
//! assert!(samples[..told.samples].iter().all(|&v| v == 0));
//! # Ok::<(), packet_audio::Error>(())
//! ```
//!
//! # After a jump
//!
//! The only memory between packets is the tail of the last block (1/16 of its length, 2.7 ms at 48 kHz),
//! which is faded into the start of the next one. The format says nothing about jumps; this crate
//! defines three ways, and the caller picks one:
//!
//! * **[`Decoder::reset`], then the new packet** (the normal way): its first 1/16 block comes out without a
//!   fade, everything after it is the same as in unbroken playing. Nothing of the old place is heard.
//! * **`reset`, then the packet before the new one with its sound thrown away, then the new one:** every
//!   sample is the same as in unbroken playing.
//! * **No `reset`:** the old place fades into the new one over these 2.7 ms.
//!
//! A packet's sound does not belong to the frame that carries it: files send it ahead (0.76 s in the clips
//! known). It starts where the sound of all packets before it ends; [`Decoder::samples_in`] gives the length
//! of each without decoding.
//!
//! "§" in the comments of the source is a section of the format description that this crate was
//! written from (see README).

#![warn(missing_docs)]

#[doc(hidden)]
#[allow(missing_docs)]
pub mod compose;
#[cfg(target_arch = "aarch64")]
mod coefs;
#[cfg(target_arch = "aarch64")]
mod decoder;
#[doc(hidden)]
#[allow(missing_docs)]
pub mod format;
#[doc(hidden)]
#[allow(missing_docs)]
pub mod plain;
#[doc(hidden)]
#[allow(missing_docs)]
pub mod tracks;
#[cfg(target_arch = "aarch64")]
#[doc(hidden)]
#[allow(missing_docs)]
pub mod transform;

#[cfg(target_arch = "aarch64")]
pub use decoder::Decoder;
pub use format::{Decoded, Error, Revision, Setup, DEFAULT_MAX_BYTES};

/// Faults that the tests put into the fast decoder, to see that they are caught.
#[cfg(feature = "faults")]
#[doc(hidden)]
#[allow(missing_docs)]
pub mod faults {
    use std::cell::Cell;
    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Fault {
        None,
        /// Bands start two coefficients late.
        BandShift,
        /// Sign bits are also taken for magnitudes of zero.
        SignOfZero,
        /// The overlap rounds to nearest instead of down.
        FadeRounds,
        /// Channel 1 uses the weights of channel 0.
        FadeSameWeights,
        /// X[0] has weight one half.
        HalfDc,
        /// No padding to 32 bits after a block.
        NoPadding,
        /// One transform factor is off by a thousandth.
        Factor,
        /// Huge values stick to +32767.
        HugePositive,
        /// A refused channel keeps what was read before.
        KeepRefused,
    }
    thread_local!(static ACTIVE: Cell<Fault> = const { Cell::new(Fault::None) });
    pub fn set(f: Fault) {
        ACTIVE.with(|a| a.set(f));
    }
    pub(crate) fn on(f: Fault) -> bool {
        ACTIVE.with(|a| a.get() == f)
    }
}

/// `fault!(Name)` is `false` at compile time unless the crate is built for the fault tests.
#[allow(unused_macros)]
macro_rules! fault {
    ($name:ident) => {{
        #[cfg(feature = "faults")]
        let hit = crate::faults::on(crate::faults::Fault::$name);
        #[cfg(not(feature = "faults"))]
        let hit = false;
        hit
    }};
}
#[allow(unused_imports)]
pub(crate) use fault;

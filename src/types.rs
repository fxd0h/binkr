//! The public types of `binkr`.

use core::ffi::c_void;
use core::fmt;

pub const MAX_PLANES: usize = 5;

pub const IDX_LUMA: usize = 0;
/// The first chroma plane of the file is red, the second blue: checked against the reference with real files.
pub const IDX_CHROMA_R: usize = 1;
pub const IDX_CHROMA_B: usize = 2;
pub const IDX_ALPHA: usize = 3;
pub const IDX_HDR: usize = 4;

// Flags of the file header. The slice bits, the alpha bit and the second coding of the sound are in the format
// description; the two marked "unseen" were never met in a file.
/// Unseen.
pub(crate) const HDR_FLAG_HDR: u32 = 0x0000_0004;
/// Unseen.
pub(crate) const HDR_FLAG_CUSTOM_CS: u32 = 0x0001_0000;
pub(crate) const HDR_FLAG_AUDIO2: u32 = 0x0004_0000;
pub(crate) const HDR_FLAG_ALPHA: u32 = 0x0010_0000;

// ---------- Public `binkr` API Types ----------

/// Where a decoder should do its work; chosen at opening or between any two frames.
/// The pictures are the same in all modes. The CPU always reads the bits of the packet. `Decoder::backend_in_use` and
/// `FrameTicket::used_gpu` say what was really used.
#[repr(u32)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackendMode {
    /// CPU only (default). The pictures lie in ordinary memory.
    Cpu = 0,
    /// All planes are drawn on the GPU.
    Metal4 = 1,
    /// Luma, alpha and HDR on the GPU, chroma on the CPU, at the same time.
    Hybrid = 2,
    /// Light frames on the CPU, key frames and heavy frames as `Metal4`.
    Adaptive = 3,
}

impl BackendMode {
    pub fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Cpu),
            1 => Some(Self::Metal4),
            2 => Some(Self::Hybrid),
            3 => Some(Self::Adaptive),
            _ => None,
        }
    }

    /// Resolves backend mode from `BINKR_BACKEND`, `BINKR_HYBRID`, or `BINKR_USE_METAL4`.
    pub fn from_env() -> Self {
        if let Ok(v) = std::env::var("BINKR_BACKEND") {
            match v.trim().to_ascii_lowercase().as_str() {
                "hybrid" => return Self::Hybrid,
                "adaptive" | "auto" => return Self::Adaptive,
                "metal4" | "gpu" | "metal" => return Self::Metal4,
                "cpu" | "neon" => return Self::Cpu,
                _ => {}
            }
        }
        if let Ok(v) = std::env::var("BINKR_HYBRID") {
            let l = v.trim().to_ascii_lowercase();
            if l == "1" || l == "true" || l == "yes" || l == "on" {
                return Self::Hybrid;
            }
        }
        if let Ok(v) = std::env::var("BINKR_USE_METAL4") {
            let l = v.trim().to_ascii_lowercase();
            if l == "1" || l == "true" || l == "yes" || l == "on" {
                return Self::Metal4;
            }
        }
        Self::Cpu
    }
}

/// Configuration passed to `Decoder::open` / `Decoder::from_bytes`.
#[derive(Clone, Copy, Debug)]
pub struct OpenConfig {
    pub backend: BackendMode,
    pub preload_all: bool,
    pub looping: bool,
}

impl Default for OpenConfig {
    fn default() -> Self {
        Self { backend: BackendMode::Cpu, preload_all: false, looping: false }
    }
}

/// Stream metadata returned by `Decoder::info`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct VideoInfo {
    pub width: u32,
    pub height: u32,
    pub buf_width: u32,
    pub buf_height: u32,
    pub fps_num: u32,
    pub fps_den: u32,
    pub frame_count: u32,
    pub has_alpha: bool,
    pub has_hdr: bool,
    pub audio_track_count: u32,
    pub max_hdr_nits: f32,
    pub hdr_exposure: f32,
}

/// Metadata for an audio track embedded in the stream.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct AudioTrackInfo {
    pub id: u32,
    pub sample_rate: u32,
    pub channels: u16,
    /// The second coding of the sound, by the file's header flags. The first one cannot be decoded.
    pub is_bink_audio2: bool,
    pub max_packet_bytes: u32,
}

/// Zero-copy view of one decoded planar image buffer (CPU slice + optional Metal 4 handles).
pub struct PlaneView<'a> {
    pub data: &'a [u8],
    pub width: u32,
    pub height: u32,
    pub pitch: usize,
    /// Objective-C `id<MTLBuffer>` (`MTLResourceStorageModeShared`), or null when the picture is in ordinary memory.
    pub mtl_buffer: *mut c_void,
    /// Metal GPU virtual address (`MTLGPUAddress`), or `0` when the picture is in ordinary memory.
    pub gpu_address: u64,
}

/// Synchronization primitive exported for zero-wait GPU→GPU handoff.
///
/// A Metal 4 game queue can call `waitForEvent(shared_event, fence_value)`
/// directly without stalling the CPU.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FrameGpuSync {
    /// Objective-C `id<MTLSharedEvent>`.
    pub shared_event: *mut c_void,
    /// The event has this value once the picture is finished. It only grows.
    pub fence_value: u64,
}

/// Borrowed view of a decoded video frame.
pub struct FrameView<'a> {
    pub frame_index: u32,
    pub is_keyframe: bool,
    pub y: PlaneView<'a>,
    pub cr: PlaneView<'a>,
    pub cb: PlaneView<'a>,
    pub alpha: Option<PlaneView<'a>>,
    pub hdr: Option<PlaneView<'a>>,
    pub gpu_sync: Option<FrameGpuSync>,
}

/// Ticket returned by `Decoder::submit_next_frame`. It is good until two more frames were submitted.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct FrameTicket {
    pub fb_slot: usize,
    pub frame_index: u32,
    pub is_keyframe: bool,
    pub fence_value: Option<u64>,
    /// The GPU does a part of the decoding.
    pub used_gpu: bool,
}

/// Error type returned by `binkr` operations.
#[derive(Clone, Debug)]
pub enum BinkrError {
    Io(String),
    InvalidHeader,
    UnsupportedFormat,
    DecodeFailed,
    InvalidTrack,
    EndOfStream,
    MetalUnavailable,
}

impl fmt::Display for BinkrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
            Self::InvalidHeader => write!(f, "invalid container header"),
            Self::UnsupportedFormat => write!(f, "unsupported video format"),
            Self::DecodeFailed => write!(f, "frame decode failed"),
            Self::InvalidTrack => write!(f, "invalid audio track index"),
            Self::EndOfStream => write!(f, "end of stream"),
            Self::MetalUnavailable => write!(f, "Metal 4 backend unavailable"),
        }
    }
}

impl std::error::Error for BinkrError {}

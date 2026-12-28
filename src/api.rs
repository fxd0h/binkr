// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! The Rust API: opening, frames, sound, subtitles.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::ops::Range;
use std::path::Path;

use crate::io::{file_length, DataSource, Reader, LENGTH_HEAD};
use crate::metal4::{Metal4VideoState, SharedBuffer};
use crate::subtitles::SubtitleTrack;
use crate::types::*;

/// Most output bytes of one sound packet that a track entry can allow.
const MOST_PACKET_SOUND: usize = 1 << 24;

struct AlignedPlane {
    ptr: *mut u8,
    layout: Layout,
}

// SAFETY: the only owner of its memory.
unsafe impl Send for AlignedPlane {}

impl AlignedPlane {
    fn new(size: usize) -> Option<Self> {
        let layout = Layout::from_size_align(size.max(64), 64).ok()?;
        // SAFETY: the size is not 0.
        let ptr = unsafe { alloc_zeroed(layout) };
        (!ptr.is_null()).then_some(Self { ptr, layout })
    }
}

impl Drop for AlignedPlane {
    fn drop(&mut self) {
        // SAFETY: from `alloc_zeroed` with this layout.
        unsafe { dealloc(self.ptr, self.layout) };
    }
}

/// The samples of one plane, in ordinary memory or in a Metal buffer that CPU and GPU share.
enum PlaneMemory {
    Own(AlignedPlane, usize),
    Shared(SharedBuffer, usize),
}

impl PlaneMemory {
    fn parts(&self) -> (*mut u8, usize) {
        match self {
            Self::Own(p, len) => (p.ptr, *len),
            Self::Shared(b, len) => (b.ptr, *len),
        }
    }
    fn shared(&self) -> Option<&SharedBuffer> {
        match self {
            Self::Own(..) => None,
            Self::Shared(b, _) => Some(b),
        }
    }
    fn bytes(&self) -> &[u8] {
        let (ptr, len) = self.parts();
        // SAFETY: both kinds hold at least `len` initialised bytes.
        unsafe { std::slice::from_raw_parts(ptr, len) }
    }
    fn bytes_mut(&mut self) -> &mut [u8] {
        let (ptr, len) = self.parts();
        // SAFETY: as above, and `self` is borrowed alone.
        unsafe { std::slice::from_raw_parts_mut(ptr, len) }
    }
}

/// One of the pictures: two, or as many as the caller gave.
#[derive(Default)]
struct Slot {
    planes: [Option<PlaneMemory>; MAX_PLANES],
    /// What the core said about this picture, so that it can leave alone what did not change.
    held: Option<u32>,
    /// Which frame it is.
    frame: Option<u32>,
    /// The event has this value once the picture is finished. `None` if it always was.
    fence: Option<u64>,
}

struct AudioTrack {
    info: AudioTrackInfo,
    /// `None` for tracks in a coding that is not supported.
    decoder: Option<packet_audio::Decoder>,
}

/// Decoder for one Bink 2 file.
pub struct Decoder {
    info: VideoInfo,
    config: OpenConfig,
    source: DataSource,
    setup: bink_core::Setup,
    /// Decodes on the CPU or plans for the GPU, with one count of pictures for both.
    core: bink_gpu::Decoder,
    steps: Vec<gpu_plan::Step>,
    /// Position and key mark (bit 0) of each frame, and the end.
    frame_table: Vec<u32>,
    audio_tracks: Vec<AudioTrack>,
    subtitles: SubtitleTrack,

    /// The frame read last, when the source is a file.
    packet: Vec<u8>,
    /// Where it stands; its sound can still be asked for.
    last_frame: Range<u64>,
    pcm: Vec<i16>,
    /// The sound packet read last for `decode_sound`, whose it is, and where it stands.
    sound: Vec<u8>,
    sound_at: Option<(u32, usize, Range<u64>)>,

    slots: Vec<Slot>,
    pitches: [usize; MAX_PLANES],
    metal4: Option<Metal4VideoState>,
    /// The slot of the picture decoded last, from which the next one is predicted.
    current_slot: usize,
    next_frame_idx: u32,
    /// What decoded the frame submitted last.
    in_use: BackendMode,
}

/// The picture before and the one to be made, of both only the planes in `which`: the GPU may be at work on the others.
fn views<'a>(slots: &'a mut [Slot], [old, new]: [usize; 2], pitch: [usize; MAX_PLANES], which: &[usize]) -> (bink_core::Views<'a>, bink_core::ViewsMut<'a>) {
    let [old, new] = slots.get_disjoint_mut([old, new]).expect("two pictures that exist");
    let old = &*old;
    let (mut from, mut to): ([&[u8]; MAX_PLANES], [&mut [u8]; MAX_PLANES]) = Default::default();
    for (p, (old, new)) in old.planes.iter().zip(&mut new.planes).enumerate().filter(|(p, _)| which.contains(p)) {
        from[p] = old.as_ref().map_or(&[], PlaneMemory::bytes);
        to[p] = new.as_mut().map_or(&mut [], PlaneMemory::bytes_mut);
    }
    (bink_core::Views { planes: from, pitch }, bink_core::ViewsMut { planes: to, pitch })
}

/// Reads the header, one little-endian word after another.
struct Header<'a> {
    source: &'a mut DataSource,
    at: u64,
    size: u64,
}

impl Header<'_> {
    /// `n` words. Checked against the size of the file before any memory is taken.
    fn words(&mut self, n: u64) -> Result<Vec<u32>, BinkrError> {
        let end = self.at + 4 * n;
        if end > self.size {
            return Err(BinkrError::InvalidHeader);
        }
        let (range, mut buf) = (self.at..end, Vec::new());
        self.source.load(&range, &mut buf)?;
        self.at = end;
        let bytes = self.source.bytes(&range, &buf);
        Ok(bytes.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes(*b)).collect())
    }
}

/// The next length word and that many bytes; both are taken off the front of `rest`.
fn take_sound<'a>(rest: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, after) = rest.split_first_chunk::<4>()?;
    let (sound, after) = after.split_at_checked(u32::from_le_bytes(*len) as usize)?;
    *rest = after;
    Some(sound)
}

/// Decodes a packet into `out`, by way of `spare` if there is too little room. Gives the bytes written.
fn decode_pcm(decoder: &mut packet_audio::Decoder, sound: &[u8], spare: &mut Vec<i16>, out: &mut [i16]) -> Result<usize, BinkrError> {
    let failed = |_| BinkrError::DecodeFailed;
    let samples = decoder.samples_in(sound).map_err(failed)?;
    if out.len() >= samples {
        decoder.decode(sound, out).map_err(failed)?;
        return Ok(2 * samples);
    }
    spare.resize(spare.len().max(samples), 0);
    decoder.decode(sound, spare).map_err(failed)?;
    out.copy_from_slice(&spare[..out.len()]);
    Ok(2 * out.len())
}

/// The part `video` of the frame that was loaded last.
fn video_bytes<'a>(source: &'a DataSource, frame: &Range<u64>, buf: &'a [u8], video: &Range<u64>) -> &'a [u8] {
    &source.bytes(frame, buf)[(video.start - frame.start) as usize..]
}

/// `Adaptive`: above this many bytes the GPU takes the frame. Measured on an M5 Pro: around here one frame alone is finished about as soon
/// either way, the GPU way costs less CPU time, and with two frames in flight it is clearly faster. Below, the CPU alone is better.
const HEAVY_PACKET: u64 = 17_000;

impl Decoder {
    /// Opens a Bink 2 file.
    pub fn open<P: AsRef<Path>>(path: P, config: OpenConfig) -> Result<Self, BinkrError> {
        let (source, size) = DataSource::open_file(path.as_ref(), config.preload_all)?;
        Self::init(source, size, config)
    }

    /// Opens a Bink 2 file that is already in memory.
    pub fn from_bytes(data: Vec<u8>, config: OpenConfig) -> Result<Self, BinkrError> {
        let (source, size) = DataSource::from_bytes(data);
        Self::init(source, size, config)
    }

    /// Opens a Bink 2 file whose bytes come from `reader`. Its length is taken from the header.
    pub fn from_reader(reader: Box<dyn Reader>, config: OpenConfig) -> Result<Self, BinkrError> {
        let (source, size) = DataSource::reader(reader)?;
        Self::init(source, size, config)
    }

    /// Opens a Bink 2 file that lies in memory and uses it in place, without a copy. Without `len` its length is taken from the header.
    ///
    /// # Safety
    /// The bytes (at least eight without `len`, and as many as the header says) can be read, and nobody writes to them, until the
    /// decoder is dropped.
    pub unsafe fn from_memory(data: *const u8, len: Option<usize>, config: OpenConfig) -> Result<Self, BinkrError> {
        let len = match len {
            Some(len) => len,
            None => file_length(std::slice::from_raw_parts(data, LENGTH_HEAD)).ok_or(BinkrError::UnsupportedFormat)? as usize,
        };
        let (source, size) = DataSource::lent(data, len);
        Self::init(source, size, config)
    }

    fn init(mut source: DataSource, size: u64, config: OpenConfig) -> Result<Self, BinkrError> {
        let mut header = Header { source: &mut source, at: 0, size };
        let head = header.words(11)?;
        let [b'K', b'B', b'2', revision] = head[0].to_le_bytes() else {
            return Err(BinkrError::UnsupportedFormat);
        };
        let (frames, width, height, flags, tracks) = (head[2], head[5], head[6], head[9], head[10]);
        if frames == 0 || width == 0 || height == 0 {
            return Err(BinkrError::InvalidHeader);
        }
        let (has_alpha, has_hdr) = (flags & HDR_FLAG_ALPHA != 0, flags & HDR_FLAG_HDR != 0);
        let setup = bink_core::Setup { width: width as usize, height: height as usize, revision, flags, alpha: has_alpha, hdr: has_hdr };
        // Also sets the limits of the size, before any memory is taken for pictures.
        let layout = bink_core::Layout::new(&setup).map_err(|_| BinkrError::UnsupportedFormat)?;
        if revision >= b'j' {
            header.words(1)?;
        }
        let (mut max_hdr_nits, mut hdr_exposure) = (0.0, 1.0);
        if has_hdr {
            let w = header.words(3)?;
            (max_hdr_nits, hdr_exposure) = (f32::from_bits(w[0]), f32::from_bits(w[1]));
        } else if flags & HDR_FLAG_CUSTOM_CS != 0 {
            header.words(6)?;
        }

        let entries = header.words(3 * u64::from(tracks))?;
        let n = tracks as usize;
        let is_bink_audio2 = flags & HDR_FLAG_AUDIO2 != 0;
        let audio_tracks: Vec<_> = (0..n)
            .map(|t| {
                let (most, format, id) = (entries[t], entries[n + t], entries[2 * n + t]);
                let info = AudioTrackInfo { id, sample_rate: format & 0xffff, channels: 1 + (format >> 29 & 1) as u16, is_bink_audio2, max_packet_bytes: most };
                let cosine = format >> 28 & 1 == 1;
                let decoder = (cosine && is_bink_audio2).then(|| {
                    packet_audio::Decoder::new(packet_audio::Setup {
                        max_bytes: (most as usize).clamp(packet_audio::DEFAULT_MAX_BYTES, MOST_PACKET_SOUND),
                        ..packet_audio::Setup::new(info.sample_rate, info.channels.into())
                    })
                });
                AudioTrack { info, decoder: decoder.and_then(Result::ok) }
            })
            .collect();
        let frame_table = header.words(u64::from(frames) + 1)?;

        let info = VideoInfo {
            width,
            height,
            buf_width: layout.drawn_width as u32,
            buf_height: layout.drawn_height as u32,
            fps_num: head[7].max(1),
            fps_den: head[8].max(1),
            frame_count: frames,
            has_alpha: has_alpha && !config.leave_out_alpha,
            has_hdr,
            audio_track_count: tracks,
            max_hdr_nits,
            hdr_exposure,
        };
        let mut decoder = Self {
            info,
            config,
            source,
            setup,
            steps: Vec::new(),
            core: bink_gpu::Decoder::new(setup).map_err(|_| BinkrError::UnsupportedFormat)?,
            frame_table,
            audio_tracks,
            subtitles: SubtitleTrack::default(),
            packet: Vec::new(),
            last_frame: 0..0,
            pcm: Vec::new(),
            sound: Vec::new(),
            sound_at: None,
            slots: vec![Slot::default(), Slot::default()],
            pitches: std::array::from_fn(|p| layout.good_pitch(p)),
            metal4: None,
            current_slot: 0,
            next_frame_idx: 0,
            in_use: BackendMode::Cpu,
        };
        // Without Metal 4 the pictures are in ordinary memory: `PlaneView::mtl_buffer` is null then.
        if config.backend == BackendMode::Cpu || !decoder.move_to_shared_buffers() {
            decoder.make_planes(|len| Some(PlaneMemory::Own(AlignedPlane::new(len)?, len))).ok_or(BinkrError::DecodeFailed)?;
        }
        Ok(decoder)
    }

    /// Replaces the memory of both pictures and keeps what is in them.
    fn make_planes(&mut self, make: impl Fn(usize) -> Option<PlaneMemory>) -> Option<()> {
        let exists = [true, true, true, self.setup.alpha, self.setup.hdr];
        let layout = self.core.layout();
        let mut fresh: [[Option<PlaneMemory>; MAX_PLANES]; 2] = Default::default();
        for (slot, fresh) in self.slots.iter().zip(&mut fresh) {
            for p in (0..MAX_PLANES).filter(|&p| exists[p]) {
                let mut plane = make(self.pitches[p] * layout.rows(p))?;
                if let Some(old) = &slot.planes[p] {
                    plane.bytes_mut().copy_from_slice(old.bytes());
                }
                fresh[p] = Some(plane);
            }
        }
        for (slot, fresh) in self.slots.iter_mut().zip(fresh) {
            slot.planes = fresh;
        }
        Some(())
    }

    /// False if there is no Metal 4 here. Nothing has changed then.
    fn move_to_shared_buffers(&mut self) -> bool {
        let Some(mut metal) = Metal4VideoState::new() else { return false };
        if !bink_gpu::program(&self.setup).is_ok_and(|program| metal.load(&program).is_ok()) {
            return false;
        }
        // Pictures in buffers of the caller stay there.
        if self.slots[0].planes[0].as_ref().is_some_and(|p| p.shared().is_some()) {
            self.shared_planes().for_each(|b| metal.adopt(b));
            self.metal4 = Some(metal);
            return true;
        }
        let done = self.make_planes(|len| Some(PlaneMemory::Shared(metal.buffer(len)?, len))).is_some();
        if done {
            self.metal4 = Some(metal);
        }
        done
    }

    fn shared_planes(&self) -> impl Iterator<Item = &SharedBuffer> {
        self.slots.iter().flat_map(|s| s.planes.iter().flatten().filter_map(PlaneMemory::shared))
    }

    /// The bytes a row and the rows that a plane of a picture must have at least, see [`Decoder::set_pictures`]. More rows than are shown.
    /// `None` for planes that are not decoded.
    pub fn picture_layout(&self, plane: usize) -> Option<(usize, usize)> {
        let exists = [true, true, true, self.setup.alpha, self.setup.hdr];
        let layout = self.core.layout();
        (*exists.get(plane)?).then(|| (layout.columns(plane), layout.rows(plane)))
    }

    /// Decodes from now on into Metal buffers of the caller, `id<MTLBuffer>` with shared storage: 2 to 8 pictures of five planes, in the
    /// order luma, Cr, Cb, alpha, HDR. So a texture over such a buffer shows the picture without a copy, in every mode.
    ///
    /// Every plane that has a [`Decoder::picture_layout`] needs a buffer of its pitch times its rows. The pitch is a multiple of 64. The last
    /// picture is copied into picture 0, so that decoding goes on; tickets from before are refused. After an error nothing has changed.
    ///
    /// Choose with [`Decoder::submit_next_frame_to`] which picture is written; without it they are used in turn.
    ///
    /// # Safety
    /// The buffers are shared Metal buffers of the default device, each for one plane only. The decoder keeps them alive. Nobody else writes to them,
    /// and nobody reads a picture while it is written.
    pub unsafe fn set_pictures(&mut self, pictures: &[[*mut std::ffi::c_void; MAX_PLANES]], pitches: [usize; MAX_PLANES]) -> Result<(), BinkrError> {
        if !(2..=8).contains(&pictures.len()) {
            return Err(BinkrError::BadPlane);
        }
        let mut fresh = vec![];
        for picture in pictures {
            let mut slot = Slot::default();
            for (p, &buffer) in picture.iter().enumerate() {
                let Some((columns, rows)) = self.picture_layout(p) else { continue };
                let len = pitches[p].checked_mul(rows).filter(|_| pitches[p] >= columns && pitches[p] % 64 == 0).ok_or(BinkrError::BadPlane)?;
                let buffer = SharedBuffer::of_caller(buffer).filter(|b| b.len >= len).ok_or(BinkrError::BadPlane)?;
                slot.planes[p] = Some(PlaneMemory::Shared(buffer, len));
            }
            fresh.push(slot);
        }
        self.wait_for_pictures()?;
        let old = &self.slots[self.current_slot];
        for p in 0..MAX_PLANES {
            if let (Some((columns, _)), Some(from), Some(to)) = (self.picture_layout(p), &old.planes[p], &mut fresh[0].planes[p]) {
                for (to, from) in to.bytes_mut().chunks_mut(pitches[p]).zip(from.bytes().chunks(self.pitches[p])) {
                    to[..columns].copy_from_slice(&from[..columns]);
                }
            }
        }
        if let Some(metal) = &self.metal4 {
            self.shared_planes().for_each(|b| metal.forget(b));
        }
        self.slots = fresh;
        self.current_slot = 0;
        self.pitches = pitches;
        self.core.set_pitches(pitches);
        if let Some(metal) = &self.metal4 {
            self.shared_planes().for_each(|b| metal.adopt(b));
        }
        Ok(())
    }

    /// How many pictures there are.
    pub fn picture_count(&self) -> usize {
        self.slots.len()
    }

    /// The picture of a ticket is finished; without waiting. False also for a picture that is no longer there.
    pub fn is_finished(&self, ticket: &FrameTicket) -> bool {
        let there = self.slots.get(ticket.fb_slot).is_some_and(|s| s.frame == Some(ticket.frame_index));
        there && self.metal4.as_ref().zip(ticket.fence_value).is_none_or(|(metal, value)| metal.reached(value))
    }

    pub fn info(&self) -> &VideoInfo {
        &self.info
    }

    /// The mode that was chosen. What does the work is told by [`Decoder::backend_in_use`].
    pub fn backend(&self) -> BackendMode {
        self.config.backend
    }

    /// What really decoded the frame submitted last: `Cpu`, `Metal4` or `Hybrid`. `Cpu` before the first frame.
    ///
    /// It differs from [`Decoder::backend`] for the light frames of `Adaptive`, and where there is no Metal 4.
    pub fn backend_in_use(&self) -> BackendMode {
        self.in_use
    }

    /// Where the next frame is to be decoded: `Cpu`, `Metal4` or `Hybrid`.
    fn way(&self, key: bool, packet: u64) -> BackendMode {
        match self.config.backend {
            _ if self.metal4.is_none() => BackendMode::Cpu,
            BackendMode::Adaptive if key || packet > HEAVY_PACKET => BackendMode::Metal4,
            BackendMode::Adaptive => BackendMode::Cpu,
            chosen => chosen,
        }
    }

    /// Until the GPU no longer writes to either picture.
    fn wait_for_pictures(&mut self) -> Result<(), BinkrError> {
        for slot in &mut self.slots {
            if let (Some(value), Some(metal)) = (slot.fence, &self.metal4) {
                if !metal.wait_event(value) {
                    return Err(BinkrError::DecodeFailed);
                }
            }
            slot.fence = None;
        }
        Ok(())
    }

    /// Chooses another mode, between any two frames.
    ///
    /// The first change away from `Cpu` moves both pictures into shared Metal buffers, where they stay. Addresses taken
    /// from a [`FrameView`] before that are no longer good; tickets are.
    pub fn set_backend(&mut self, mode: BackendMode) -> Result<(), BinkrError> {
        if mode != BackendMode::Cpu && self.metal4.is_none() && !self.move_to_shared_buffers() {
            return Err(BinkrError::MetalUnavailable);
        }
        self.config.backend = mode;
        Ok(())
    }

    pub fn audio_tracks(&self) -> Vec<AudioTrackInfo> {
        self.audio_tracks.iter().map(|t| t.info).collect()
    }

    pub fn audio_track_info(&self, index: usize) -> Option<AudioTrackInfo> {
        self.audio_tracks.get(index).map(|t| t.info)
    }

    /// Takes the subtitles of an SRT file, in place of those that were there.
    pub fn load_subtitles<P: AsRef<Path>>(&mut self, path: P) -> Result<(), BinkrError> {
        let text = std::fs::read_to_string(path).map_err(|e| BinkrError::Io(e.to_string()))?;
        self.set_subtitles(&text);
        Ok(())
    }

    /// The same from a text in the form of an SRT file. Entries that cannot be read are left out.
    pub fn set_subtitles(&mut self, srt: &str) {
        self.subtitles = SubtitleTrack::parse_srt(srt);
    }

    /// The subtitle to show at a time. Nothing before [`Decoder::load_subtitles`] or [`Decoder::set_subtitles`].
    pub fn subtitle_at(&self, time_ms: u32) -> Option<&str> {
        self.subtitles.text_at(time_ms)
    }

    /// The first time after `time_ms` at which [`Decoder::subtitle_at`] gives something else.
    pub fn next_subtitle_change(&self, time_ms: u32) -> Option<u32> {
        self.subtitles.next_change(time_ms)
    }

    /// The next frame to submit. The pictures are right from the first key frame on. The sound starts anew, except with
    /// `separate_sound`.
    pub fn seek_frame(&mut self, frame_index: u32) -> Result<(), BinkrError> {
        if frame_index >= self.info.frame_count {
            return Err(BinkrError::EndOfStream);
        }
        self.next_frame_idx = frame_index;
        if !self.config.separate_sound {
            self.restart_sound();
        }
        Ok(())
    }

    /// The next packet of sound is not faded into the one before it: for a new position of the sound.
    pub fn restart_sound(&mut self) {
        self.audio_tracks.iter_mut().filter_map(|t| t.decoder.as_mut()).for_each(|d| d.reset());
    }

    /// Decodes the next frame and returns a ticket for it. The pictures are used in turn, so a frame can be
    /// submitted while the one before it is still shown.
    ///
    /// If the frame cannot be read or decoded, the position stays where it is; [`Decoder::seek_frame`] skips the frame.
    /// The next frame is then predicted from the last good picture.
    pub fn submit_next_frame(&mut self) -> Result<FrameTicket, BinkrError> {
        self.submit_next_frame_to((self.current_slot + 1) % self.slots.len())
    }

    /// The same into a picture of your choice, `FrameTicket::fb_slot` afterwards. The picture decoded last is refused ([`BinkrError::BadPlane`]): the new
    /// one is predicted from it.
    pub fn submit_next_frame_to(&mut self, picture: usize) -> Result<FrameTicket, BinkrError> {
        let target = picture;
        if target >= self.slots.len() || target == self.current_slot {
            return Err(BinkrError::BadPlane);
        }
        if self.next_frame_idx >= self.info.frame_count {
            if !self.config.looping {
                return Err(BinkrError::EndOfStream);
            }
            self.next_frame_idx = 0;
        }
        let index = self.next_frame_idx;
        if index == 0 && !self.config.separate_sound {
            self.restart_sound();
        }
        let (from, to) = (self.frame_table[index as usize], self.frame_table[index as usize + 1]);
        let key = from & 1 == 1;
        let range = u64::from(from & !1)..u64::from(to & !1);
        self.last_frame = 0..0;
        if range.end < range.start {
            return Err(BinkrError::DecodeFailed);
        }
        self.source.load(&range, &mut self.packet)?;
        self.last_frame = range;

        let mut video = self.source.bytes(&self.last_frame, &self.packet);
        for _ in &self.audio_tracks {
            take_sound(&mut video).ok_or(BinkrError::DecodeFailed)?;
        }
        let video = self.last_frame.end - video.len() as u64..self.last_frame.end;

        // Forgotten first: after an error the picture is unfinished.
        self.slots[target].frame = None;
        let held = self.slots[target].held.take();
        let mut way = self.way(key, self.last_frame.end - self.last_frame.start);
        if way != BackendMode::Cpu && !self.decode_on_gpu(&video, key, target, held, way == BackendMode::Hybrid)? {
            way = BackendMode::Cpu;
        }
        if way == BackendMode::Cpu {
            self.wait_for_pictures()?;
            let packet = video_bytes(&self.source, &self.last_frame, &self.packet, &video);
            let (old, new) = views(&mut self.slots, [self.current_slot, target], self.pitches, &[0, 1, 2, 3, 4]);
            let serial = self.core.decode(packet, key, old, new, held).map_err(|_| BinkrError::DecodeFailed)?;
            let shared = self.config.backend != BackendMode::Cpu;
            let slot = &mut self.slots[target];
            slot.held = Some(serial);
            slot.fence = self.metal4.as_mut().filter(|_| shared).map(|m| m.signal());
        }
        let slot = &mut self.slots[target];
        slot.frame = Some(index);
        self.in_use = way;
        self.current_slot = target;
        self.next_frame_idx = index + 1;
        Ok(FrameTicket { fb_slot: target, frame_index: index, is_keyframe: key, fence_value: slot.fence, used_gpu: way != BackendMode::Cpu })
    }

    /// Reads the packet and lets the GPU draw it, with the chroma planes on the CPU at the same time if asked. False if the frame
    /// has more coefficients than the GPU's buffers hold; nothing was submitted then.
    fn decode_on_gpu(&mut self, video: &Range<u64>, key: bool, target: usize, held: Option<u32>, chroma_on_cpu: bool) -> Result<bool, BinkrError> {
        let failed = BinkrError::DecodeFailed;
        let Some(metal) = &mut self.metal4 else { return Ok(false) };
        let packet = video_bytes(&self.source, &self.last_frame, &self.packet, video);
        let mut own = metal.next_own().ok_or(failed.clone())?;
        let planned = self.core.plan(packet, key, chroma_on_cpu, &mut own, &mut self.steps).map_err(|_| failed.clone())?;
        let bink_gpu::Planned::Steps(serial) = planned else { return Ok(false) };
        let planes = |s: usize| self.slots[s].planes.each_ref().map(|p| p.as_ref().and_then(PlaneMemory::shared));
        // SAFETY: the kernels stay inside the planes and buffers of the program. Both pictures live as long as `metal`, which waits for
        // the GPU when it goes. Until the event has the value, the CPU touches only planes that the steps do not: `views`
        // below gives out the chroma planes alone, everything else waits first.
        let value = unsafe { metal.run(&self.steps, &planes(self.current_slot), &planes(target)) }.ok_or(failed.clone())?;
        self.slots[target].fence = Some(value);
        if chroma_on_cpu {
            // The frame before may have its chroma from the GPU, or read there what is overwritten now.
            if self.in_use == BackendMode::Metal4 && !self.slots[self.current_slot].fence.is_none_or(|v| metal.wait_event(v)) {
                return Err(failed);
            }
            let (old, new) = views(&mut self.slots, [self.current_slot, target], self.pitches, &[IDX_CHROMA_R, IDX_CHROMA_B]);
            self.core.chroma(old, new, held).map_err(|_| failed)?;
        }
        self.slots[target].held = Some(serial);
        Ok(true)
    }

    /// The picture of a ticket, without a copy. A ticket is refused (`DecodeFailed`) once its picture was overwritten.
    ///
    /// With `wait_cpu` the call returns when the picture is finished. Without it, `gpu_sync` says for which value of which
    /// event a Metal queue has to wait. [`PlaneView::data`] must
    /// not be read then: the GPU may still be drawing.
    pub fn acquire_frame(&mut self, ticket: FrameTicket, wait_cpu: bool) -> Result<FrameView<'_>, BinkrError> {
        let slot = self.slots.get(ticket.fb_slot).filter(|s| s.frame == Some(ticket.frame_index)).ok_or(BinkrError::DecodeFailed)?;
        let sync = self.metal4.as_ref().zip(ticket.fence_value);
        if let (true, Some((metal, value))) = (wait_cpu, sync) {
            if !metal.wait_event(value) {
                return Err(BinkrError::DecodeFailed);
            }
        }
        let (w, h) = (self.info.width, self.info.height);
        let plane = |p: usize| {
            let memory = slot.planes[p].as_ref()?;
            let (width, height) = if bink_core::chroma(p) == 1 { (w.div_ceil(2), h.div_ceil(2)) } else { (w, h) };
            let pitch = self.pitches[p];
            let (mtl_buffer, gpu_address) = match memory {
                PlaneMemory::Own(..) => (std::ptr::null_mut(), 0),
                PlaneMemory::Shared(b, _) => (b.obj.as_ptr(), b.gpu_addr),
            };
            Some(PlaneView { data: &memory.bytes()[..pitch * height as usize], width, height, pitch, mtl_buffer, gpu_address })
        };
        let always = |p| plane(p).ok_or(BinkrError::DecodeFailed);
        Ok(FrameView {
            frame_index: ticket.frame_index,
            is_keyframe: ticket.is_keyframe,
            y: always(IDX_LUMA)?,
            cr: always(IDX_CHROMA_R)?,
            cb: always(IDX_CHROMA_B)?,
            alpha: plane(IDX_ALPHA).filter(|_| self.info.has_alpha),
            hdr: plane(IDX_HDR),
            gpu_sync: sync.map(|(metal, fence_value)| FrameGpuSync { shared_event: metal.shared_event_ptr(), fence_value }),
        })
    }

    /// Decodes the next frame and gives its picture.
    pub fn decode_next_frame(&mut self) -> Result<FrameView<'_>, BinkrError> {
        let ticket = self.submit_next_frame()?;
        self.acquire_frame(ticket, true)
    }

    /// Copies the picture of a ticket into memory of the caller, the whole drawn size: `buf_width` x `buf_height` of [`VideoInfo`], half
    /// of both for chroma. Waits until the picture is finished.
    ///
    /// The decoder predicts from its own pictures. It keeps no address of `to`, so each frame can go somewhere else, and
    /// the memory is the caller's again when the call returns. Bytes between the end of a row and the next row are not touched.
    /// Planes that the file does not have are left alone. A plane that is too small gives [`BinkrError::BadPlane`], and nothing is written.
    ///
    /// The planes are written one after the other, row by row. A GPU or another thread that sees the same memory must not read it before the
    /// call returns, or it gets rows of two pictures and the colour of the one before.
    pub fn copy_frame(&mut self, ticket: FrameTicket, to: &mut PlanesMut) -> Result<(), BinkrError> {
        let slot = self.slots.get(ticket.fb_slot).filter(|s| s.frame == Some(ticket.frame_index)).ok_or(BinkrError::DecodeFailed)?;
        let there = [true, true, true, self.info.has_alpha, self.info.has_hdr];
        let size = |p: usize| (self.info.buf_width as usize >> bink_core::chroma(p), self.info.buf_height as usize >> bink_core::chroma(p));
        for (p, plane) in to.planes.iter().enumerate().filter(|(p, _)| there[*p]) {
            let (width, height) = size(p);
            let fits = |t: &PlaneMut| t.pitch >= width && t.pitch.checked_mul(height - 1).and_then(|n| n.checked_add(width)).is_some_and(|n| n <= t.data.len());
            if !plane.as_ref().is_none_or(fits) {
                return Err(BinkrError::BadPlane);
            }
        }
        if let Some((metal, value)) = self.metal4.as_ref().zip(ticket.fence_value) {
            if !metal.wait_event(value) {
                return Err(BinkrError::DecodeFailed);
            }
        }
        for (p, plane) in to.planes.iter_mut().enumerate().filter(|(p, _)| there[*p]) {
            let (Some(plane), Some(from)) = (plane, &slot.planes[p]) else { continue };
            let (width, height) = size(p);
            for (new, old) in plane.data.chunks_mut(plane.pitch).zip(from.bytes().chunks(self.pitches[p])).take(height) {
                new[..width].copy_from_slice(&old[..width]);
            }
        }
        Ok(())
    }

    /// Decodes the next frame and puts its picture into memory of the caller, see [`Decoder::copy_frame`].
    pub fn decode_next_frame_into(&mut self, to: &mut PlanesMut) -> Result<FrameTicket, BinkrError> {
        let ticket = self.submit_next_frame()?;
        self.copy_frame(ticket, to)?;
        Ok(ticket)
    }

    /// If the frame can be decoded without the ones before it. False beyond the end.
    pub fn is_key_frame(&self, frame: u32) -> bool {
        frame < self.info.frame_count && self.frame_table[frame as usize] & 1 == 1
    }

    /// The last key frame that is not after `frame`: where decoding has to start for it.
    pub fn key_frame_before(&self, frame: u32) -> Option<u32> {
        (0..=frame.min(self.info.frame_count - 1)).rev().find(|&f| self.is_key_frame(f))
    }

    /// The key frame with the smallest distance from `frame`, before or after it; of two the earlier one.
    pub fn nearest_key_frame(&self, frame: u32) -> Option<u32> {
        let after = (frame..self.info.frame_count).find(|&f| self.is_key_frame(f));
        match (self.key_frame_before(frame), after) {
            (Some(b), Some(a)) => Some(if a - frame < frame - b { a } else { b }),
            (b, a) => b.or(a),
        }
    }

    /// How to turn the samples into RGB. See [`Decoder::custom_colour`] for files that bring their own numbers.
    pub fn colour_factors(&self) -> ColourFactors {
        if self.setup.flags & HDR_FLAG_FULL_RANGE != 0 {
            ColourFactors::FULL
        } else {
            ColourFactors::LIMITED
        }
    }

    /// The header says that the file brings its own colour numbers. No such file was seen and their meaning is not known, so
    /// [`Decoder::colour_factors`] gives the usual ones.
    pub fn custom_colour(&self) -> bool {
        self.setup.flags & HDR_FLAG_CUSTOM_CS != 0
    }

    /// Finds the sound packet of a frame and makes it ready. Reads nothing of the picture, and nothing twice in a row.
    fn load_sound(&mut self, frame: u32, track: usize) -> Result<(), BinkrError> {
        if track >= self.audio_tracks.len() {
            return Err(BinkrError::InvalidTrack);
        }
        if frame >= self.info.frame_count {
            return Err(BinkrError::EndOfStream);
        }
        if self.sound_at.as_ref().is_some_and(|s| (s.0, s.1) == (frame, track)) {
            return Ok(());
        }
        self.sound_at = None;
        let mut at = u64::from(self.frame_table[frame as usize] & !1);
        let end = u64::from(self.frame_table[frame as usize + 1] & !1);
        for t in 0..=track {
            let word = at..at + 4;
            if word.end > end {
                return Err(BinkrError::DecodeFailed);
            }
            self.source.load(&word, &mut self.sound)?;
            let len = self.source.bytes(&word, &self.sound).first_chunk().map_or(0, |b| u32::from_le_bytes(*b));
            let packet = word.end..word.end + u64::from(len);
            if packet.end > end {
                return Err(BinkrError::DecodeFailed);
            }
            if t == track {
                self.source.load(&packet, &mut self.sound)?;
                self.sound_at = Some((frame, track, packet));
                break;
            }
            at = packet.end;
        }
        Ok(())
    }

    /// How many samples [`Decoder::decode_sound`] will give, those of all channels counted.
    pub fn sound_samples(&mut self, frame: u32, track: usize) -> Result<usize, BinkrError> {
        self.load_sound(frame, track)?;
        let decoder = self.audio_tracks[track].decoder.as_ref().ok_or(BinkrError::UnsupportedFormat)?;
        let Some((_, _, range)) = &self.sound_at else { return Err(BinkrError::DecodeFailed) };
        decoder.samples_in(self.source.bytes(range, &self.sound)).map_err(|_| BinkrError::DecodeFailed)
    }

    /// Decodes the sound of any frame without its picture, and returns the number of **bytes** written.
    ///
    /// Meant for `separate_sound`: the sound can run ahead, and the picture can seek or loop meanwhile. Ask for the frames
    /// in their order, each once. Before another position call [`Decoder::restart_sound`]. Samples without room are lost, so ask
    /// [`Decoder::sound_samples`] first.
    pub fn decode_sound(&mut self, frame: u32, track: usize, out_pcm: &mut [i16]) -> Result<usize, BinkrError> {
        self.load_sound(frame, track)?;
        let Some((_, _, range)) = &self.sound_at else { return Err(BinkrError::DecodeFailed) };
        let sound = self.source.bytes(range, &self.sound);
        let decoder = self.audio_tracks[track].decoder.as_mut().ok_or(BinkrError::UnsupportedFormat)?;
        decode_pcm(decoder, sound, &mut self.pcm, out_pcm)
    }

    /// Decodes the sound that came with the frame submitted last, as interleaved 16-bit samples, and returns the number of
    /// **bytes** written. Samples for which `out_pcm` has no room are lost.
    ///
    /// Call it once a frame, for every frame: the end of a packet is faded into the start of the next. The first
    /// packet of a file is long, since the sound runs ahead of the picture. Damaged packets give silence where they
    /// cannot be read. Tracks in a coding that is not supported give [`BinkrError::UnsupportedFormat`].
    pub fn decode_audio_track(&mut self, track_index: usize, out_pcm: &mut [i16]) -> Result<usize, BinkrError> {
        let track = self.audio_tracks.get_mut(track_index).ok_or(BinkrError::InvalidTrack)?;
        let decoder = track.decoder.as_mut().ok_or(BinkrError::UnsupportedFormat)?;
        let mut rest = self.source.bytes(&self.last_frame, &self.packet);
        if self.last_frame.is_empty() {
            return Ok(0);
        }
        let mut sound: &[u8] = &[];
        for _ in 0..=track_index {
            sound = take_sound(&mut rest).ok_or(BinkrError::DecodeFailed)?;
        }
        decode_pcm(decoder, sound, &mut self.pcm, out_pcm)
    }
}

// SPDX-License-Identifier: GPL-3.0-only
// Copyright (C) 2026 fxd0h <weimaraner@gmail.com>

//! Subtitles from an SRT file.

use std::ffi::CString;

#[derive(Clone)]
pub struct SubtitleEntry {
    pub start_ms: u32,
    pub end_ms: u32,
    pub text: CString,
}

#[derive(Default)]
pub struct SubtitleTrack {
    pub entries: Vec<SubtitleEntry>,
}

fn parse_timestamp(s: &str) -> Option<u32> {
    let s = s.trim();
    let (hms, ms_str) = s.split_once([',', '.'])?;
    let mut parts = hms.split(':');
    let h: u32 = parts.next()?.trim().parse().ok()?;
    let m: u32 = parts.next()?.trim().parse().ok()?;
    let sec: u32 = parts.next()?.trim().parse().ok()?;
    let ms: u32 = ms_str.trim().chars().take(3).collect::<String>().parse().ok()?;
    h.checked_mul(60)?.checked_add(m)?.checked_mul(60)?.checked_add(sec)?.checked_mul(1000)?.checked_add(ms)
}

impl SubtitleTrack {
    pub fn parse_srt(content: &str) -> Self {
        let mut entries = Vec::new();
        let normalized = content.trim_start_matches('\u{feff}').replace("\r\n", "\n").replace('\r', "\n");
        for block in normalized.split("\n\n") {
            let mut lines = block.lines().map(|l| l.trim()).filter(|l| !l.is_empty());
            let first = match lines.next() {
                Some(l) => l,
                None => continue,
            };
            let timing = if first.contains("-->") {
                first
            } else {
                match lines.next() {
                    Some(l) if l.contains("-->") => l,
                    _ => continue,
                }
            };
            let (s_str, e_str) = match timing.split_once("-->") {
                Some(p) => p,
                None => continue,
            };
            let (start_ms, end_ms) = match (parse_timestamp(s_str), parse_timestamp(e_str)) {
                (Some(a), Some(b)) => (a, b),
                _ => continue,
            };
            let text_joined: String = lines.collect::<Vec<_>>().join("\n");
            if let Ok(cstr) = CString::new(text_joined) {
                entries.push(SubtitleEntry { start_ms, end_ms, text: cstr });
            }
        }
        Self { entries }
    }

    /// The text to show at a time. A subtitle is shown from its start up to, but not including, its end. Where two
    /// overlap, the one that started later is shown.
    pub fn text_at(&self, time_ms: u32) -> Option<&str> {
        let shown = self.entries.iter().filter(|e| (e.start_ms..e.end_ms).contains(&time_ms));
        shown.max_by_key(|e| e.start_ms)?.text.to_str().ok()
    }

    /// The first time after `time_ms` at which another text, or none, is to be shown.
    pub fn next_change(&self, time_ms: u32) -> Option<u32> {
        let now = self.text_at(time_ms);
        let mut times: Vec<u32> = self.entries.iter().flat_map(|e| [e.start_ms, e.end_ms]).filter(|&t| t > time_ms).collect();
        times.sort_unstable();
        times.into_iter().find(|&t| self.text_at(t) != now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT: &str = "\u{feff}1\r\n00:00:01,000 --> 00:00:02,500\r\nFirst\r\nline two\r\n\r\n\
        2\n00:00:04.000 --> 00:00:08.000\nLong\n\n\
        3\n00:00:05,000 --> 00:00:06,000\nShort\n\n\
        4\n00:00:09,000 --> 00:00:08,000\nEnds before it starts\n\n\
        99999999:00:00,000 --> 99999999:00:01,000\nToo late\n\nnot a subtitle\n";

    #[test]
    fn text_for_a_time() {
        let t = SubtitleTrack::parse_srt(SRT);
        assert_eq!(t.entries.len(), 4);
        let want = [(0, None), (999, None), (1000, Some("First\nline two")), (2499, Some("First\nline two")), (2500, None)];
        let overlap = [(4000, Some("Long")), (5000, Some("Short")), (5999, Some("Short")), (6000, Some("Long")), (8000, None), (8500, None), (u32::MAX, None)];
        for (time, text) in want.into_iter().chain(overlap) {
            assert_eq!(t.text_at(time), text, "{time} ms");
        }
        assert_eq!(SubtitleTrack::default().text_at(0), None);
    }

    #[test]
    fn changes_in_order() {
        let t = SubtitleTrack::parse_srt(SRT);
        let all: Vec<u32> = std::iter::successors(t.next_change(0), |&at| t.next_change(at)).collect();
        assert_eq!(all, [1000, 2500, 4000, 5000, 6000, 8000]);
        assert_eq!(SubtitleTrack::default().next_change(0), None);
    }
}

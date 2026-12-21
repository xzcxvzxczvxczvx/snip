//! In-memory rolling buffer of already-encoded video/audio samples.
//!
//! This is the heart of "save the last N seconds": the encoder pushes
//! compressed samples in here continuously; old ones past the window are
//! dropped. Saving = drain a copy and mux it to an .mp4. Because samples are
//! already H.264-compressed, even a 5-minute buffer is only tens of MB of RAM
//! and saving is near-instant (no re-encode).

use std::collections::VecDeque;

pub struct Sample {
    pub data: Vec<u8>,
    pub pts_100ns: i64, // presentation timestamp, 100ns units (MF native)
    pub keyframe: bool,
    pub is_audio: bool,
}

pub struct RingBuffer {
    samples: VecDeque<Sample>,
    window_100ns: i64,
}

impl RingBuffer {
    pub fn new(window_seconds: u32) -> Self {
        RingBuffer {
            samples: VecDeque::new(),
            window_100ns: window_seconds as i64 * 10_000_000,
        }
    }

    pub fn push(&mut self, s: Sample) {
        let newest = s.pts_100ns;
        self.samples.push_back(s);
        // Drop anything older than the window, but never drop below the first
        // keyframe still inside the window (decoder needs it).
        let cutoff = newest - self.window_100ns;
        while self.samples.len() > 1 {
            let front = &self.samples[0];
            if front.pts_100ns >= cutoff { break; }
            // keep dropping only up to the next video keyframe boundary
            if !front.is_audio && front.keyframe {
                if self.samples.iter().skip(1).any(|x| !x.is_audio && x.keyframe && x.pts_100ns < cutoff) {
                    self.samples.pop_front();
                } else { break; }
            } else {
                self.samples.pop_front();
            }
        }
    }

    /// Copy the buffered samples for muxing, trimmed to start at the earliest
    /// keyframe so the clip is decodable.
    pub fn snapshot(&self) -> Vec<&Sample> {
        let start = self.samples.iter()
            .position(|s| !s.is_audio && s.keyframe)
            .unwrap_or(0);
        self.samples.iter().skip(start).collect()
    }

    pub fn duration_seconds(&self) -> f64 {
        match (self.samples.front(), self.samples.back()) {
            (Some(a), Some(b)) => (b.pts_100ns - a.pts_100ns) as f64 / 10_000_000.0,
            _ => 0.0,
        }
    }
}

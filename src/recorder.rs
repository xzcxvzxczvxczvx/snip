//! The always-on recorder: pulls captured GPU frames and writes them into a
//! ring of short mp4 segments via the GPU encoder. On `save()` the recent
//! segments are stitched into one clip (the "last N seconds").
//!
//! Segment rotation gives each clip a clean keyframe-aligned start (each new
//! SinkWriter emits an IDR), and the on-disk ring keeps RAM flat even for long
//! 5-minute buffers.

use crate::audio::{self, AudioCapture};
use crate::capture::{self, Capturer};
use crate::config::Config;
use crate::mux;
use std::path::PathBuf;
use std::time::Instant;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Media::MediaFoundation::{
    IMFDXGIDeviceManager, IMFSinkWriter, MFCreateDXGIDeviceManager, MFStartup, MFSTARTUP_FULL,
    MF_VERSION,
};

const SEGMENT_SECONDS: u32 = 3;

pub struct Recorder {
    cap: Box<dyn Capturer>,
    dm: IMFDXGIDeviceManager,
    width: u32,
    height: u32,
    fps: u32,
    bitrate: u32,
    replay_seconds: u32,
    segment_100ns: i64,
    ring_size: u64,
    buffer_dir: PathBuf,
    output_dir: PathBuf,
    writer: Option<(IMFSinkWriter, u32)>,
    seg_index: u64,
    seg_start: i64,
    start: Instant,
    frame_count: i64,
    last_tex: Option<ID3D11Texture2D>,
    audio: Option<AudioCapture>,
    audio_stream: Option<u32>,
    audio_base: Option<i64>,
}

impl Recorder {
    pub fn new(cfg: &Config) -> windows::core::Result<Self> {
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL)? };

        let cap = capture::start(&cfg.capture, cfg.fps)?;
        let (width, height) = cap.dimensions();
        let device = cap.device();

        let mut token = 0u32;
        let mut dm: Option<IMFDXGIDeviceManager> = None;
        unsafe {
            MFCreateDXGIDeviceManager(&mut token, &mut dm)?;
        }
        let dm = dm.unwrap();
        unsafe { dm.ResetDevice(&device, token)? };

        let ring_size =
            (cfg.replay_seconds as u64).div_ceil(SEGMENT_SECONDS as u64) + 2;
        // Per-process buffer dir so multiple running instances can't clobber
        // each other's segment files (which corrupts the saved clip).
        let buffer_dir =
            std::env::temp_dir().join(format!("snip_buffer_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&buffer_dir);
        std::fs::create_dir_all(&buffer_dir).ok();
        std::fs::create_dir_all(&cfg.output_dir).ok();

        let audio = AudioCapture::start(cfg.system_audio, cfg.mic);

        Ok(Recorder {
            cap,
            dm,
            width,
            height,
            fps: cfg.fps,
            bitrate: cfg.bitrate_mbps,
            replay_seconds: cfg.replay_seconds,
            segment_100ns: SEGMENT_SECONDS as i64 * 10_000_000,
            ring_size,
            buffer_dir,
            output_dir: cfg.output_dir.clone(),
            writer: None,
            seg_index: 0,
            seg_start: 0,
            start: Instant::now(),
            frame_count: 0,
            last_tex: None,
            audio,
            audio_stream: None,
            audio_base: None,
        })
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn seg_path(&self, index: u64) -> PathBuf {
        self.buffer_dir.join(format!("seg_{:03}.mp4", index % self.ring_size))
    }

    fn open_segment(&mut self) -> windows::core::Result<()> {
        let path = self.seg_path(self.seg_index);
        if let Some(a) = &self.audio {
            let (w, v, astream) = mux::open_segment_writer_av(
                &path, &self.dm, self.width, self.height, self.fps, self.bitrate, &a.format,
            )?;
            self.writer = Some((w, v));
            self.audio_stream = Some(astream);
        } else {
            let w = mux::open_segment_writer(&path, &self.dm, self.width, self.height, self.fps, self.bitrate)?;
            self.writer = Some(w);
            self.audio_stream = None;
        }
        self.audio_base = None;
        Ok(())
    }

    /// Call frequently. Grabs one captured frame (if any) and writes it to the
    /// current segment, rotating segments on the time boundary.
    pub fn pump(&mut self) {
        // Take the freshest captured frame; if the screen didn't change, reuse
        // the last one so the output keeps a steady real-time cadence.
        if let Some(frame) = self.cap.next_frame() {
            self.last_tex = Some(frame.texture);
        }
        let tex = match &self.last_tex {
            Some(t) => t.clone(),
            None => return, // nothing captured yet
        };

        // Emit at most one frame per real 1/fps interval, with a uniform pts that
        // tracks wall-clock time — smooth playback, correct duration.
        let interval = 10_000_000i64 / self.fps as i64;
        let now = self.start.elapsed().as_nanos() as i64 / 100;
        if (self.frame_count + 1) * interval > now {
            return;
        }
        let pts = self.frame_count * interval;
        self.frame_count += 1;

        if self.writer.is_none() {
            self.seg_start = pts;
            if self.open_segment().is_err() {
                return;
            }
        } else if pts - self.seg_start >= self.segment_100ns {
            if let Some((w, _)) = self.writer.take() {
                unsafe { let _ = w.Finalize(); };
            }
            self.seg_index += 1;
            self.seg_start = pts;
            if self.open_segment().is_err() {
                return;
            }
        }

        if let Some((w, stream)) = &self.writer {
            let _ = mux::write_texture_sample(w, *stream, &tex, pts - self.seg_start, interval);
        }

        // Interleave any captured audio into the current segment, rebasing each
        // segment's audio timeline to start near 0.
        if self.audio.is_some() {
            let chunks = self.audio.as_ref().unwrap().drain();
            let rate = self.audio.as_ref().unwrap().format.sample_rate as i64;
            let ba = self.audio.as_ref().unwrap().format.block_align.max(1) as i64;
            if let (Some((w, _)), Some(astream)) = (&self.writer, self.audio_stream) {
                for (pcm, t) in chunks {
                    if self.audio_base.is_none() {
                        self.audio_base = Some(t);
                    }
                    let rel = (t - self.audio_base.unwrap()).max(0);
                    let frames = pcm.len() as i64 / ba;
                    let adur = frames * 10_000_000 / rate;
                    let _ = mux::write_audio_sample(w, astream, &pcm, rel, adur);
                }
            }
        }
    }

    /// Stitch the recent segments into one clip in the output dir. Returns the
    /// saved path. (Finalizes the in-progress segment first so it's included.)
    pub fn save(&mut self) -> windows::core::Result<PathBuf> {
        // Close the current segment so it's complete on disk, then start a fresh one.
        if let Some((w, _)) = self.writer.take() {
            unsafe { let _ = w.Finalize(); };
        }

        let needed = (self.replay_seconds as u64).div_ceil(SEGMENT_SECONDS as u64);
        let last = self.seg_index; // index of the segment we just finalized
        let first = last.saturating_sub(needed.saturating_sub(1));
        let mut segs: Vec<PathBuf> = (first..=last)
            .map(|i| self.seg_path(i))
            .filter(|p| p.exists())
            .collect();
        // Continue recording into the next segment from the current clock pos.
        let interval = 10_000_000i64 / self.fps as i64;
        self.seg_index += 1;
        self.seg_start = self.frame_count * interval;
        let _ = self.open_segment();

        if segs.is_empty() {
            return Err(windows::core::Error::empty());
        }
        // Dedup ring-wrap collisions (same file from two indices) — keep order.
        segs.dedup();

        crate::logln!("save: stitching {} segment(s):", segs.len());
        for s in &segs {
            let sz = std::fs::metadata(s).map(|m| m.len()).unwrap_or(0);
            crate::logln!("  {} ({} bytes)", s.display(), sz);
        }

        let out = self
            .output_dir
            .join(format!("Replay_{}.mp4", timestamp()));
        mux::concat_segments(&segs, &out, self.fps)?;
        Ok(out)
    }
}

fn timestamp() -> String {
    // Unique per save: milliseconds since the Unix epoch. Clips never collide.
    use std::time::{SystemTime, UNIX_EPOCH};
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("{ms}")
}

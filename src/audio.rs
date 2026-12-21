//! Audio capture via WASAPI.
//!
//! A background thread captures the default render endpoint in loopback mode
//! (game/desktop sound) — or the mic — as PCM and queues it with timestamps.
//! The recorder drains the queue and feeds it to the segment's AAC stream; the
//! SinkWriter inserts a resampler so float mix-format audio is accepted directly.
//!
//! v1 captures one source (system audio preferred). Mixing system + mic is a
//! later addition.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};

#[derive(Clone, Copy)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub is_float: bool,
    pub block_align: u16,
}

type Queue = Arc<Mutex<VecDeque<(Vec<u8>, i64)>>>;

pub struct AudioCapture {
    queue: Queue,
    pub format: AudioFormat,
    running: Arc<AtomicBool>,
}

impl AudioCapture {
    /// Start capturing. Returns None if disabled or device init fails (recorder
    /// then proceeds video-only).
    pub fn start(system: bool, mic: bool) -> Option<Self> {
        if !system && !mic {
            return None;
        }
        let loopback = system || !mic; // prefer system/game audio
        let queue: Queue = Arc::new(Mutex::new(VecDeque::new()));
        let running = Arc::new(AtomicBool::new(true));
        let (fmt_tx, fmt_rx) = mpsc::channel::<AudioFormat>();

        let q = queue.clone();
        let r = running.clone();
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            if let Err(e) = capture_loop(loopback, &q, &r, &fmt_tx) {
                crate::logln!("[audio] capture stopped: {e:?}");
            }
        });

        match fmt_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(format) => Some(AudioCapture { queue, format, running }),
            Err(_) => {
                running.store(false, Ordering::SeqCst);
                crate::logln!("[audio] no device / init timed out — recording video only");
                None
            }
        }
    }

    /// Take all queued PCM chunks (bytes, time_100ns).
    pub fn drain(&self) -> Vec<(Vec<u8>, i64)> {
        let mut q = self.queue.lock().unwrap();
        q.drain(..).collect()
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

unsafe fn capture_loop(
    loopback: bool,
    queue: &Queue,
    running: &Arc<AtomicBool>,
    fmt_tx: &mpsc::Sender<AudioFormat>,
) -> windows::core::Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = if loopback {
        enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?
    } else {
        enumerator.GetDefaultAudioEndpoint(eCapture, eConsole)?
    };
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let pwfx = client.GetMixFormat()?;
    let wfx = &*pwfx;
    let format = AudioFormat {
        sample_rate: wfx.nSamplesPerSec,
        channels: wfx.nChannels,
        bits: wfx.wBitsPerSample,
        is_float: wfx.wBitsPerSample == 32,
        block_align: wfx.nBlockAlign,
    };

    let flags = if loopback { AUDCLNT_STREAMFLAGS_LOOPBACK } else { 0 };
    client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 10_000_000, 0, pwfx, None)?;
    let capture: IAudioCaptureClient = client.GetService()?;
    client.Start()?;
    let _ = fmt_tx.send(format);

    let sample_rate = format.sample_rate as i64;
    let block_align = format.block_align as usize;
    let mut frame_pos: i64 = 0;

    while running.load(Ordering::SeqCst) {
        std::thread::sleep(std::time::Duration::from_millis(8));
        loop {
            let packet = capture.GetNextPacketSize()?;
            if packet == 0 {
                break;
            }
            let mut pdata: *mut u8 = std::ptr::null_mut();
            let mut num_frames: u32 = 0;
            let mut bflags: u32 = 0;
            capture.GetBuffer(&mut pdata, &mut num_frames, &mut bflags, None, None)?;
            let bytes = num_frames as usize * block_align;
            let time = frame_pos * 10_000_000 / sample_rate;
            let chunk = if bflags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || pdata.is_null() {
                vec![0u8; bytes]
            } else {
                std::slice::from_raw_parts(pdata, bytes).to_vec()
            };
            queue.lock().unwrap().push_back((chunk, time));
            frame_pos += num_frames as i64;
            capture.ReleaseBuffer(num_frames)?;
        }
    }
    let _ = client.Stop();
    Ok(())
}

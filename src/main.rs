//! snip — tiny, low-overhead instant-replay clipper for Windows.
//!
//! Always keeps the last N seconds of gameplay in a rolling in-memory buffer;
//! a global hotkey saves it to an .mp4. GPU capture (DXGI Desktop Duplication)
//! + GPU encode (Media Foundation -> NVENC/AMF/QuickSync) keeps FPS impact near
//! zero. No ffmpeg, no GPL — a single small .exe that lives in the system tray.
//!
//! Pipeline:
//!   capture (GPU frames) -> encoder (H.264) -> ring buffer
//!   audio  (WASAPI)      -> encoder (AAC)   -> ring buffer
//!   hotkey Save -> mux ring buffer snapshot -> Replay_*.mp4
//!
//! Build is intended to happen on a Linux box (cross-compile) OR a Windows box
//! with CARGO_TARGET_DIR pointed at a drive with space; the resulting .exe must
//! be RUN on Windows to test (capture APIs are Windows/GPU-only). See BUILD.md.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // no console window

mod config;
mod log;
mod ringbuffer;
mod capture;
mod encoder;
mod audio;
mod mux;
mod hotkey;
mod tray;
mod recorder;

use config::Config;
use hotkey::Action;

fn main() {
    let cfg = Config::load();

    // `snip enctest` — headless: encode synthetic frames to an mp4 via the GPU
    // H.264 encoder. Validates NVENC/QSV without needing a desktop.
    if std::env::args().any(|a| a == "enctest") {
        let out = std::path::PathBuf::from("enctest.mp4");
        println!("encoding 120 synthetic 1920x1080 frames -> {}", out.display());
        match mux::encode_test(&out, 1920, 1080, 60, 20, 120) {
            Ok(bytes) => println!("OK: wrote {} ({} bytes / {:.1} KB)", out.display(), bytes, bytes as f64 / 1024.0),
            Err(e) => println!("encode failed: {e:?}"),
        }
        return;
    }

    // `snip textest` — headless: encode synthetic BGRA *textures* (the real
    // capture format) through a GPU-backed SinkWriter. Proves capture->encode.
    if std::env::args().any(|a| a == "textest") {
        let out = std::path::PathBuf::from("textest.mp4");
        println!("encoding 120 synthetic 1920x1080 GPU textures -> {}", out.display());
        match mux::encode_test_texture(&out, 1920, 1080, 60, 20, 120) {
            Ok(bytes) => println!("OK: wrote {} ({} bytes / {:.1} KB)", out.display(), bytes, bytes as f64 / 1024.0),
            Err(e) => println!("texture encode failed: {e:?}"),
        }
        return;
    }

    // `snip concattest` — headless: make two segment mp4s, then remux-concat
    // them into one clip. Validates the save() stitch path.
    if std::env::args().any(|a| a == "concattest") {
        let s0 = std::path::PathBuf::from("seg_a.mp4");
        let s1 = std::path::PathBuf::from("seg_b.mp4");
        let out = std::path::PathBuf::from("concat.mp4");
        let _ = mux::encode_test_texture(&s0, 1280, 720, 60, 12, 60);
        let _ = mux::encode_test_texture(&s1, 1280, 720, 60, 12, 60);
        println!("concatenating 2 segments -> {}", out.display());
        match mux::concat_segments(&[s0, s1], &out, 60) {
            Ok(()) => {
                let sz = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                println!("OK: wrote {} ({} bytes / {:.1} KB)", out.display(), sz, sz as f64 / 1024.0);
            }
            Err(e) => println!("concat failed: {e:?}"),
        }
        return;
    }

    // `snip selftest` — capture a handful of frames and report, to validate
    // Desktop Duplication works in this session (esp. when launched over SSH).
    if std::env::args().any(|a| a == "selftest") {
        let mut cap = match capture::start(&cfg.capture, cfg.fps) {
            Ok(c) => c,
            Err(e) => {
                println!("capture failed: {e:?}");
                return;
            }
        };
        let (w, h) = cap.dimensions();
        println!("capture started: {w}x{h}");
        let mut got = 0u32;
        for _ in 0..120 {
            if cap.next_frame().is_some() { got += 1; }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        println!("captured {got} frames in ~1s");
        return;
    }

    // Default: the always-on recorder. Capture -> segmented GPU encode; hotkey
    // or tray menu saves the last N seconds.
    logln!("snip starting (log: {})", log::path().display());
    logln!(
        "config: {}fps, {}s buffer, {}Mbps, audio_sys={} mic={}",
        cfg.fps, cfg.replay_seconds, cfg.bitrate_mbps, cfg.system_audio, cfg.mic
    );
    let mut rec = match recorder::Recorder::new(&cfg) {
        Ok(r) => r,
        Err(e) => {
            logln!("FAILED to start recorder: {e:?}");
            return;
        }
    };
    let (w, h) = rec.dimensions();
    let tray = tray::Tray::new();
    let _keys = hotkey::Hotkeys::register(cfg.save_hotkey, cfg.quit_hotkey);
    logln!("recording {w}x{h}, buffering last {}s. F9 save / F10 quit.", cfg.replay_seconds);
    tray.notify(&format!(
        "Recording {w}x{h}. Press F9 to save the last {}s.",
        cfg.replay_seconds
    ));

    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_HOTKEY,
    };
    'run: loop {
        rec.pump();

        // Pump thread + tray-window messages. WM_HOTKEY (null hwnd) is handled
        // here; everything else is dispatched to the tray's WndProc.
        let mut action: Option<Action> = None;
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_HOTKEY {
                    action = match msg.wParam.0 {
                        1 => Some(Action::Save),
                        2 => Some(Action::Quit),
                        _ => None,
                    };
                } else {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        if action.is_none() {
            action = tray.take_action();
        }

        match action {
            Some(Action::Save) => match rec.save() {
                Ok(path) => {
                    logln!("saved {}", path.display());
                    tray.notify(&format!("Clip saved: {}", path.display()));
                }
                Err(e) => {
                    logln!("save failed: {e:?}");
                    tray.notify("Save failed — see snip.log");
                }
            },
            Some(Action::Quit) => {
                logln!("quit");
                break 'run;
            }
            None => {}
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

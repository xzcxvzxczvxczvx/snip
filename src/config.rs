//! User-configurable settings. Loaded from %APPDATA%\snip\config.toml,
//! editable from the tray settings window. All times in seconds.

#[derive(Clone, Debug)]
pub struct Config {
    pub fps: u32,
    pub replay_seconds: u32, // buffer length: 30 = last 30s, 300 = last 5 min
    pub bitrate_mbps: u32,   // target HW-encoder bitrate
    pub capture: CaptureTarget,
    pub system_audio: bool,  // game/desktop sound via WASAPI loopback
    pub mic: bool,           // microphone
    pub output_dir: std::path::PathBuf,
    pub save_hotkey: Hotkey, // default F9
    pub quit_hotkey: Hotkey, // default F10
}

#[derive(Clone, Debug)]
pub enum CaptureTarget {
    Monitor(u32),       // monitor index
    Window(String),     // exact window title
}

#[derive(Clone, Copy, Debug)]
pub struct Hotkey {
    pub modifiers: u32, // MOD_* flags (0 = none)
    pub vk: u32,        // virtual-key code
}

impl Default for Config {
    fn default() -> Self {
        let videos = dirs_videos().join("Replays");
        Config {
            fps: 60,
            replay_seconds: 30,
            bitrate_mbps: 30,
            capture: CaptureTarget::Monitor(0),
            system_audio: true,
            mic: false,
            output_dir: videos,
            save_hotkey: Hotkey { modifiers: 0, vk: 0x78 }, // VK_F9
            quit_hotkey: Hotkey { modifiers: 0, vk: 0x79 }, // VK_F10
        }
    }
}

fn dirs_videos() -> std::path::PathBuf {
    std::env::var("USERPROFILE")
        .map(|p| std::path::Path::new(&p).join("Videos"))
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
}

fn config_path() -> std::path::PathBuf {
    std::env::var("APPDATA")
        .map(|p| std::path::Path::new(&p).join("snip"))
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("config.ini")
}

impl Config {
    /// Load settings from %APPDATA%\snip\config.ini, writing a default file if
    /// none exists yet. A tiny `key = value` format — no deps, keeps the exe small.
    pub fn load() -> Self {
        let path = config_path();
        let mut cfg = Config::default();
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(_) => {
                cfg.save();
                return cfg;
            }
        };
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "fps" => cfg.fps = v.parse().unwrap_or(cfg.fps),
                "replay_seconds" => cfg.replay_seconds = v.parse().unwrap_or(cfg.replay_seconds),
                "bitrate_mbps" => cfg.bitrate_mbps = v.parse().unwrap_or(cfg.bitrate_mbps),
                "system_audio" => cfg.system_audio = v == "true",
                "mic" => cfg.mic = v == "true",
                "output_dir" => cfg.output_dir = std::path::PathBuf::from(v),
                "save_key_vk" => cfg.save_hotkey.vk = parse_u32(v).unwrap_or(cfg.save_hotkey.vk),
                "quit_key_vk" => cfg.quit_hotkey.vk = parse_u32(v).unwrap_or(cfg.quit_hotkey.vk),
                "capture" => {
                    cfg.capture = match v.split_once(':') {
                        Some(("window", title)) => CaptureTarget::Window(title.to_string()),
                        Some(("monitor", i)) => CaptureTarget::Monitor(i.parse().unwrap_or(0)),
                        _ => CaptureTarget::Monitor(0),
                    }
                }
                _ => {}
            }
        }
        cfg
    }

    pub fn save(&self) {
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).ok();
        }
        let capture = match &self.capture {
            CaptureTarget::Monitor(i) => format!("monitor:{i}"),
            CaptureTarget::Window(t) => format!("window:{t}"),
        };
        let text = format!(
            "# snip settings\n\
             fps = {}\n\
             replay_seconds = {}   # 30 = last 30s, 300 = last 5 min\n\
             bitrate_mbps = {}\n\
             capture = {}          # monitor:0  or  window:Exact Title\n\
             system_audio = {}\n\
             mic = {}\n\
             output_dir = {}\n\
             save_key_vk = 0x{:02X}   # F9\n\
             quit_key_vk = 0x{:02X}   # F10\n",
            self.fps, self.replay_seconds, self.bitrate_mbps, capture,
            self.system_audio, self.mic, self.output_dir.display(),
            self.save_hotkey.vk, self.quit_hotkey.vk,
        );
        std::fs::write(&path, text).ok();
    }
}

fn parse_u32(v: &str) -> Option<u32> {
    if let Some(hex) = v.strip_prefix("0x").or_else(|| v.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        v.parse().ok()
    }
}

# snip

A tiny, low-overhead instant-replay clipper for Windows — a Medal / ShadowPlay /
ReplaySorcery alternative. Always keeps the last N seconds of gameplay in a
rolling buffer; a hotkey (or the tray menu) saves it to an `.mp4`.

- **Native** — no bundled ffmpeg. The whole app is a **~350 KB** `.exe`.
- **GPU capture + GPU encode** (DXGI Desktop Duplication → Media Foundation →
  NVENC / AMD AMF / Intel QuickSync automatically) so it barely touches the CPU.
- **System audio + mic** via WASAPI.
- Lives in the **system tray**.

## Usage

Run `snip.exe`. It starts recording the primary monitor into a rolling buffer.

- **F9** — save the last N seconds to `…\Videos\Replays\Replay_*.mp4`
- **F10** — quit
- Or **right-click the tray icon** → Save clip / Quit

## Settings

First run writes `%APPDATA%\snip\config.ini`. Edit it and restart:

```ini
fps = 60
replay_seconds = 30          # 30 = last 30s, 300 = last 5 min
bitrate_mbps = 30
capture = monitor:0          # monitor:0  or  window:Exact Title
system_audio = true          # game/desktop sound (WASAPI loopback)
mic = false
output_dir = C:\Users\you\Videos\Replays
save_key_vk = 0x78           # F9
quit_key_vk = 0x79           # F10
```

## Build

Builds with the Rust **GNU** toolchain (no Visual Studio needed):

```
cargo build --release
```

Output: `target/release/snip.exe`. See `BUILD.md` for the remote-build setup.

## Self-tests (no desktop needed)

- `snip enctest`   — encode synthetic frames → mp4 (proves HW encoding)
- `snip textest`   — encode synthetic GPU textures → mp4 (proves capture→encode path)
- `snip concattest`— stitch two segments → one clip (proves save path)
- `snip selftest`  — try real screen capture (needs an interactive desktop session)

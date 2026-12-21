# Building `snip`

The **source is tiny** (a few KB) and lives on this Windows machine. The big
part is the Rust `target/` build folder (~1–2 GB), which is the problem on a
disk with 2 GB free. So we keep the build folder elsewhere.

> ⚠️ The compiled `.exe` **must be run on Windows** to test. It uses Desktop
> Duplication, Media Foundation and WASAPI — Windows/GPU-only APIs that cannot
> execute or be tested on a headless Linux cluster. The cluster can *build*; it
> cannot *run* this app.

## Option A — build folder on another drive (simplest, builds + tests on Windows)
```powershell
$env:CARGO_TARGET_DIR = "E:\snip-target"   # any drive with a few GB free
cargo build --release
# exe: E:\snip-target\release\snip.exe
```

## Option B — cross-compile on the Linux cluster, run on Windows
On the cluster (one-time):
```bash
rustup target add x86_64-pc-windows-gnu
sudo apt install -y mingw-w64           # or distro equivalent
```
Build there (target/ stays on the cluster's disk):
```bash
cargo build --release --target x86_64-pc-windows-gnu
```
Then copy `target/x86_64-pc-windows-gnu/release/snip.exe` back to Windows and run it.

Note: the `windows` crate cross-compiles to the `-gnu` target with bundled
import libraries. Some Media Foundation paths are better tested against the
`-msvc` target — if `-gnu` hits a wall, fall back to Option A.

## Keeping C: clean
- Only `Cargo.toml` + `src/` need to be on C: (KB-sized).
- `cargo clean` removes `target/` when done.
- Final shippable artifact is a single small `snip.exe`.

//! Minimal file logger. Release builds have no console (windows_subsystem), so
//! diagnostics go to %TEMP%\snip.log. Cheap and dependency-free.

use std::io::Write;

pub fn path() -> std::path::PathBuf {
    std::env::temp_dir().join("snip.log")
}

pub fn log(msg: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path()) {
        let _ = writeln!(f, "{msg}");
    }
    eprintln!("{msg}");
}

#[macro_export]
macro_rules! logln {
    ($($a:tt)*) => {{ $crate::log::log(&format!($($a)*)); }};
}

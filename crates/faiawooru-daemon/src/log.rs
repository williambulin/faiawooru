//! `log!`: a timestamped line on stderr and in `daemon.log` next to the state file.

use std::io::Write;
use std::sync::Mutex;

static FILE: Mutex<Option<std::fs::File>> = Mutex::new(None);

pub fn init() {
    let Some(dir) = crate::store::Store::default_path().parent().map(|p| p.to_path_buf()) else { return };
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("daemon.log");
    // Start over when it gets big.
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 4 << 20) {
        let _ = std::fs::rename(&path, dir.join("daemon.old.log"));
    }
    if let Ok(file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        *FILE.lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }
}

pub fn write(message: std::fmt::Arguments) {
    let secs = faiawooru_api::now_ms() / 1000;
    let (h, m, s) = ((secs / 3600) % 24, (secs / 60) % 60, secs % 60);
    let line = format!("[{h:02}:{m:02}:{s:02} UTC] {message}\n");
    eprint!("{line}");
    if let Some(file) = FILE.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        let _ = file.write_all(line.as_bytes());
    }
}

macro_rules! log {
    ($($arg:tt)*) => { $crate::log::write(format_args!($($arg)*)) };
}

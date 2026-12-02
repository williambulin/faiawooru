//! Everything the frontend needs from the OS. Each backend provides:
//!
//! - `start_tray(on_event)`: adds the tray / menu bar / StatusNotifierItem icon; left click sends
//!   `Event::Toggle` (with the click position when the platform gives one), its menu `Quit` / `QuitUi`.
//! - `launch_daemon()`: starts `faiawooru-daemon` (next to this executable) with the rights it needs
//!   (Windows: UAC, Linux: pkexec, macOS: the administrator password dialog).
//! - `keep_hidden(window)`: the invisible window that keeps GPUI running stays invisible.
//! - `bring_to_front(window)`, `keep_on_top(window)`.
//! - `utc_offset_seconds()`: for showing local times.

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::*;

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::*;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;

include!("icon_art.rs");

/// The daemon's executable, next to ours.
pub fn daemon_path() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let name = if cfg!(windows) { "faiawooru-daemon.exe" } else { "faiawooru-daemon" };
    let path = exe.with_file_name(name);
    if path.exists() { Ok(path) } else { Err(format!("{} is missing (build it with `cargo build`)", path.display())) }
}

pub fn token_file() -> Result<std::path::PathBuf, String> {
    faiawooru_api::token_path().ok_or_else(|| "no config directory".to_string())
}

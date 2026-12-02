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

/// "Start at login" for this frontend: a login item per platform (the backend has its own, set through the API).
/// - Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Runaiawooru`
/// - Linux: `~/.config/autostart/faiawooru.desktop` (XDG autostart)
/// - macOS: `~/Library/LaunchAgents/com.faiawooru.app.plist`
pub mod login {
    #[cfg(not(target_os = "windows"))]
    use std::path::PathBuf;

    #[cfg(not(target_os = "windows"))]
    fn file() -> Option<PathBuf> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        if cfg!(target_os = "macos") {
            Some(home.join("Library/LaunchAgents/com.faiawooru.app.plist"))
        } else {
            let config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
            Some(config.join("autostart/faiawooru.desktop"))
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn enabled() -> bool {
        file().is_some_and(|f| f.exists())
    }

    #[cfg(not(target_os = "windows"))]
    pub fn set(enabled: bool) -> Result<(), String> {
        let file = file().ok_or("no home directory")?;
        if !enabled {
            return match std::fs::remove_file(&file) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.to_string_lossy();
        let text = if cfg!(target_os = "macos") {
            let exe = exe.replace('&', "&amp;").replace('<', "&lt;");
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.faiawooru.app</string>
  <key>ProgramArguments</key><array><string>{exe}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#
            )
        } else {
            format!(
                "[Desktop Entry]
Type=Application
Name=faiawooru
Comment=Per-app firewall
Exec=\"{}\"
Terminal=false
X-GNOME-Autostart-enabled=true
",
                exe.replace('\\', "\\\\").replace('"', "\\\"")
            )
        };
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&file, text).map_err(|e| e.to_string())
    }

    #[cfg(target_os = "windows")]
    pub use super::windows::{login_enabled as enabled, set_login as set};
}

pub fn token_file() -> Result<std::path::PathBuf, String> {
    faiawooru_api::token_path().ok_or_else(|| "no config directory".to_string())
}

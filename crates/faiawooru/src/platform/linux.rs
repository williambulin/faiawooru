//! Linux: a StatusNotifierItem tray icon over D-Bus (KDE Plasma, which CachyOS ships by default, shows it
//! natively; GNOME needs the AppIndicator extension), and pkexec to start the backend as root.

use crate::Event;
use crate::panel::Anchor;
use std::process::{Command, Stdio};
use std::sync::Arc;

pub fn bring_to_front(_window: &gpui::Window) {}

pub fn keep_on_top(_window: &gpui::Window) {}

pub fn keep_hidden(_window: &gpui::Window) {}

pub fn utc_offset_seconds() -> i64 {
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() { 0 } else { tm.tm_gmtoff as i64 }
    }
}

/// Starts the backend as root through polkit (the desktop shows its password dialog).
pub fn launch_daemon() -> Result<(), String> {
    let daemon = super::daemon_path()?;
    let token = super::token_file()?;
    Command::new("pkexec")
        .arg(daemon)
        .arg("--token-file")
        .arg(token)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not run pkexec to start the backend: {e}"))
}

struct Tray {
    on_event: Arc<dyn Fn(Event) + Send + Sync>,
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "faiawooru".into()
    }

    fn title(&self) -> String {
        "faiawooru".into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22usize, 32, 48]
            .into_iter()
            .map(|size| {
                // SNI wants ARGB32 in network byte order.
                let rgba = super::draw_icon(size, false);
                let data = rgba.chunks_exact(4).flat_map(|p| [p[3], p[0], p[1], p[2]]).collect();
                ksni::Icon { width: size as i32, height: size as i32, data }
            })
            .collect()
    }

    fn activate(&mut self, x: i32, y: i32) {
        // Wayland panels send 0, 0: no position.
        let anchor = (x != 0 || y != 0).then_some(Anchor { x: x as f32, y: y as f32 });
        (self.on_event)(Event::Toggle(anchor));
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Open faiawooru".into(),
                activate: Box::new(|tray: &mut Self| (tray.on_event)(Event::Toggle(None))),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open in a window".into(),
                activate: Box::new(|tray: &mut Self| (tray.on_event)(Event::OpenWindow)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Close the window only (keep the firewall)".into(),
                activate: Box::new(|tray: &mut Self| (tray.on_event)(Event::QuitUi)),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Quit and remove all firewall rules".into(),
                activate: Box::new(|tray: &mut Self| (tray.on_event)(Event::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

pub fn start_tray(on_event: impl Fn(Event) + Send + Sync + 'static) -> Result<(), String> {
    use ksni::blocking::TrayMethods;
    let tray = Tray { on_event: Arc::new(on_event) };
    let handle = tray.spawn().map_err(|e| format!("no StatusNotifier host: {e}"))?;
    // The tray lives as long as the app.
    std::mem::forget(handle);
    Ok(())
}

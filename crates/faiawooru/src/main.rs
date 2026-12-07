//! faiawooru (ファイアウォール): a per-app firewall that lives in the tray / menu bar.
//!
//! This is the frontend. It runs as the user and talks to `faiawooru-daemon` (the privileged backend that owns
//! the firewall) over its local HTTP API, starting it with an administrator / polkit prompt when it isn't
//! running yet.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod panel;
mod platform;
mod prompt;
mod theme;

use backend::Backend;
use buhin::prelude::*;
use buhin::window;
use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::*;

/// The tray menu's items.
const OPEN: u32 = 1;
const OPEN_WINDOW: u32 = 2;
/// Quit the UI only; the backend keeps enforcing.
const QUIT_UI: u32 = 3;
/// Quit the UI and stop the backend (removing every firewall rule).
const QUIT: u32 = 4;

/// Drawn here: a brick wall (the logo).
const WALL: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="white" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M3 9.3h18M3 14.6h18M9 4v5.3M15 4v5.3M6 9.3v5.3M12 9.3v5.3M18 9.3v5.3M9 14.6V20M15 14.6V20"/></svg>"#;

fn tray() -> Tray {
    // macOS menus are in title case.
    let mac = cfg!(target_os = "macos");
    Tray::new("faiawooru", |size| platform::draw_icon(size, false))
        .mac_symbol("shield.lefthalf.filled")
        .item(TrayItem::action(OPEN, "Open faiawooru").default())
        .item(TrayItem::action(OPEN_WINDOW, if mac { "Open in a Window" } else { "Open in a window" }))
        .item(TrayItem::separator())
        .item(
            TrayItem::action(
                QUIT_UI,
                if mac { "Close the Window Only (Keep the Firewall)" } else { "Close the window only (keep the firewall)" },
            )
            .removes_icon(),
        )
        .item(
            TrayItem::action(QUIT, if mac { "Quit and Remove All Firewall Rules" } else { "Quit and remove all firewall rules" })
                .removes_icon(),
        )
}

fn main() {
    let token = match backend::load_or_create_token() {
        Ok(token) => token,
        Err(e) => {
            eprintln!("faiawooru: could not create the API token: {e}");
            std::process::exit(1);
        }
    };
    let (sender, mut events) = unbounded();

    Application::new().with_assets(Icons::new().with("wall", WALL)).run(move |cx| {
        // GPUI quits when its last window closes.
        window::keep_alive(cx);

        let backend = cx.new(|cx| Backend::new(token.clone(), cx));

        let tray = start_tray(tray(), move |event| {
            let _ = sender.unbounded_send(event);
        });
        if let Err(e) = &tray {
            eprintln!("faiawooru: no tray icon ({e}); showing the popup instead");
        }
        // FAIAWOORU_SHOW=1 opens the popup right away (handy while working on it).
        if tray.is_err() || std::env::var_os("FAIAWOORU_SHOW").is_some() {
            panel::toggle_popup(backend.clone(), None, cx);
        }

        if std::env::var_os("FAIAWOORU_WINDOW").is_some() {
            panel::open_window(backend.clone(), cx);
        }

        cx.spawn(async move |cx| {
            while let Some(event) = events.next().await {
                let backend = backend.clone();
                let _ = cx.update(|cx| match event {
                    TrayEvent::Click(anchor) => panel::toggle_popup(backend, anchor, cx),
                    TrayEvent::Menu(OPEN) => panel::toggle_popup(backend, None, cx),
                    TrayEvent::Menu(OPEN_WINDOW) => panel::open_window(backend, cx),
                    TrayEvent::Menu(QUIT) => backend.update(cx, |b, cx| b.shutdown_and_quit(cx)),
                    TrayEvent::Menu(QUIT_UI) => cx.quit(),
                    TrayEvent::Menu(_) => {}
                });
            }
        })
        .detach();
    });
}

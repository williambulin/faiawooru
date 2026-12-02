//! faiawooru (ファイアウォール): a per-app firewall that lives in the tray / menu bar.
//!
//! This is the frontend. It runs as the user and talks to `faiawooru-daemon` (the privileged backend that owns
//! the firewall) over its local HTTP API, starting it with an administrator / polkit prompt when it isn't
//! running yet.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod graph;
mod icons;
mod panel;
mod platform;
mod prompt;
mod scrollbar;
mod search;
mod theme;
mod titlebar;

use backend::Backend;
use futures::StreamExt;
use futures::channel::mpsc::unbounded;
use gpui::*;

/// What the tray icon sends to the GPUI thread.
pub enum Event {
    /// Left click: show or hide the popup, near this point when known.
    Toggle(Option<panel::Anchor>),
    /// Open the main window (or bring it forward).
    OpenWindow,
    /// Quit the UI and stop the backend (removing every firewall rule).
    Quit,
    /// Quit the UI only; the backend keeps enforcing.
    QuitUi,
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

    Application::new().with_assets(icons::Icons).run(move |cx| {
        // GPUI quits when its last window closes, so keep one hidden window alive.
        let hidden = WindowOptions { show: false, focus: false, kind: WindowKind::PopUp, ..Default::default() };
        match cx.open_window(hidden, |_, cx| cx.new(|_| Empty)) {
            Ok(hidden) => {
                let _ = hidden.update(cx, |_, window, _| platform::keep_hidden(window));
            }
            Err(e) => eprintln!("faiawooru: could not open the hidden window: {e}"),
        }

        let backend = cx.new(|cx| Backend::new(token.clone(), cx));

        let tray = platform::start_tray(move |event| {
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
                    Event::Toggle(anchor) => panel::toggle_popup(backend, anchor, cx),
                    Event::OpenWindow => panel::open_window(backend, cx),
                    Event::Quit => backend.update(cx, |b, cx| b.shutdown_and_quit(cx)),
                    Event::QuitUi => cx.quit(),
                });
            }
        })
        .detach();
    });
}

struct Empty;

impl Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

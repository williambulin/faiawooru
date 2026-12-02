//! The "new app wants to connect" window. One window for all pending prompts: it shows the oldest, and opens
//! or closes itself as prompts come and go (`sync` runs after every poll).
//!
//! Two levels of answer: the destination box decides only that destination (the app stays undecided and is
//! asked about again elsewhere), the row at the bottom decides for the whole app. Skip decides nothing.

use crate::backend::Backend;
use crate::theme::*;
use crate::titlebar;
use faiawooru_api::Choice;
use gpui::prelude::FluentBuilder;
use gpui::*;

const WIDTH: f32 = 360.;
const HEIGHT: f32 = 410.;

#[derive(Default)]
struct PromptWindow(Option<WindowHandle<PromptView>>);
impl Global for PromptWindow {}

pub struct PromptView {
    backend: Entity<Backend>,
    _subscription: Subscription,
}

pub fn sync(backend: Entity<Backend>, cx: &mut App) {
    let prompts = backend.read(cx).prompts.clone();
    let open = cx.default_global::<PromptWindow>().0;
    match (open, prompts.is_empty()) {
        (Some(handle), true) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            cx.global_mut::<PromptWindow>().0 = None;
        }
        (Some(handle), false) => {
            // Closed by the user (the title bar's close button): open again, nothing was decided.
            if handle.update(cx, |_, _, _| ()).is_err() {
                cx.global_mut::<PromptWindow>().0 = None;
                sync(backend, cx);
            }
        }
        (None, false) => {
            let size = size(px(WIDTH), px(HEIGHT));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(size, cx)),
                titlebar: Some(titlebar::options("faiawooru")),
                window_decorations: titlebar::decorations(),
                focus: true,
                show: true,
                is_resizable: false,
                is_minimizable: false,
                app_id: Some("faiawooru".into()),
                ..Default::default()
            };
            let opened = cx.open_window(options, |_, cx| {
                cx.new(|cx| PromptView { _subscription: cx.observe(&backend, |_, _, cx| cx.notify()), backend })
            });
            match opened {
                Ok(handle) => {
                    let _ = handle.update(cx, |_, window, _| {
                        window.activate_window();
                        crate::platform::bring_to_front(window);
                        crate::platform::keep_on_top(window);
                    });
                    cx.global_mut::<PromptWindow>().0 = Some(handle);
                }
                Err(e) => eprintln!("faiawooru: could not open the prompt: {e}"),
            }
        }
        (None, true) => {}
    }
}

impl Render for PromptView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prompts = self.backend.read(cx).prompts.clone();
        let more = prompts.len().saturating_sub(1);
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .font_family(ui_font())
            .text_color(rgb(TEXT))
            .child(titlebar::bar(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(svg().path("icons/wall.svg").size(px(14.)).text_color(rgb(ACCENT)))
                    .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child("New connection")),
                div().when(more > 0, |d| {
                    d.flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(rgb(ACCENT))
                        .child(icon("schedule", 13., ACCENT))
                        .child(format!("{more} more waiting"))
                }),
            ));
        let Some(prompt) = prompts.first().cloned() else {
            return frame.child(div().flex_1());
        };
        let destination = match &prompt.host {
            Some(host) => format!("{host}:{}", prompt.port),
            None if prompt.remote.contains(':') => format!("[{}]:{}", prompt.remote, prompt.port),
            None => format!("{}:{}", prompt.remote, prompt.port),
        };
        let id = prompt.id;
        let host = prompt.host.clone().unwrap_or_else(|| prompt.remote.clone());
        let app_image = self.backend.read(cx).icons.get(&prompt.app.path).cloned().flatten();
        let subtitle = match &prompt.app.service {
            Some(service) => format!("{} · {service}", prompt.app.file_name()),
            None => prompt.app.path.clone(),
        };

        let app = div()
            .id("prompt-app")
            .flex()
            .items_center()
            .gap(px(10.))
            .tooltip(tooltip(prompt.app.path.clone()))
            .child(crate::panel::app_icon(app_image, &prompt.name, 30.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).truncate().child(prompt.name.clone()))
                    .child(div().text_size(px(11.)).text_color(rgb(FAINT)).truncate().child(subtitle)),
            );

        let destination_box = div()
            .p(px(12.))
            .rounded(px(8.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child("wants to connect to"))
            .child(div().text_size(px(14.)).truncate().child(destination))
            .child(div().text_size(px(11.)).text_color(rgb(FAINT)).truncate().child(format!(
                "{} · {} · {} attempt{} · {}",
                prompt.protocol,
                prompt.remote,
                prompt.attempts,
                if prompt.attempts == 1 { "" } else { "s" },
                ago(prompt.time_ms)
            )))
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .gap(px(8.))
                    .child(
                        answer(id, Choice::BlockHost, "block", "Block it", DENY, false, cx)
                            .tooltip(tooltip(format!(
                                "Block {host} and its subdomains for this app. Anywhere else is still up to you: \
                                 you'll be asked again."
                            ))),
                    )
                    .child(
                        answer(id, Choice::AllowHost, "check", "Allow it", ALLOW, false, cx)
                            .tooltip(tooltip(format!(
                                "Allow {host} and its subdomains for this app. Anywhere else stays blocked and \
                                 you'll be asked again."
                            ))),
                    ),
            );

        let whole_app = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child("Or decide for the whole app, from now on:"))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        answer(id, Choice::BlockAll, "block", "Block", DENY, true, cx)
                            .tooltip(tooltip("Block the app everywhere")),
                    )
                    .child(
                        answer(id, Choice::AllowLocal, "lan", "LAN only", LOCAL, true, cx)
                            .tooltip(tooltip("Allow the local network and Tailscale only; nothing on the internet")),
                    )
                    .child(
                        answer(id, Choice::AllowAll, "check", "Allow", ALLOW, true, cx)
                            .tooltip(tooltip("Allow the app everywhere")),
                    ),
            );

        let skip = div().flex().justify_center().child(
            div()
                .id("choice-skip")
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .text_color(rgb(MUTED))
                .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
                .child(icon("skip", 14., MUTED))
                .child("Skip for now")
                .tooltip(tooltip(
                    "Decide later: the app stays as it is (blocked) and isn't asked about again until the backend \
                     restarts. Change it any time from its row.",
                ))
                .on_click(cx.listener(move |this, _, _, cx| this.backend.update(cx, |b, cx| b.answer(id, Choice::Skip, cx)))),
        );

        // No flex spacer between the parts: one kept a height of its own in this window and pushed the bottom
        // row off it. HEIGHT fits the content instead.
        frame.child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(14.))
                .px(px(16.))
                .pt(px(16.))
                .pb(px(12.))
                .child(app)
                .child(destination_box)
                .child(whole_app)
                .child(skip),
        )
    }
}

/// One answer button: an icon and a short label, sharing a row equally with its neighbors. The whole-app ones
/// are filled.
fn answer(
    prompt: u64,
    choice: Choice,
    icon: &'static str,
    label: &'static str,
    color: u32,
    filled: bool,
    cx: &mut Context<PromptView>,
) -> Stateful<Div> {
    let text = if filled { 0x101010 } else { color };
    div()
        .id(SharedString::from(format!("choice-{choice:?}")))
        .flex_1()
        .h(px(34.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(7.))
        .cursor_pointer()
        .border_1()
        .border_color(rgb(color))
        .when(filled, |d| d.bg(rgb(color)).hover(|s| s.opacity(0.88)))
        .when(!filled, |d| d.bg(rgba((color << 8) | 0x14)).hover(|s| s.bg(rgba((color << 8) | 0x2a))))
        .child(svg().path(format!("icons/{icon}.svg")).size(px(15.)).text_color(rgb(text)))
        .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(rgb(text)).child(label))
        .on_click(cx.listener(move |this, _, _, cx| this.backend.update(cx, |b, cx| b.answer(prompt, choice, cx))))
}

//! The "new app wants to connect" window. One window for all pending prompts: it shows the oldest, and opens
//! or closes itself as prompts come and go (`sync` runs after every poll).

use crate::backend::Backend;
use crate::theme::*;
use crate::titlebar;
use faiawooru_api::Choice;
use gpui::prelude::FluentBuilder;
use gpui::*;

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
            let size = size(px(460.), px(630.));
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
                    d.text_size(px(11.)).text_color(rgb(ACCENT)).child(format!("{more} more waiting"))
                }),
            ));
        let Some(prompt) = prompts.first().cloned() else {
            return frame.child(div().flex_1());
        };
        let destination = match &prompt.host {
            Some(host) => format!("{host}:{}", prompt.port),
            None => format!("{}:{}", prompt.remote, prompt.port),
        };
        let id = prompt.id;
        let host = prompt.host.clone().unwrap_or_else(|| prompt.remote.clone());
        frame.child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_3()
                .p(px(18.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(19.)).font_weight(FontWeight::SEMIBOLD).child(prompt.name.clone()))
                        .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(prompt.app.path.clone()))
                        .when_some(prompt.app.service.clone(), |d, service| {
                            d.child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(format!("service: {service}")))
                        }),
                )
                .child(
                    div()
                        .p(px(12.))
                        .rounded(px(8.))
                        .bg(rgb(PANEL))
                        .border_1()
                        .border_color(rgb(BORDER))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(12.)).text_color(rgb(MUTED)).child("wants to connect to"))
                        .child(div().text_size(px(14.)).child(destination))
                        .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(format!(
                            "{} · {} · blocked {} time{} so far · {}",
                            prompt.protocol,
                            prompt.remote,
                            prompt.attempts,
                            if prompt.attempts == 1 { "" } else { "s" },
                            ago(prompt.time_ms)
                        ))),
                )
                .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(
                    "Remembered for this app. Change it any time from its row: the icons, or its destination list.",
                ))
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(choice(id, Choice::AllowAll, "check", ALLOW, true, "Allow", "Anywhere, from now on".into(), cx))
                        .child(choice(
                            id,
                            Choice::AllowLocal,
                            "home",
                            LOCAL,
                            false,
                            "Local network only",
                            "Your LAN and Tailscale; nothing on the internet".into(),
                            cx,
                        ))
                        .child(choice(
                            id,
                            Choice::AllowHost,
                            "target",
                            ALLOW,
                            false,
                            "Only this destination",
                            format!("{host} and its subdomains; everything else is blocked"),
                            cx,
                        ))
                        .child(choice(
                            id,
                            Choice::BlockHost,
                            "target",
                            DENY,
                            false,
                            "Everything but this destination",
                            format!("{host} stays blocked; everything else is allowed"),
                            cx,
                        ))
                        .child(choice(id, Choice::BlockAll, "block", DENY, true, "Block", "Everywhere, from now on".into(), cx)),
                ),
        )
    }
}

/// One of the answers: an icon, a title and what it means. The two "everywhere" answers are filled.
#[allow(clippy::too_many_arguments)]
fn choice(
    prompt: u64,
    choice: Choice,
    icon: &'static str,
    color: u32,
    filled: bool,
    title: &'static str,
    detail: String,
    cx: &mut Context<PromptView>,
) -> impl IntoElement {
    let text = if filled { 0x101010 } else { TEXT };
    let sub = if filled { 0x1a1a1a } else { MUTED };
    div()
        .id(SharedString::from(format!("choice-{choice:?}")))
        .flex()
        .items_center()
        .gap_3()
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .cursor_pointer()
        .border_1()
        .border_color(rgb(if filled { color } else { BORDER }))
        .when(filled, |d| d.bg(rgb(color)).hover(|s| s.opacity(0.9)))
        .when(!filled, |d| d.bg(rgb(PANEL)).hover(|s| s.border_color(rgb(color)).bg(rgb(RAISED))))
        .child(
            div()
                .flex_none()
                .size(px(26.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(if filled { 0x00000022 } else { (color << 8) | 0x26 }))
                .child(svg().path(format!("icons/{icon}.svg")).size(px(14.)).text_color(rgb(if filled { text } else { color }))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).text_color(rgb(text)).child(title))
                .child(div().text_size(px(11.)).text_color(rgb(sub)).truncate().child(detail)),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.backend.update(cx, |b, cx| b.answer(prompt, choice, cx))))
}

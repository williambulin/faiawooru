//! The "new app wants to connect" window. One window for all pending prompts: it shows the oldest, and opens
//! or closes itself as prompts come and go (`sync` runs after every poll).

use crate::backend::Backend;
use crate::theme::*;
use crate::titlebar;
use faiawooru_api::Decision;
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
            let size = size(px(440.), px(372.));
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
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(FAINT))
                        .child("Your choice is remembered for this app; change it any time with its switch."),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(button("deny", "Block", DENY, false).on_click(cx.listener(move |this, _, _, cx| {
                            this.backend.update(cx, |b, cx| b.answer(id, Decision::Deny, cx))
                        })))
                        .child(button("allow", "Allow", ALLOW, true).on_click(cx.listener(move |this, _, _, cx| {
                            this.backend.update(cx, |b, cx| b.answer(id, Decision::Allow, cx))
                        }))),
                ),
        )
    }
}

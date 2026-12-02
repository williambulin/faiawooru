//! The "new app wants to connect" window. One window for all pending prompts: it shows the oldest, and opens
//! or closes itself as prompts come and go (`sync` runs after every poll).
//!
//! Two levels of answer: the destination box decides only that destination (the app stays undecided and is
//! asked about again elsewhere); below it, the app's rule per zone. Setting the destination's zone answers the
//! prompt; the other zones can be set first, and Skip then reads Continue (it keeps them and leaves the asked
//! zone undecided). Skip decides nothing.
//!
//! The window fits its content: it measures itself after layout and resizes to that height.

use crate::backend::Backend;
use crate::theme::*;
use crate::titlebar;
use faiawooru_api::{Choice, Decision, Zone, ZoneRules};
use gpui::prelude::FluentBuilder;
use gpui::*;

const WIDTH: f32 = 360.;
/// A first guess: the window resizes to its content once laid out.
const HEIGHT: f32 = 470.;

/// The open prompt window, and which prompt it last came forward for.
#[derive(Default)]
struct PromptWindow(Option<WindowHandle<PromptView>>, Option<String>);
impl Global for PromptWindow {}

pub struct PromptView {
    backend: Entity<Backend>,
    /// The prompt whose other zones were changed here: Skip turns into Continue for it.
    touched: Option<u64>,
    _subscription: Subscription,
}

pub fn sync(backend: Entity<Backend>, cx: &mut App) {
    let prompts = backend.read(cx).prompts.clone();
    // Which prompt is shown: a different one brings the window forward again.
    let shown = prompts.first().map(|p| format!("{}|{}|{}|{}", p.id, p.app.path, p.remote, p.port));
    let open = cx.default_global::<PromptWindow>().0;
    match (open, prompts.is_empty()) {
        (Some(handle), true) => {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
            *cx.global_mut::<PromptWindow>() = PromptWindow::default();
        }
        (Some(handle), false) => {
            // Closed by the user (the title bar's close button): open again, nothing was decided.
            if handle.update(cx, |_, _, _| ()).is_err() {
                *cx.global_mut::<PromptWindow>() = PromptWindow::default();
                sync(backend, cx);
            } else if cx.global::<PromptWindow>().1 != shown {
                let _ = handle.update(cx, |_, window, _| come_forward(window));
                cx.global_mut::<PromptWindow>().1 = shown;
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
                cx.new(|cx| PromptView { touched: None, _subscription: cx.observe(&backend, |_, _, cx| cx.notify()), backend })
            });
            match opened {
                Ok(handle) => {
                    let _ = handle.update(cx, |_, window, _| come_forward(window));
                    *cx.global_mut::<PromptWindow>() = PromptWindow(Some(handle), shown);
                }
                Err(e) => eprintln!("faiawooru: could not open the prompt: {e}"),
            }
        }
        (None, true) => {}
    }
}

/// On top of everything (it stays there), with the keyboard focus.
fn come_forward(window: &mut Window) {
    crate::platform::keep_on_top(window);
    window.activate_window();
    crate::platform::bring_to_front(window);
}

impl Render for PromptView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prompts = self.backend.read(cx).prompts.clone();
        let more = prompts.len().saturating_sub(1);
        let frame = div()
            .relative()
            .w_full()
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
            return frame.h_full();
        };
        let destination = match &prompt.host {
            Some(host) => format!("{host}:{}", prompt.port),
            None if prompt.remote.contains(':') => format!("[{}]:{}", prompt.remote, prompt.port),
            None => format!("{}:{}", prompt.remote, prompt.port),
        };
        let id = prompt.id;
        let host = prompt.host.clone().unwrap_or_else(|| prompt.remote.clone());
        let zones = self.backend.read(cx).zones();
        let zone_text = match prompt.zone {
            Zone::Lan => "on your local network",
            Zone::Tailnet => "on your tailnet",
            Zone::Internet => "on the internet",
        };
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(12.))
                    .text_color(rgb(LOCAL))
                    .child(icon(crate::panel::zone_icon(prompt.zone), 14., LOCAL))
                    .child(zone_text),
            )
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
                        answer(id, Choice::AllowHostFor(TEMPORARY_MINUTES), "timer", format!("{TEMPORARY_MINUTES} min"), LOCAL, false, cx)
                            .tooltip(tooltip(format!(
                                "Allow {host} and its subdomains for this app for {TEMPORARY_MINUTES} minutes, without a \
                                 rule. After that you'll be asked again."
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

        let backend = self.backend.read(cx);
        let modes = backend.modes();
        let rules = backend.traffic.apps.iter().find(|a| a.app == prompt.app).map(|a| a.rules).unwrap_or_default();
        let mut zone_rows = div()
            .flex()
            .flex_col()
            .p(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(BORDER));
        for (z, zone) in zones.into_iter().enumerate() {
            zone_rows = zone_rows.child(self.zone_row(id, z, zone, zone == prompt.zone, &rules, modes.get(zone), cx));
        }
        let asked = prompt.zone;
        let whole_app = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child("Or decide for the whole app, from now on:"))
            .child(zone_rows)
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        self.rule_button("block-zone", "block", format!("Block on {}", asked.short()), DENY, asked, Decision::Deny, cx)
                            .tooltip(tooltip(format!("Block the app on {}; the other zones stay as set above", asked.label().to_lowercase()))),
                    )
                    .child(
                        self.rule_button("allow-zone", "check", format!("Allow on {}", asked.short()), ALLOW, asked, Decision::Allow, cx)
                            .tooltip(tooltip(format!("Allow the app on {}; the other zones stay as set above", asked.label().to_lowercase()))),
                    ),
            );

        let touched = self.touched == Some(id);
        let (skip_icon, skip_label, skip_color, skip_tip) = if touched {
            (
                "forward",
                "Continue",
                ACCENT,
                format!(
                    "Done: keep the zones set above. {} stays undecided (blocked) and the app isn't asked about \
                     again until the backend restarts.",
                    prompt.zone.label()
                ),
            )
        } else {
            (
                "skip",
                "Skip for now",
                MUTED,
                "Decide later: the app stays as it is (blocked) and isn't asked about again until the backend \
                 restarts. Change it any time from its row."
                    .to_string(),
            )
        };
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
                .text_color(rgb(skip_color))
                .when(touched, |d| d.font_weight(FontWeight::SEMIBOLD))
                .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
                .child(icon(skip_icon, 14., skip_color))
                .child(skip_label)
                .tooltip(tooltip(skip_tip))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.touched = None;
                    this.backend.update(cx, |b, cx| b.answer(id, Choice::Skip, cx))
                })),
        );

        // Fit the window to the content: measure the frame (an overlay canvas gets its bounds) and resize.
        let fit = canvas(
            |bounds, window, cx| {
                let height = bounds.size.height;
                if (window.viewport_size().height - height).abs() > px(0.5) {
                    window.defer(cx, move |window, _| {
                        let width = window.viewport_size().width;
                        window.resize(size(width, height));
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        frame.child(fit).child(
            div()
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

impl PromptView {
    /// The app's rule in one zone: block / follow the zone / allow. The zone being asked about is highlighted.
    fn zone_row(
        &self,
        prompt: u64,
        z: usize,
        zone: Zone,
        asked: bool,
        rules: &ZoneRules,
        mode: faiawooru_api::ZoneMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rule = rules.get(zone);
        let (status, color) = match rule {
            Some(Decision::Allow) => ("allowed".to_string(), ALLOW),
            Some(Decision::Deny) => ("blocked".to_string(), DENY),
            None => {
                let short = match mode {
                    faiawooru_api::ZoneMode::Allow => "allow",
                    faiawooru_api::ZoneMode::Block => "block",
                    faiawooru_api::ZoneMode::Ask => "ask",
                };
                (format!("follows zone ({short})"), crate::panel::mode_color(mode))
            }
        };
        let app = self.backend.read(cx).prompts.first().map(|p| p.app.clone());
        let mut toggles = icon_toggles();
        for (k, (icon_name, toggle_color, value, tip)) in [
            ("block", DENY, Some(Decision::Deny), format!("Block {} for this app", zone.label())),
            ("inherit", MUTED, None, format!("Follow the zone ({})", crate::panel::mode_text(mode))),
            ("check", ALLOW, Some(Decision::Allow), format!("Allow {} for this app", zone.label())),
        ]
        .into_iter()
        .enumerate()
        {
            let app = app.clone();
            toggles = toggles.child(
                icon_toggle(("prompt-zone", z * 3 + k), icon_name, toggle_color, rule == value, tip).on_click(cx.listener(
                    move |this, _, _, cx| {
                        if let Some(app) = app.clone() {
                            // The asked zone answers the prompt; any other one is something Continue keeps.
                            if !asked {
                                this.touched = Some(prompt);
                            }
                            this.backend.update(cx, |b, cx| b.set_rule(app, Some(zone), value, cx));
                        }
                    },
                )),
            );
        }
        div()
            .h(px(32.))
            .flex()
            .items_center()
            .gap_2()
            .px(px(8.))
            .rounded(px(6.))
            .when(asked, |d| d.bg(rgb(RAISED)))
            .child(icon(crate::panel::zone_icon(zone), 15., color))
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .text_size(px(12.))
                    .when(asked, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(zone.short()),
            )
            .child(div().flex_1().min_w_0().truncate().text_size(px(10.5)).text_color(rgb(FAINT)).child(status))
            .child(toggles)
    }

    /// A filled button that sets the app's rule in `zone`, answering the prompt about it.
    fn rule_button(
        &self,
        id: &'static str,
        icon: &'static str,
        label: String,
        color: u32,
        zone: Zone,
        decision: Decision,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let app = self.backend.read(cx).prompts.first().map(|p| p.app.clone());
        button(id, icon, label, color, true).on_click(cx.listener(move |this, _, _, cx| {
            if let Some(app) = app.clone() {
                this.backend.update(cx, |b, cx| b.set_rule(app, Some(zone), Some(decision), cx));
            }
        }))
    }
}

/// One answer button: an icon and a short label, sharing a row equally with its neighbors. The whole-app ones
/// are filled.
/// How long the prompt's temporary allow lasts.
const TEMPORARY_MINUTES: u32 = 10;

fn answer(
    prompt: u64,
    choice: Choice,
    icon: &'static str,
    label: impl Into<SharedString>,
    color: u32,
    filled: bool,
    cx: &mut Context<PromptView>,
) -> Stateful<Div> {
    button(SharedString::from(format!("choice-{choice:?}")), icon, label, color, filled)
        .on_click(cx.listener(move |this, _, _, cx| this.backend.update(cx, |b, cx| b.answer(prompt, choice, cx))))
}

fn button(
    id: impl Into<SharedString>,
    icon: &'static str,
    label: impl Into<SharedString>,
    color: u32,
    filled: bool,
) -> Stateful<Div> {
    let text = if filled { 0x101010 } else { color };
    div()
        .id(ElementId::Name(id.into()))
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
        .child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).text_color(rgb(text)).child(label.into()))
}

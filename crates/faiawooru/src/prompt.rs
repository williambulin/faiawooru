//! The "new app wants to connect" window. One window for all pending prompts: it shows the oldest, and opens
//! or closes itself as prompts come and go (`sync` runs after every poll).
//!
//! One prompt per app and zone (an app trying the internet and the LAN gets two, one after the other). Two
//! levels of answer: the destination list, one line per place the app tried in that zone (it grows while the
//! prompt waits), each with its own switch; the prompt goes once every line is decided. Below it, the app's
//! rule per zone: setting the asked zone answers the prompt; the other zones can be set first, and Skip then
//! reads Continue (it keeps them and leaves the asked zone undecided). Skip decides nothing.
//!
//! The window fits its content: it measures itself after layout and resizes to that height.

use crate::backend::Backend;
use crate::theme::LOCAL;
use buhin::format::ago_ms;
use buhin::prelude::*;
use buhin::{titlebar, window};
use faiawooru_api::{Choice, Decision, PromptDestination, Zone, ZoneRules};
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
    list_scroll: ScrollHandle,
    list_bar: Scrollbar,
    _subscription: Subscription,
}

pub fn sync(backend: Entity<Backend>, cx: &mut App) {
    let prompts = backend.read(cx).prompts.clone();
    // Which prompt is shown: a different one brings the window forward again.
    let shown = prompts.first().map(|p| p.id.to_string());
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
            let list_scroll = ScrollHandle::new();
            let opened = cx.open_window(options, |_, cx| {
                cx.new(|cx| PromptView {
                    touched: None,
                    list_bar: Scrollbar::for_handle(list_scroll.clone()),
                    list_scroll,
                    _subscription: cx.observe(&backend, |_, _, cx| cx.notify()),
                    backend,
                })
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
    window::keep_on_top(window);
    window::bring_to_front(window);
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
            .bg(rgb(theme().bg))
            .font_family(theme().font)
            .text_color(rgb(theme().text))
            .child(titlebar::dialog_bar(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(svg().path("icons/wall.svg").size(px(14.)).text_color(rgb(theme().accent)))
                    .child(div().text_size(px(12.)).text_color(rgb(theme().muted)).child("New connection")),
                div().when(more > 0, |d| {
                    d.flex()
                        .items_center()
                        .gap_1()
                        .text_size(px(11.))
                        .text_color(rgb(theme().accent))
                        .child(icon("schedule", 13., theme().accent))
                        .child(format!("{more} more waiting"))
                }),
            ));
        let Some(prompt) = prompts.first().cloned() else {
            return frame.h_full();
        };
        let id = prompt.id;
        let zones = self.backend.read(cx).zones();
        let zone_text = match prompt.zone {
            Zone::Lan => "on your local network",
            Zone::Tailnet => "on your tailnet",
            Zone::Internet => "on the internet",
        };
        let app_image = self.backend.read(cx).icons.get(&prompt.app.path).cloned().flatten();
        let subtitle = match &prompt.app.service {
            Some(service) => format!("{} Â· {service}", prompt.app.file_name()),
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
                    .child(div().text_size(px(11.)).text_color(rgb(theme().faint)).truncate().child(subtitle)),
            );

        // Undecided first is how they arrive anyway: oldest first, so lines don't jump around.
        let destinations = if prompt.destinations.is_empty() {
            // A backend from before the list: just the one destination.
            vec![PromptDestination {
                host: prompt.host.clone().unwrap_or_else(|| prompt.remote.clone()),
                remote: prompt.remote.clone(),
                port: prompt.port,
                protocol: prompt.protocol,
                attempts: prompt.attempts,
                last_ms: prompt.time_ms,
                rule: None,
                allowed_until_ms: None,
            }]
        } else {
            prompt.destinations.clone()
        };
        let now = faiawooru_api::now_ms();
        let undecided = destinations.iter().filter(|d| !d.decided(now)).count();
        let mut list = div()
            .id("prompt-destinations")
            .max_h(px(DESTINATIONS_HEIGHT))
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .flex()
            .flex_col()
            .py(px(3.))
            .pl(px(3.))
            .pr(px(10.));
        for (n, destination) in destinations.iter().enumerate() {
            list = list.child(self.destination_row(n, &prompt.app, destination, now, cx));
        }
        let ui = self.backend.read(cx).ui;
        let summary = {
            let first = &destinations[0];
            let more = destinations.len() - 1;
            div()
                .p(px(12.))
                .rounded(px(8.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(theme().border))
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(11.)).text_color(rgb(theme().muted)).child("wants to connect to"))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.))
                        .child(div().min_w_0().truncate().text_size(px(14.)).child(format!("{}:{}", first.host, first.port)))
                        .when(more > 0, |d| {
                            d.child(div().flex_none().text_size(px(11.)).text_color(rgb(theme().faint)).child(format!("and {more} more")))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_size(px(12.))
                        .text_color(rgb(LOCAL))
                        .child(icon(crate::panel::zone_icon(prompt.zone), 14., LOCAL))
                        .child(zone_text)
                        .child(div().text_color(rgb(theme().faint)).child(format!(
                            "· {} attempt{}",
                            prompt.attempts,
                            if prompt.attempts == 1 { "" } else { "s" }
                        ))),
                )
        };
        let destination_box = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(11.))
                    .text_color(rgb(theme().muted))
                    .child(format!(
                        "wants to connect to {} place{}",
                        destinations.len(),
                        if destinations.len() == 1 { "" } else { "s" }
                    ))
                    .child(icon(crate::panel::zone_icon(prompt.zone), 13., LOCAL))
                    .child(div().text_color(rgb(LOCAL)).child(zone_text))
                    .child(div().flex_1())
                    .when(destinations.len() > 1, |d| {
                        d.child(div().text_color(rgb(theme().faint)).child(format!("{undecided} undecided")))
                    }),
            )
            .child(
                div()
                    .relative()
                    .rounded(px(8.))
                    .bg(rgb(theme().panel))
                    .border_1()
                    .border_color(rgb(theme().border))
                    .child(list)
                    .child(scrollbar(&self.list_bar)),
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
            .border_color(rgb(theme().border));
        for (z, zone) in zones.into_iter().enumerate() {
            zone_rows = zone_rows.child(self.zone_row(id, z, zone, zone == prompt.zone, &rules, modes.get(zone), cx));
        }
        let asked = prompt.zone;
        let whole_app = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(11.)).text_color(rgb(theme().muted)).child(format!(
                "{} for the whole app{}, from now on:",
                if ui.prompt_destinations { "Or decide" } else { "Decide" },
                if ui.prompt_zones { String::new() } else { format!(" on {}", asked.label().to_lowercase()) }
            )))
            .when(ui.prompt_zones, |d| d.child(zone_rows))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        self.rule_button("block-zone", "block", format!("Block on {}", asked.short()), theme().danger, asked, Decision::Deny, cx)
                            .tooltip(tooltip(format!("Block the app on {}; the other zones stay as set above", asked.label().to_lowercase()))),
                    )
                    .child(
                        self.rule_button("allow-zone", "check", format!("Allow on {}", asked.short()), theme().success, asked, Decision::Allow, cx)
                            .tooltip(tooltip(format!("Allow the app on {}; the other zones stay as set above", asked.label().to_lowercase()))),
                    ),
            );

        let touched = self.touched == Some(id);
        let (skip_icon, skip_label, skip_color, skip_tip) = if touched {
            (
                "forward",
                "Continue",
                theme().accent,
                format!(
                    "Done: keep the zones set above. {} stays undecided (blocked) and the app isn't asked about \
                     it again until the backend restarts.",
                    prompt.zone.label()
                ),
            )
        } else {
            (
                "skip",
                "Skip for now",
                theme().muted,
                format!(
                    "Decide later: the app stays as it is (blocked) and isn't asked about {} again until the \
                     backend restarts. Change it any time from its row.",
                    prompt.zone.label().to_lowercase()
                ),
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
                .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().text)))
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
                .map(|d| match (ui.prompt_destinations, ui.prompt_zones) {
                    (true, _) => d.child(destination_box),
                    (false, true) => d.child(summary),
                    // Simple mode: no box, just where it wants to go.
                    (false, false) => d.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(13.))
                            .text_color(rgb(theme().muted))
                            .child("wants to connect to")
                            .child(icon(crate::panel::zone_icon(prompt.zone), 15., LOCAL))
                            .child(div().text_color(rgb(LOCAL)).font_weight(FontWeight::MEDIUM).child(match prompt.zone {
                                Zone::Lan => "your local network",
                                Zone::Tailnet => "your tailnet",
                                Zone::Internet => "the internet",
                            })),
                    ),
                })
                .child(whole_app)
                .child(skip),
        )
    }
}

impl PromptView {
    /// One place the app tried: its name and port, how often, and a switch: block / for a while / undecided /
    /// allow.
    fn destination_row(
        &self,
        n: usize,
        app: &faiawooru_api::AppId,
        d: &PromptDestination,
        now: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let temporary = d.allowed_until_ms.filter(|until| *until > now);
        let decided = d.decided(now);
        // What the switch shows: a running temporary allow wins (it does in the backend too).
        #[derive(Clone, Copy, PartialEq)]
        enum State {
            Block,
            Temporary,
            Undecided,
            Allow,
        }
        let current = match (temporary, d.rule) {
            (Some(_), _) => State::Temporary,
            (None, Some(Decision::Deny)) => State::Block,
            (None, Some(Decision::Allow)) => State::Allow,
            (None, None) => State::Undecided,
        };
        let address = if d.remote != d.host { format!(" Â· {}", d.remote) } else { String::new() };
        let mut toggles = segmented();
        for (k, (icon_name, color, state, tip)) in [
            ("block", theme().danger, State::Block, format!("Block {} (and its subdomains) for this app", d.host)),
            (
                "timer",
                LOCAL,
                State::Temporary,
                match temporary {
                    Some(until) => format!("Allowed for {} more min, click to end it", (until - now).div_ceil(60_000)),
                    None => format!("Allow {} for {TEMPORARY_MINUTES} minutes, without a rule", d.host),
                },
            ),
            ("ask", theme().muted, State::Undecided, "Undecided: blocked for now, still asked about".to_string()),
            ("check", theme().success, State::Allow, format!("Allow {} (and its subdomains) for this app", d.host)),
        ]
        .into_iter()
        .enumerate()
        {
            let (app, host) = (app.clone(), d.host.clone());
            let rule = d.rule;
            toggles = toggles.child(
                segment(("prompt-dest", n * 4 + k), icon_name, color, current == state, tip).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let (app, host) = (app.clone(), host.clone());
                        this.backend.update(cx, |b, cx| {
                            // Leave exactly the chosen state: a temporary allow would hide a rule (and the other way).
                            if temporary.is_some() && state != State::Temporary {
                                b.allow_host_for(app.clone(), host.clone(), 0, cx);
                            }
                            match state {
                                State::Temporary if temporary.is_some() => b.allow_host_for(app, host, 0, cx),
                                State::Temporary => {
                                    if rule.is_some() {
                                        b.set_host_rule(app.clone(), host.clone(), None, cx);
                                    }
                                    b.allow_host_for(app, host, TEMPORARY_MINUTES, cx)
                                }
                                State::Block => b.set_host_rule(app, host, Some(Decision::Deny), cx),
                                State::Allow => b.set_host_rule(app, host, Some(Decision::Allow), cx),
                                State::Undecided => {
                                    if rule.is_some() {
                                        b.set_host_rule(app, host, None, cx)
                                    }
                                }
                            }
                        });
                    },
                )),
            );
        }
        div()
            .id(("prompt-dest-row", n))
            .group(COPY_ROW)
            .flex_none()
            .h(px(30.))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(2.))
            .rounded(px(5.))
            .hover(|s| s.bg(rgb(theme().raised)))
            .tooltip(tooltip(format!(
                "{}:{}{address} Â· {} Â· {} attempt{} Â· last {}",
                d.host,
                d.port,
                d.protocol,
                d.attempts,
                if d.attempts == 1 { "" } else { "s" },
                ago_ms(d.last_ms)
            )))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(if decided { theme().muted } else { theme().text }))
                            .child(d.host.clone()),
                    )
                    .child(div().flex_none().text_size(px(10.5)).text_color(rgb(theme().faint)).child(format!(":{}", d.port)))
                    .when(d.attempts > 1, |row| {
                        row.child(div().flex_none().text_size(px(10.5)).text_color(rgb(theme().faint)).child(format!("Ã—{}", d.attempts)))
                    }),
            )
            .child(copy_button(("prompt-dest-copy", n), d.host.clone()))
            .child(toggles)
    }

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
            Some(Decision::Allow) => ("allowed".to_string(), theme().success),
            Some(Decision::Deny) => ("blocked".to_string(), theme().danger),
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
        let mut toggles = segmented();
        for (k, (icon_name, toggle_color, value, tip)) in [
            ("block", theme().danger, Some(Decision::Deny), format!("Block {} for this app", zone.label())),
            ("inherit", theme().muted, None, format!("Follow the zone ({})", crate::panel::mode_text(mode))),
            ("check", theme().success, Some(Decision::Allow), format!("Allow {} for this app", zone.label())),
        ]
        .into_iter()
        .enumerate()
        {
            let app = app.clone();
            toggles = toggles.child(
                segment(("prompt-zone", z * 3 + k), icon_name, toggle_color, rule == value, tip).on_click(cx.listener(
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
            .when(asked, |d| d.bg(rgb(theme().raised)))
            .child(icon(crate::panel::zone_icon(zone), 15., color))
            .child(
                div()
                    .flex_none()
                    .w(px(64.))
                    .text_size(px(12.))
                    .when(asked, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .child(zone.short()),
            )
            .child(div().flex_1().min_w_0().truncate().text_size(px(10.5)).text_color(rgb(theme().faint)).child(status))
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
        icon_button(id, icon, label, Variant::Filled(color))
            .flex_1()
            .h(px(34.))
            .text_size(px(12.5))
            .font_weight(FontWeight::MEDIUM)
            .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(app) = app.clone() {
                this.backend.update(cx, |b, cx| b.set_rule(app, Some(zone), Some(decision), cx));
            }
        }))
    }
}

/// How long the prompt's temporary allow lasts.
const TEMPORARY_MINUTES: u32 = 10;
/// The destination list scrolls past this.
const DESTINATIONS_HEIGHT: f32 = 186.;

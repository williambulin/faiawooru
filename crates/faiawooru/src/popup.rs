//! The tray popup: interface tabs, the overall graph, the apps with network activity (busiest first, each with
//! its own graph and an on / off switch) and the request log. It drops down from a menu bar / top panel and up
//! from a taskbar at the bottom, and closes when it loses focus.

use crate::backend::{Backend, Connection};
use crate::graph::graph;
use crate::theme::*;
use faiawooru_api::{Action, AppTraffic, Decision, Mode, Request};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::rc::Rc;
use std::time::{Duration, Instant};

const WIDTH: f32 = 460.;
const HEIGHT: f32 = 680.;

/// Where the tray icon was clicked, in logical screen pixels.
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub x: f32,
    pub y: f32,
}

#[derive(Default)]
struct PopupWindow {
    handle: Option<WindowHandle<Popup>>,
    closed_at: Option<Instant>,
}
impl Global for PopupWindow {}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Apps,
    Requests,
}

pub struct Popup {
    backend: Entity<Backend>,
    view: View,
    requests_scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

/// Opens the popup, or closes it when open.
pub fn toggle(backend: Entity<Backend>, anchor: Option<Anchor>, cx: &mut App) {
    let state = cx.default_global::<PopupWindow>();
    if let Some(handle) = state.handle.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return;
    }
    // The click on the tray icon took the focus away from the popup and so closed it: that click meant "close".
    if state.closed_at.is_some_and(|at| at.elapsed() < Duration::from_millis(400)) {
        return;
    }
    let bounds = placement(anchor, cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: true,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_decorations: crate::titlebar::decorations(),
        app_id: Some("faiawooru".into()),
        ..Default::default()
    };
    let opened = cx.open_window(options, |window, cx| cx.new(|cx| Popup::new(backend, window, cx)));
    match opened {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, _| {
                window.activate_window();
                crate::platform::bring_to_front(window);
            });
            cx.global_mut::<PopupWindow>().handle = Some(handle);
        }
        Err(e) => eprintln!("faiawooru: could not open the popup: {e}"),
    }
}

/// Next to the tray icon: above it when the icon is in the lower half of its display (a taskbar), below it
/// otherwise (a menu bar or top panel).
fn placement(anchor: Option<Anchor>, cx: &App) -> Bounds<Pixels> {
    let size = size(px(WIDTH), px(HEIGHT));
    let displays = cx.displays();
    let display = anchor
        .and_then(|a| displays.iter().find(|d| d.bounds().contains(&point(px(a.x), px(a.y)))).cloned())
        .or_else(|| cx.primary_display());
    let Some(display) = display else {
        return Bounds::new(point(px(100.), px(100.)), size);
    };
    let area = display.bounds();
    let margin = px(10.);
    let (left, top, right, bottom) =
        (area.origin.x, area.origin.y, area.origin.x + area.size.width, area.origin.y + area.size.height);
    let (x, y) = match anchor {
        Some(a) => {
            let (ax, ay) = (px(a.x), px(a.y));
            let x = ax - size.width / 2.;
            let y = if ay > top + area.size.height / 2. { ay - size.height - px(14.) } else { ay + px(14.) };
            (x, y)
        }
        // No position from the tray: the usual corner.
        None if cfg!(target_os = "macos") => (right - size.width - margin, top + px(30.)),
        None => (right - size.width - margin, bottom - size.height - px(60.)),
    };
    let x = x.max(left + margin).min(right - size.width - margin);
    let y = y.max(top + margin).min(bottom - size.height - margin);
    Bounds::new(point(x, y), size)
}

impl Popup {
    fn new(backend: Entity<Backend>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&backend, |_, _, cx| cx.notify()),
            cx.observe_window_activation(window, |_, window, cx| {
                // FAIAWOORU_SHOW (see main) keeps it open, for working on it.
                if !window.is_window_active() && std::env::var_os("FAIAWOORU_SHOW").is_none() {
                    let state = cx.default_global::<PopupWindow>();
                    state.handle = None;
                    state.closed_at = Some(Instant::now());
                    window.remove_window();
                }
            }),
        ];
        Self { backend, view: View::Apps, requests_scroll: UniformListScrollHandle::new(), _subscriptions: subscriptions }
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let mode = backend.mode();
        let can_block = backend.status.as_ref().is_some_and(|s| s.capabilities.can_block);
        let connected = backend.connection == Connection::Connected;
        let segment = |id: &'static str, label: &'static str, value: Mode, color: u32| {
            let selected = mode == value && connected;
            div()
                .id(id)
                .px(px(10.))
                .py(px(4.))
                .rounded(px(5.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(color)).text_color(rgb(0x101010)))
                .when(!selected, |d| d.text_color(rgb(MUTED)).hover(|s| s.text_color(rgb(TEXT))))
                .child(label)
        };
        div()
            .flex_none()
            .h(px(52.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(rgb(BORDER))
            .child(svg().path("icons/wall.svg").size(px(18.)).text_color(rgb(ACCENT)))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("faiawooru"))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(px(7.))
                    .bg(rgb(PANEL))
                    .border_1()
                    .border_color(rgb(BORDER))
                    .when(!can_block || !connected, |d| d.opacity(0.5))
                    .child(segment("mode-allow", "Allow all", Mode::AllowAll, ALLOW).on_click(cx.listener(
                        |this, _, _, cx| this.backend.update(cx, |b, cx| b.set_mode(Mode::AllowAll, cx)),
                    )))
                    .child(segment("mode-enforce", "Ask & block", Mode::Enforce, ACCENT).when(can_block, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| {
                            this.backend.update(cx, |b, cx| b.set_mode(Mode::Enforce, cx))
                        }))
                    })),
            )
    }

    fn banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let backend = self.backend.read(cx);
        let (text, color, retry) = match &backend.connection {
            Connection::Connected => {
                let status = backend.status.as_ref()?;
                if let Some(error) = &status.error {
                    (format!("Firewall error: {error}"), DENY, false)
                } else if let Some(note) = status.capabilities.note.clone().filter(|_| !status.capabilities.can_block) {
                    (note, TX, false)
                } else {
                    return None;
                }
            }
            Connection::Connecting => ("Connecting to the backend…".into(), MUTED, false),
            Connection::Starting(_) => (
                "Starting the backend; approve the administrator prompt to let it manage the firewall.".into(),
                TX,
                false,
            ),
            Connection::Failed(e) => (e.clone(), DENY, true),
        };
        Some(
            div()
                .flex_none()
                .mx(px(12.))
                .mt(px(10.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(7.))
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(color))
                .text_size(px(12.))
                .text_color(rgb(color))
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(text))
                .when(retry, |d| {
                    d.child(
                        button("retry", "Retry", color, false)
                            .on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.retry(cx)))),
                    )
                })
                .into_any_element(),
        )
    }

    fn interface_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let selected = backend.interface.clone();
        let interfaces = backend.status.as_ref().map(|s| s.interfaces.clone()).unwrap_or_default();
        let mut row = div()
            .id("interfaces")
            .flex_none()
            .flex()
            .gap_1()
            .px(px(12.))
            .pt(px(10.))
            .overflow_x_scroll()
            .child(tab("iface-all", "All", selected.is_none()).on_click(
                cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.select_interface(None, cx))),
            ));
        for interface in interfaces {
            let id = interface.id.clone();
            let is_selected = selected.as_deref() == Some(id.as_str());
            row = row.child(
                tab(SharedString::from(format!("iface-{id}")), interface.name.clone(), is_selected)
                    .tooltip(tooltip(interface.addresses.join("\n")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.backend.update(cx, |b, cx| b.select_interface(Some(id), cx))
                    })),
            );
        }
        row
    }

    fn overview(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let traffic = &self.backend.read(cx).traffic;
        let total = traffic.total.clone();
        let (rx_total, tx_total): (u64, u64) = (total.rx.iter().sum(), total.tx.iter().sum());
        let stat = |icon: &'static str, color: u32, rate_text: String, total_text: String| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(svg().path(icon).size(px(12.)).text_color(rgb(color)))
                .child(div().text_size(px(13.)).text_color(rgb(color)).child(rate_text))
                .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(total_text))
        };
        div()
            .flex_none()
            .mx(px(12.))
            .mt(px(10.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(stat("icons/down.svg", RX, rate(traffic.rx_rate), bytes(rx_total)))
                    .child(stat("icons/up.svg", TX, rate(traffic.tx_rate), bytes(tx_total)))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child("last 10 min")),
            )
            .child(div().h(px(92.)).w_full().child(graph(&total, 0, true)))
    }

    fn view_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let apps = backend.traffic.apps.len();
        let requests = backend.requests.len();
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px(px(12.))
            .pt(px(10.))
            .pb(px(6.))
            .child(
                tab("view-apps", format!("Apps  {apps}"), self.view == View::Apps)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view = View::Apps;
                        cx.notify();
                    })),
            )
            .child(
                tab("view-requests", format!("Requests  {requests}"), self.view == View::Requests)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view = View::Requests;
                        cx.notify();
                    })),
            )
    }

    fn apps(&self, cx: &mut Context<Self>) -> AnyElement {
        let backend = self.backend.read(cx);
        let mode = backend.mode();
        let apps = backend.traffic.apps.clone();
        // Rows share the busiest app's scale, so their graphs compare.
        let peak = apps.iter().map(|a| a.history.peak()).max().unwrap_or(0);
        if apps.is_empty() {
            return empty("No network activity yet.");
        }
        let mut list = div().id("apps").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().px(px(6.)).pb(px(6.));
        for (index, app) in apps.into_iter().enumerate() {
            list = list.child(self.app_row(index, app, mode, peak, cx));
        }
        list.into_any_element()
    }

    fn app_row(&self, index: usize, app: AppTraffic, mode: Mode, peak: u64, cx: &mut Context<Self>) -> impl IntoElement {
        let allowed = match app.rule {
            Some(decision) => decision == Decision::Allow,
            None => mode == Mode::AllowAll,
        };
        let subtitle = match &app.app.service {
            Some(service) => format!("{} · {service}", app.app.file_name()),
            None => app.app.path.clone(),
        };
        let rule_label = match app.rule {
            Some(Decision::Allow) => ("allowed", ALLOW),
            Some(Decision::Deny) => ("blocked", DENY),
            None => ("auto", FAINT),
        };
        let id = app.app.clone();
        let reset_id = app.app.clone();
        div()
            .id(("app", index))
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px(px(8.))
            .py(px(7.))
            .rounded(px(7.))
            .hover(|s| s.bg(rgb(PANEL)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(13.)).truncate().child(app.name.clone()))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(FAINT))
                            .truncate()
                            .child(subtitle),
                    )
                    .when(app.blocked_attempts > 0, |d| {
                        d.child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(DENY))
                                .child(format!("{} blocked attempts", app.blocked_attempts)),
                        )
                    }),
            )
            .child(div().flex_none().w(px(92.)).h(px(30.)).child(graph(&app.history, peak, false)))
            .child(
                div()
                    .flex_none()
                    .w(px(74.))
                    .flex()
                    .flex_col()
                    .items_end()
                    .text_size(px(11.))
                    .child(div().text_color(rgb(RX)).child(format!("↓ {}", rate(app.rx_rate))))
                    .child(div().text_color(rgb(TX)).child(format!("↑ {}", rate(app.tx_rate)))),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(2.))
                    .child(switch(("switch", index), allowed, app.rule.is_none()).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let decision = if allowed { Decision::Deny } else { Decision::Allow };
                            let app = id.clone();
                            this.backend.update(cx, |b, cx| b.set_rule(app, Some(decision), cx));
                        },
                    )))
                    .child(
                        div()
                            .id(("rule", index))
                            .text_size(px(9.5))
                            .text_color(rgb(rule_label.1))
                            .when(app.rule.is_some(), |d| {
                                d.cursor_pointer().tooltip(tooltip("Click to forget this rule")).on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let app = reset_id.clone();
                                        this.backend.update(cx, |b, cx| b.set_rule(app, None, cx));
                                    },
                                ))
                            })
                            .child(rule_label.0),
                    ),
            )
    }

    fn requests(&self, cx: &mut Context<Self>) -> AnyElement {
        let requests: Rc<Vec<Request>> = Rc::new(self.backend.read(cx).requests.iter().rev().cloned().collect());
        if requests.is_empty() {
            return empty("No requests seen yet.");
        }
        let count = requests.len();
        uniform_list("requests", count, move |range, _, _| {
            range.map(|i| request_row(i, &requests[i])).collect::<Vec<_>>()
        })
        .track_scroll(self.requests_scroll.clone())
        .flex_1()
        .min_h_0()
        .px(px(6.))
        .into_any_element()
    }

    fn footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let prompts = backend.prompts.len();
        let platform = backend.status.as_ref().map(|s| s.capabilities.platform.clone()).unwrap_or_default();
        div()
            .flex_none()
            .h(px(40.))
            .px(px(12.))
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(rgb(BORDER))
            .text_size(px(11.))
            .text_color(rgb(FAINT))
            .child(if prompts > 0 {
                div().text_color(rgb(ACCENT)).child(format!("{prompts} app(s) waiting for a decision"))
            } else {
                div().child(format!("backend: 127.0.0.1:{} {platform}", faiawooru_api::DEFAULT_PORT))
            })
            .child(div().flex_1())
            .child(
                div()
                    .id("quit")
                    .flex()
                    .items_center()
                    .gap_1()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(rgb(MUTED))
                    .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(DENY)))
                    .tooltip(tooltip("Stops the backend (every firewall rule is removed) and quits"))
                    .child(svg().path("icons/power.svg").size(px(12.)).text_color(rgb(MUTED)))
                    .child("Quit")
                    .on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.shutdown_and_quit(cx)))),
            )
    }
}

fn empty(text: &'static str) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.))
        .text_color(rgb(FAINT))
        .child(text)
        .into_any_element()
}

fn request_row(index: usize, request: &Request) -> impl IntoElement + use<> {
    let (dot, verb) = match request.action {
        Action::Allowed => (ALLOW, ""),
        Action::Blocked => (DENY, "blocked · "),
    };
    let target = match &request.host {
        Some(host) => format!("{host}:{}", request.port),
        None if request.remote.contains(':') => format!("[{}]:{}", request.remote, request.port),
        None => format!("{}:{}", request.remote, request.port),
    };
    let detail = format!(
        "{verb}{} · {}{}",
        request.protocol,
        request.remote,
        request.pid.map(|p| format!(" · pid {p}")).unwrap_or_default()
    );
    div()
        .id(("request", index))
        .h(px(40.))
        .flex()
        .items_center()
        .gap_2()
        .px(px(8.))
        .rounded(px(6.))
        .hover(|s| s.bg(rgb(PANEL)))
        .child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(dot)))
        .child(
            div()
                .flex_none()
                .w(px(56.))
                .text_size(px(11.))
                .text_color(rgb(FAINT))
                .child(clock(request.time_ms)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .text_size(px(12.))
                        .child(div().flex_none().max_w(px(130.)).truncate().child(request.name.clone()))
                        .child(div().flex_1().min_w_0().truncate().text_color(rgb(MUTED)).child(target)),
                )
                .child(div().text_size(px(10.5)).text_color(rgb(FAINT)).truncate().child(detail)),
        )
}

impl Render for Popup {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.view {
            View::Apps => self.apps(cx),
            View::Requests => self.requests(cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER))
            .font_family(ui_font())
            .text_color(rgb(TEXT))
            .child(self.header(cx))
            .children(self.banner(cx))
            .child(self.interface_tabs(cx))
            .child(self.overview(cx))
            .child(self.view_tabs(cx))
            .child(content)
            .child(self.footer(cx))
    }
}

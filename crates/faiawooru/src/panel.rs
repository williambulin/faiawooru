//! The main view, in one of two windows:
//! - the tray popup, which drops down from a menu bar / top panel and up from a taskbar at the bottom, and
//!   closes when it loses focus;
//! - a normal window (tray menu "Open in a window", or the popup's expand button) with minimize, maximize and
//!   close, that can be resized and stays open.
//!
//! Both show the interface tabs, the overall graph and three tabs: the apps with network activity (each with
//! its icon, graph, totals and an on / off switch), the request log, and settings. The apps and the requests
//! can be searched, filtered and sorted by clicking their column headers.

use crate::backend::{Backend, Connection};
use crate::graph::{bars, graph};
use crate::scrollbar::{Drag, scrollbar};
use crate::search::SearchBox;
use crate::theme::*;
use faiawooru_api::{Action, AppId, AppTraffic, Decision, Destination, InterfaceKind, Mode, Request, is_local};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const POPUP_WIDTH: f32 = 560.;
const POPUP_HEIGHT: f32 = 700.;
const WINDOW_WIDTH: f32 = 680.;
const WINDOW_HEIGHT: f32 = 820.;
const APP_ROW: f32 = 50.;
const DESTINATIONS_SHOWN: usize = 60;
const REQUEST_ROW: f32 = 40.;

// Column widths, shared by the headers and the rows.
const COL_GRAPH: f32 = 72.;
const COL_RATE: f32 = 66.;
const COL_TOTAL: f32 = 64.;
const COL_ACCESS: f32 = 102.;
const COL_TIME: f32 = 58.;
const COL_PROCESS: f32 = 132.;
const COL_STATUS: f32 = 70.;

/// Where the tray icon was clicked, in logical screen pixels.
#[derive(Clone, Copy, Debug)]
pub struct Anchor {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Popup,
    Window,
}

#[derive(Default)]
struct Windows {
    popup: Option<WindowHandle<Panel>>,
    popup_closed_at: Option<Instant>,
    window: Option<WindowHandle<Panel>>,
}
impl Global for Windows {}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Apps,
    Requests,
    Settings,
}

#[derive(Clone, Copy, PartialEq)]
enum AppSort {
    Name,
    Recent,
    Total,
    Access,
}

#[derive(Clone, Copy, PartialEq)]
enum AppFilter {
    All,
    Active,
    Allowed,
    Blocked,
}

#[derive(Clone, Copy, PartialEq)]
enum RequestSort {
    Time,
    Process,
    Destination,
    Status,
}

#[derive(Clone, Copy, PartialEq)]
enum RequestFilter {
    All,
    Allowed,
    Blocked,
}

pub struct Panel {
    backend: Entity<Backend>,
    kind: Kind,
    view: View,
    search: Entity<SearchBox>,
    app_sort: (AppSort, bool),
    app_filter: AppFilter,
    request_sort: (RequestSort, bool),
    request_filter: RequestFilter,
    /// Only this app's requests.
    request_app: Option<(AppId, String)>,
    apps_scroll: ScrollHandle,
    apps_drag: Drag,
    requests_scroll: UniformListScrollHandle,
    requests_drag: Drag,
    _subscriptions: Vec<Subscription>,
}

/// Opens the popup, or closes it when open.
pub fn toggle_popup(backend: Entity<Backend>, anchor: Option<Anchor>, cx: &mut App) {
    let state = cx.default_global::<Windows>();
    if let Some(handle) = state.popup.take() {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return;
    }
    // The click on the tray icon took the focus away from the popup and so closed it: that click meant "close".
    if state.popup_closed_at.is_some_and(|at| at.elapsed() < Duration::from_millis(400)) {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(placement(anchor, cx))),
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
    let opened = cx.open_window(options, |window, cx| cx.new(|cx| Panel::new(backend, Kind::Popup, window, cx)));
    match opened {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, _| {
                window.activate_window();
                crate::platform::bring_to_front(window);
            });
            cx.global_mut::<Windows>().popup = Some(handle);
        }
        Err(e) => eprintln!("faiawooru: could not open the popup: {e}"),
    }
}

/// Opens the main window, or brings it forward when it is open already.
pub fn open_window(backend: Entity<Backend>, cx: &mut App) {
    let existing = cx.default_global::<Windows>().window;
    if let Some(handle) = existing {
        let shown = handle.update(cx, |_, window, _| {
            window.activate_window();
            crate::platform::bring_to_front(window);
        });
        if shown.is_ok() {
            return;
        }
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx))),
        titlebar: Some(crate::titlebar::options("faiawooru")),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        window_min_size: Some(size(px(440.), px(520.))),
        window_decorations: crate::titlebar::decorations(),
        app_id: Some("faiawooru".into()),
        ..Default::default()
    };
    match cx.open_window(options, |window, cx| cx.new(|cx| Panel::new(backend, Kind::Window, window, cx))) {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            cx.global_mut::<Windows>().window = Some(handle);
        }
        Err(e) => eprintln!("faiawooru: could not open the window: {e}"),
    }
}

/// Next to the tray icon: above it when the icon is in the lower half of its display (a taskbar), below it
/// otherwise (a menu bar or top panel).
fn placement(anchor: Option<Anchor>, cx: &App) -> Bounds<Pixels> {
    let size = size(px(POPUP_WIDTH), px(POPUP_HEIGHT));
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

/// Whether the app may connect (at least somewhere: "local only" counts).
fn allowed(app: &AppTraffic, mode: Mode) -> bool {
    match app.rule {
        Some(decision) => decision != Decision::Deny,
        None => mode == Mode::AllowAll,
    }
}

/// For sorting by access: blocked, local only, following the mode, allowed.
fn access_rank(rule: Option<Decision>) -> u8 {
    match rule {
        Some(Decision::Deny) => 0,
        Some(Decision::Local) => 1,
        None => 2,
        Some(Decision::Allow) => 3,
    }
}

/// Whether a connection to `destination` goes through under the app's rule (when it has none of its own).
fn inherited(destination: &Destination, rule: Option<Decision>, mode: Mode) -> bool {
    match rule {
        Some(Decision::Allow) => true,
        Some(Decision::Deny) => false,
        Some(Decision::Local) => destination
            .addresses
            .first()
            .and_then(|a| a.parse().ok())
            .or_else(|| destination.host.parse().ok())
            .is_some_and(is_local),
        None => mode == Mode::AllowAll,
    }
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

/// The app's icon, or its initial on a tile.
pub(crate) fn app_icon(icon: Option<Arc<Image>>, name: &str, size: f32) -> AnyElement {
    match icon {
        Some(image) => img(image).flex_none().size(px(size)).into_any_element(),
        None => div()
            .flex_none()
            .size(px(size))
            .rounded(px(size / 4.))
            .bg(rgb(RAISED))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size * 0.55))
            .text_color(rgb(MUTED))
            .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
            .into_any_element(),
    }
}

/// A filter chip, with an icon before its label when `icon_name` is given.
fn chip(id: impl Into<ElementId>, icon_name: Option<(&str, u32)>, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .px(px(8.))
        .py(px(2.))
        .rounded_full()
        .text_size(px(11.))
        .cursor_pointer()
        .border_1()
        .when(selected, |d| d.border_color(rgb(ACCENT)).text_color(rgb(TEXT)).bg(rgb(RAISED)))
        .when(!selected, |d| d.border_color(rgb(BORDER)).text_color(rgb(MUTED)).hover(|s| s.text_color(rgb(TEXT))))
        .when_some(icon_name, |d, (name, color)| d.child(icon(name, 12., if selected { color } else { MUTED })))
        .child(label.into())
}

/// A clickable column header; `sorted` is `Some(descending)` when the list is sorted by it.
fn column(id: &'static str, label: &'static str, sorted: Option<bool>, align_end: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(3.))
        .when(align_end, |d| d.justify_end())
        .cursor_pointer()
        .text_color(rgb(if sorted.is_some() { TEXT } else { FAINT }))
        .hover(|s| s.text_color(rgb(TEXT)))
        .child(label)
        .when_some(sorted, |d, descending| {
            d.child(
                svg()
                    .path(if descending { "icons/chevron-down.svg" } else { "icons/chevron-up.svg" })
                    .size(px(10.))
                    .text_color(rgb(ACCENT)),
            )
        })
}

fn header_row() -> Div {
    div()
        .flex_none()
        .h(px(24.))
        .mx(px(6.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap_3()
        .text_size(px(10.5))
        .border_b_1()
        .border_color(rgb(BORDER))
}

impl Panel {
    fn new(backend: Entity<Backend>, kind: Kind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| SearchBox::new("Search", cx));
        let mut subscriptions = vec![
            cx.observe(&backend, |_, _, cx| cx.notify()),
            cx.observe(&search, |this, _, cx| {
                // A new query starts at the top.
                this.apps_scroll.set_offset(point(px(0.), px(0.)));
                this.requests_scroll.0.borrow().base_handle.set_offset(point(px(0.), px(0.)));
                cx.notify()
            }),
        ];
        if kind == Kind::Popup {
            subscriptions.push(cx.observe_window_activation(window, |_, window, cx| {
                // FAIAWOORU_SHOW (see main) keeps it open, for working on it.
                if !window.is_window_active() && std::env::var_os("FAIAWOORU_SHOW").is_none() {
                    let state = cx.default_global::<Windows>();
                    state.popup = None;
                    state.popup_closed_at = Some(Instant::now());
                    window.remove_window();
                }
            }));
        }
        Self {
            backend,
            kind,
            view: View::Apps,
            search,
            app_sort: (AppSort::Recent, true),
            app_filter: AppFilter::All,
            request_sort: (RequestSort::Time, true),
            request_filter: RequestFilter::All,
            request_app: None,
            apps_scroll: ScrollHandle::new(),
            apps_drag: Drag::default(),
            requests_scroll: UniformListScrollHandle::new(),
            requests_drag: Drag::default(),
            _subscriptions: subscriptions,
        }
    }

    fn query(&self, cx: &App) -> String {
        lower(self.search.read(cx).query().trim())
    }

    fn mode_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let mode = backend.mode();
        let can_block = backend.status.as_ref().is_some_and(|s| s.capabilities.can_block);
        let connected = backend.connection == Connection::Connected;
        let segment = |id: &'static str, icon_name: &'static str, label: &'static str, value: Mode, color: u32| {
            let selected = mode == value && connected;
            div()
                .id(id)
                .flex()
                .items_center()
                .gap(px(5.))
                .px(px(10.))
                .py(px(4.))
                .rounded(px(5.))
                .text_size(px(12.))
                .cursor_pointer()
                .when(selected, |d| d.bg(rgb(color)).text_color(rgb(0x101010)))
                .when(!selected, |d| d.text_color(rgb(MUTED)).hover(|s| s.text_color(rgb(TEXT))))
                .child(icon(icon_name, 14., if selected { 0x101010 } else { MUTED }))
                .child(label)
        };
        div()
            .flex()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(7.))
            .bg(rgb(PANEL))
            .border_1()
            .border_color(rgb(BORDER))
            .when(!can_block || !connected, |d| d.opacity(0.5))
            .child(segment("mode-allow", "lock-open", "Allow all", Mode::AllowAll, ALLOW).on_click(
                cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.set_mode(Mode::AllowAll, cx))),
            ))
            .child(segment("mode-enforce", "shield", "Ask & block", Mode::Enforce, ACCENT).when(can_block, |d| {
                d.on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.set_mode(Mode::Enforce, cx))))
            }))
    }

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let title = div()
            .flex()
            .items_center()
            .gap_2()
            .child(svg().path("icons/wall.svg").size(px(18.)).text_color(rgb(ACCENT)))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("faiawooru"));
        match self.kind {
            Kind::Window => {
                crate::titlebar::window_bar(title, self.mode_switch(cx), window.is_maximized()).into_any_element()
            }
            Kind::Popup => div()
                .flex_none()
                .h(px(52.))
                .px(px(14.))
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(rgb(BORDER))
                .child(title)
                .child(div().flex_1())
                .child(self.mode_switch(cx))
                .child(
                    div()
                        .id("open-window")
                        .flex_none()
                        .p(px(6.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)))
                        .tooltip(tooltip("Open in a window"))
                        .child(icon("expand", 15., MUTED))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let backend = this.backend.clone();
                            cx.defer(move |cx| open_window(backend, cx));
                            let state = cx.default_global::<Windows>();
                            state.popup = None;
                            state.popup_closed_at = Some(Instant::now());
                            window.remove_window();
                        })),
                )
                .into_any_element(),
        }
    }

    fn banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let backend = self.backend.read(cx);
        // The button: None, Some(false) "Retry", Some(true) "Restart backend".
        let (text, color, action) = match &backend.connection {
            Connection::Connected => {
                let status = backend.status.as_ref()?;
                if backend.outdated() {
                    (
                        format!(
                            "The backend is older than this app (API v{}, needs v{}): icons, destinations and the \
                             newer rules won't work. Rebuild it with `cargo build`, then restart it.",
                            status.api,
                            faiawooru_api::API_VERSION
                        ),
                        ACCENT,
                        Some(true),
                    )
                } else if let Some(error) = &status.error {
                    (format!("Firewall error: {error}"), DENY, None)
                } else if let Some(note) = status.capabilities.note.clone().filter(|_| !status.capabilities.can_block) {
                    (note, TX, None)
                } else {
                    return None;
                }
            }
            Connection::Connecting => ("Connecting to the backend…".into(), MUTED, None),
            Connection::Starting(_) => (
                "Starting the backend; approve the administrator prompt to let it manage the firewall.".into(),
                TX,
                None,
            ),
            Connection::Failed(e) => (e.clone(), DENY, Some(false)),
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
                .child(icon(
                    match color {
                        DENY => "error",
                        ACCENT => "warning",
                        MUTED => "schedule",
                        _ => "info",
                    },
                    16.,
                    color,
                ))
                .child(div().flex_1().min_w_0().child(text))
                .when(action == Some(false), |d| {
                    d.child(
                        icon_button("retry", "refresh", "Retry", color, false)
                            .on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.retry(cx)))),
                    )
                })
                .when(action == Some(true), |d| {
                    d.child(
                        icon_button("restart", "restart", "Restart backend", color, false)
                            .tooltip(tooltip("Stops the backend (its firewall rules go with it) and starts it again"))
                            .on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.restart_backend(cx)))),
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
            .child(icon_tab("iface-all", "globe", "All", selected.is_none()).on_click(
                cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.select_interface(None, cx))),
            ));
        for interface in interfaces {
            let id = interface.id.clone();
            let is_selected = selected.as_deref() == Some(id.as_str());
            let lower_name = lower(&interface.name);
            let kind_icon = match interface.kind {
                InterfaceKind::Wifi => "wifi",
                InterfaceKind::Vpn => "vpn",
                // Hyper-V / WSL / Docker switches and bridges.
                _ if ["vethernet", "virtual", "docker", "bridge", "wsl", "veth", "virbr"].iter().any(|v| lower_name.contains(v)) => {
                    "virtual"
                }
                _ if lower_name.contains("tailscale") || lower_name.contains("wireguard") => "vpn",
                InterfaceKind::Ethernet => "ethernet",
                _ => "network",
            };
            row = row.child(
                icon_tab(SharedString::from(format!("iface-{id}")), kind_icon, interface.name.clone(), is_selected)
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
        let blocked = traffic.blocked.clone();
        let blocked_total: u64 = blocked.iter().sum();
        let stat = |icon: &'static str, color: u32, rate_text: String, total_text: String| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(svg().path(icon).size(px(12.)).text_color(rgb(color)))
                .child(div().text_size(px(13.)).text_color(rgb(color)).child(rate_text))
                .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(total_text))
        };
        let graph_height = if self.kind == Kind::Window { 110. } else { 80. };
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.))
                            .text_color(rgb(FAINT))
                            .child(icon("history", 13., FAINT))
                            .child("last 10 min"),
                    ),
            )
            .child(div().h(px(graph_height)).w_full().child(graph(&total, 0, true)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(92.))
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(svg().path("icons/block.svg").size(px(11.)).text_color(rgb(DENY)))
                            .child(div().text_size(px(11.)).text_color(rgb(if blocked_total > 0 { DENY } else { FAINT })).child(
                                format!("{blocked_total} blocked"),
                            )),
                    )
                    .child(div().flex_1().h(px(22.)).child(bars(blocked, DENY))),
            )
    }

    fn view_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let apps = backend.traffic.apps.len();
        let requests = backend.requests.len();
        let select = |view: View| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.view = view;
                cx.notify();
            })
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px(px(12.))
            .pt(px(10.))
            .pb(px(6.))
            .child(icon_tab("view-apps", "apps", format!("Apps  {apps}"), self.view == View::Apps).on_click(select(View::Apps)))
            .child(
                icon_tab("view-requests", "requests", format!("Requests  {requests}"), self.view == View::Requests)
                    .on_click(select(View::Requests)),
            )
            .child(
                icon_tab("view-settings", "settings", "Settings", self.view == View::Settings).on_click(select(View::Settings)),
            )
            .child(div().flex_1())
            .when(self.view != View::Settings, |d| d.child(div().w(px(190.)).text_size(px(12.)).child(self.search.clone())))
    }

    // ---- apps ---------------------------------------------------------------------------------------------------

    fn sort_apps(&mut self, key: AppSort, cx: &mut Context<Self>) {
        self.app_sort = if self.app_sort.0 == key {
            (key, !self.app_sort.1)
        } else {
            // Names A→Z and blocked apps first; numbers biggest first.
            (key, matches!(key, AppSort::Recent | AppSort::Total))
        };
        cx.notify();
    }

    fn visible_apps(&self, cx: &App) -> Vec<AppTraffic> {
        let backend = self.backend.read(cx);
        let mode = backend.mode();
        let query = self.query(cx);
        let mut apps: Vec<AppTraffic> = backend
            .traffic
            .apps
            .iter()
            .filter(|a| match self.app_filter {
                AppFilter::All => true,
                AppFilter::Active => a.rx_total + a.tx_total > 0 || a.connections > 0,
                AppFilter::Allowed => allowed(a, mode),
                AppFilter::Blocked => !allowed(a, mode),
            })
            .filter(|a| {
                query.is_empty()
                    || lower(&a.name).contains(&query)
                    || lower(&a.app.path).contains(&query)
                    || a.app.service.as_deref().is_some_and(|s| lower(s).contains(&query))
            })
            .cloned()
            .collect();
        let (key, descending) = self.app_sort;
        apps.sort_by(|a, b| {
            let order = match key {
                AppSort::Name => Ordering::Equal,
                // Blocked (false) before allowed; among them, explicit rules first.
                AppSort::Access => access_rank(a.rule)
                    .cmp(&access_rank(b.rule))
                    .then(allowed(a, mode).cmp(&allowed(b, mode))),
                AppSort::Recent => (a.rx_total + a.tx_total)
                    .cmp(&(b.rx_total + b.tx_total))
                    .then((a.rx_rate + a.tx_rate).cmp(&(b.rx_rate + b.tx_rate))),
                AppSort::Total => (a.lifetime_rx + a.lifetime_tx).cmp(&(b.lifetime_rx + b.lifetime_tx)),
            };
            let by_name = lower(&a.name).cmp(&lower(&b.name));
            let order = if key == AppSort::Name { by_name } else { order };
            if descending { order.reverse() } else { order }.then(by_name)
        });
        apps
    }

    fn app_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = |id: &'static str, icon_name: Option<(&'static str, u32)>, label: &'static str, value: AppFilter| {
            chip(id, icon_name, label, self.app_filter == value).on_click(cx.listener(move |this, _, _, cx| {
                this.app_filter = value;
                cx.notify();
            }))
        };
        div()
            .flex_none()
            .flex()
            .gap_1()
            .px(px(12.))
            .pb(px(6.))
            .child(filter("apps-all", None, "All", AppFilter::All))
            .child(filter("apps-active", Some(("active", TX)), "Active", AppFilter::Active))
            .child(filter("apps-allowed", Some(("allowed", ALLOW)), "Allowed", AppFilter::Allowed))
            .child(filter("apps-blocked", Some(("block", DENY)), "Blocked", AppFilter::Blocked))
    }

    fn apps_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (key, descending) = self.app_sort;
        let sorted = |k: AppSort| (key == k).then_some(descending);
        let sort = |k: AppSort| cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.sort_apps(k, cx));
        header_row()
            .child(column("sort-name", "Name", sorted(AppSort::Name), false).flex_1().pl(px(30.)).on_click(sort(AppSort::Name)))
            .child(
                column("sort-recent", "Last 10 min", sorted(AppSort::Recent), true)
                    .flex_none()
                    .w(px(COL_GRAPH + COL_RATE + 12.))
                    .on_click(sort(AppSort::Recent)),
            )
            .child(
                column("sort-total", "Total", sorted(AppSort::Total), true)
                    .flex_none()
                    .w(px(COL_TOTAL))
                    .tooltip(tooltip("Everything the app has sent and received since faiawooru first saw it"))
                    .on_click(sort(AppSort::Total)),
            )
            .child(
                column("sort-access", "Access", sorted(AppSort::Access), true)
                    .flex_none()
                    .w(px(COL_ACCESS))
                    .on_click(sort(AppSort::Access)),
            )
    }

    fn apps(&self, cx: &mut Context<Self>) -> AnyElement {
        let backend = self.backend.read(cx);
        let mode = backend.mode();
        let empty_list = backend.traffic.apps.is_empty();
        let icons = backend.icons.clone();
        let apps = self.visible_apps(cx);
        // Rows share the busiest app's scale, so their graphs compare.
        let peak = apps.iter().map(|a| a.history.peak()).max().unwrap_or(0);
        let body = if apps.is_empty() {
            empty(if empty_list { "No network activity yet." } else { "Nothing matches." })
        } else {
            let mut list = div()
                .id("apps")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.apps_scroll)
                .flex()
                .flex_col()
                .pl(px(6.))
                .pr(px(12.))
                .pb(px(6.));
            for (index, app) in apps.into_iter().enumerate() {
                let icon = icons.get(&app.app.path).cloned().flatten();
                let open = backend_expanded(&self.backend, &app.app, cx);
                let destinations = open.then(|| self.destination_list(index, &app, mode, cx));
                list = list.child(self.app_row(index, app, icon, mode, peak, open, cx)).children(destinations);
            }
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(list)
                .child(scrollbar(self.apps_scroll.clone(), self.apps_drag.clone()))
                .into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.app_filters(cx))
            .child(self.apps_header(cx))
            .child(body)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn app_row(
        &self,
        index: usize,
        app: AppTraffic,
        icon: Option<Arc<Image>>,
        mode: Mode,
        peak: u64,
        open: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let full_path = app.app.path.clone();
        let mut subtitle = match &app.app.service {
            Some(service) => format!("{} · {service}", app.app.file_name()),
            // The popup is too narrow for whole paths: the folder and the file, the rest on hover.
            None if self.kind == Kind::Popup => short_path(&app.app.path),
            None => app.app.path.clone(),
        };
        if app.host_rules > 0 {
            subtitle = format!("{} destination rule{} · {subtitle}", app.host_rules, if app.host_rules == 1 { "" } else { "s" });
        }
        if app.blocked_attempts > 0 {
            subtitle = format!("{} blocked · {subtitle}", app.blocked_attempts);
        }
        let lifetime = app.lifetime_rx + app.lifetime_tx;
        let toggle_id = app.app.clone();
        let following = match mode {
            Mode::AllowAll => "Follow the mode: allowed (Allow all)",
            Mode::Enforce => "Follow the mode: blocked, and asked about (Ask & block)",
        };
        let access = {
            let rule = app.rule;
            let mut toggles = icon_toggles();
            for (n, (icon, color, value, tip)) in [
                ("block", DENY, Some(Decision::Deny), "Block everywhere"),
                ("lan", LOCAL, Some(Decision::Local), "Local network only (LAN, Tailscale)"),
                ("inherit", MUTED, None, following),
                ("check", ALLOW, Some(Decision::Allow), "Allow everywhere"),
            ]
            .into_iter()
            .enumerate()
            {
                let app_id = app.app.clone();
                toggles = toggles.child(
                    icon_toggle(("access", index * 4 + n), icon, color, rule == value, tip).on_click(cx.listener(
                        move |this, _, _, cx| {
                            cx.stop_propagation();
                            let app = app_id.clone();
                            this.backend.update(cx, |b, cx| b.set_rule(app, value, cx));
                        },
                    )),
                );
            }
            toggles
        };
        let effective = if allowed(&app, mode) { if app.rule == Some(Decision::Local) { LOCAL } else { ALLOW } } else { DENY };
        div()
            .id(("app", index))
            .flex_none()
            .h(px(APP_ROW))
            .flex()
            .items_center()
            .gap_3()
            .px(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(open, |d| d.bg(rgb(PANEL)))
            .hover(|s| s.bg(rgb(PANEL)))
            .on_click(cx.listener(move |this, _, _, cx| {
                let app = toggle_id.clone();
                this.backend.update(cx, |b, cx| b.toggle_expanded(app, cx));
            }))
            .child(
                svg()
                    .flex_none()
                    .path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" })
                    .size(px(10.))
                    .text_color(rgb(FAINT)),
            )
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(app_icon(icon, &app.name, 22.))
                    // What actually happens to the app right now.
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(8.))
                            .rounded_full()
                            .border_1()
                            .border_color(rgb(BG))
                            .bg(rgb(effective)),
                    ),
            )
            .child(
                div()
                    .id(("app-name", index))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .tooltip(tooltip(full_path))
                    .child(div().text_size(px(13.)).truncate().child(app.name.clone()))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(rgb(if app.blocked_attempts > 0 { DENY } else { FAINT }))
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(div().flex_none().w(px(COL_GRAPH)).h(px(30.)).child(graph(&app.history, peak, false)))
            .child(
                div()
                    .flex_none()
                    .w(px(COL_RATE))
                    .flex()
                    .flex_col()
                    .items_end()
                    .text_size(px(11.))
                    .child(div().text_color(rgb(RX)).child(format!("↓ {}", rate(app.rx_rate))))
                    .child(div().text_color(rgb(TX)).child(format!("↑ {}", rate(app.tx_rate)))),
            )
            .child(
                div()
                    .id(("app-total", index))
                    .flex_none()
                    .w(px(COL_TOTAL))
                    .flex()
                    .flex_col()
                    .items_end()
                    .text_size(px(11.))
                    .text_color(rgb(MUTED))
                    .tooltip(tooltip(format!("↓ {}   ↑ {}", bytes(app.lifetime_rx), bytes(app.lifetime_tx))))
                    .child(if lifetime > 0 { bytes(lifetime) } else { "–".into() }),
            )
            .child(div().flex_none().w(px(COL_ACCESS)).flex().justify_end().child(access))
    }

    /// The places an app connected or tried to, each with block / follow the app / allow.
    fn destination_list(&self, index: usize, app: &AppTraffic, mode: Mode, cx: &mut Context<Self>) -> AnyElement {
        let list = self.backend.read(cx).destinations.get(&app.app).cloned();
        let failed = self.backend.read(cx).destination_errors.get(&app.app).cloned();
        let frame = div()
            .flex_none()
            .ml(px(36.))
            .mr(px(4.))
            .mb(px(6.))
            .pl(px(10.))
            .border_l_1()
            .border_color(rgb(BORDER))
            .flex()
            .flex_col();
        let Some(list) = list else {
            let (text, color) = match failed {
                Some(e) => (format!("Couldn't load the destinations: {e}"), DENY),
                None => ("Loading…".to_string(), FAINT),
            };
            return frame.child(div().py(px(6.)).text_size(px(11.)).text_color(rgb(color)).child(text)).into_any_element();
        };
        let (app_id, app_name) = (app.app.clone(), app.name.clone());
        let more = list.len().saturating_sub(DESTINATIONS_SHOWN);
        let inherit_tip = match app.rule {
            Some(Decision::Allow) => "Follow the app: allowed",
            Some(Decision::Deny) => "Follow the app: blocked",
            Some(Decision::Local) => "Follow the app: allowed on the local network only",
            None if mode == Mode::AllowAll => "Follow the app, which follows the mode: allowed",
            None => "Follow the app, which follows the mode: asked about",
        };
        let mut frame = frame.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .py(px(4.))
                .text_size(px(10.5))
                .text_color(rgb(FAINT))
                .child(if list.is_empty() {
                    "No destinations seen yet.".to_string()
                } else {
                    format!("{} destination{} seen", list.len(), if list.len() == 1 { "" } else { "s" })
                })
                .child(div().flex_1())
                .child(
                    div()
                        .id(("show-requests", index))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .cursor_pointer()
                        .text_color(rgb(MUTED))
                        .hover(|s| s.text_color(rgb(ACCENT)))
                        .child(icon("requests", 12., MUTED))
                        .child("Show requests")
                        .child(icon("forward", 12., MUTED))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.request_app = Some((app_id.clone(), app_name.clone()));
                            this.view = View::Requests;
                            cx.notify();
                        })),
                ),
        );
        // Undecided ones first (they're what's left to decide), then blocked, then allowed; the
        // backend's order (most recent first) within each.
        let mut list = list;
        list.sort_by_key(|d| match d.rule {
            None => 0,
            Some(Decision::Deny) => 1,
            Some(Decision::Allow | Decision::Local) => 2,
        });
        for (n, destination) in list.into_iter().take(DESTINATIONS_SHOWN).enumerate() {
            let through = match destination.rule {
                Some(decision) => decision != Decision::Deny,
                None => inherited(&destination, app.rule, mode),
            };
            let addresses = destination
                .addresses
                .iter()
                .filter(|a| **a != destination.host)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            let mut stats = format!("{}×", destination.attempts);
            if destination.blocked > 0 {
                stats.push_str(&format!(" · {} blocked", destination.blocked));
            }
            if destination.last_ms > 0 {
                stats.push_str(&format!(" · {}", ago(destination.last_ms)));
            }
            let mut toggles = icon_toggles();
            for (k, (icon, color, value, tip)) in [
                ("block", DENY, Some(Decision::Deny), "Block this destination (and its subdomains)"),
                ("inherit", MUTED, None, inherit_tip),
                ("check", ALLOW, Some(Decision::Allow), "Allow this destination (and its subdomains)"),
            ]
            .into_iter()
            .enumerate()
            {
                let (app, host) = (app.app.clone(), destination.host.clone());
                toggles = toggles.child(
                    icon_toggle(("dest", (index << 16) | (n << 2) | k), icon, color, destination.rule == value, tip)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let (app, host) = (app.clone(), host.clone());
                            this.backend.update(cx, |b, cx| b.set_host_rule(app, host, value, cx));
                        })),
                );
            }
            frame = frame.child(
                div()
                    .flex_none()
                    .h(px(34.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(6.))
                    .rounded(px(6.))
                    .hover(|s| s.bg(rgb(PANEL)))
                    .child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(if through { ALLOW } else { DENY })))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().text_size(px(12.)).truncate().child(destination.host.clone()))
                            .when(!addresses.is_empty(), |d| {
                                d.child(div().text_size(px(10.)).text_color(rgb(FAINT)).truncate().child(addresses))
                            }),
                    )
                    .child(div().flex_none().text_size(px(10.5)).text_color(rgb(FAINT)).child(stats))
                    .child(toggles),
            );
        }
        if more > 0 {
            frame = frame.child(
                div().py(px(4.)).text_size(px(10.5)).text_color(rgb(FAINT)).child(format!("and {more} older…")),
            );
        }
        frame.into_any_element()
    }

    // ---- requests -----------------------------------------------------------------------------------------------

    fn sort_requests(&mut self, key: RequestSort, cx: &mut Context<Self>) {
        self.request_sort = if self.request_sort.0 == key {
            (key, !self.request_sort.1)
        } else {
            // Newest first; names A→Z; blocked first.
            (key, key == RequestSort::Time)
        };
        cx.notify();
    }

    fn visible_requests(&self, cx: &App) -> Vec<Request> {
        let backend = self.backend.read(cx);
        let query = self.query(cx);
        let mut requests: Vec<Request> = backend
            .requests
            .iter()
            .filter(|r| match self.request_filter {
                RequestFilter::All => true,
                RequestFilter::Allowed => r.action == Action::Allowed,
                RequestFilter::Blocked => r.action == Action::Blocked,
            })
            .filter(|r| self.request_app.as_ref().is_none_or(|(app, _)| &r.app == app))
            .filter(|r| {
                query.is_empty()
                    || lower(&r.name).contains(&query)
                    || r.host.as_deref().is_some_and(|h| lower(h).contains(&query))
                    || r.remote.contains(&query)
                    || r.port.to_string() == query
                    || lower(&r.app.path).contains(&query)
            })
            .cloned()
            .collect();
        let (key, descending) = self.request_sort;
        let destination = |r: &Request| lower(r.host.as_deref().unwrap_or(&r.remote));
        requests.sort_by(|a, b| {
            let order = match key {
                RequestSort::Time => a.id.cmp(&b.id),
                RequestSort::Process => lower(&a.name).cmp(&lower(&b.name)),
                RequestSort::Destination => destination(a).cmp(&destination(b)),
                // Blocked first when ascending.
                RequestSort::Status => (a.action == Action::Allowed).cmp(&(b.action == Action::Allowed)),
            };
            if descending { order.reverse() } else { order }.then(b.id.cmp(&a.id))
        });
        requests
    }

    fn request_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = |id: &'static str, icon_name: Option<(&'static str, u32)>, label: &'static str, value: RequestFilter| {
            chip(id, icon_name, label, self.request_filter == value).on_click(cx.listener(move |this, _, _, cx| {
                this.request_filter = value;
                cx.notify();
            }))
        };
        div()
            .flex_none()
            .flex()
            .gap_1()
            .px(px(12.))
            .pb(px(6.))
            .child(filter("requests-all", None, "All", RequestFilter::All))
            .child(filter("requests-allowed", Some(("allowed", ALLOW)), "Allowed", RequestFilter::Allowed))
            .child(filter("requests-blocked", Some(("block", DENY)), "Blocked", RequestFilter::Blocked))
            .when_some(self.request_app.clone(), |d, (_, name)| {
                d.child(
                    chip("requests-app", Some(("apps", ACCENT)), format!("Process: {name}"), true)
                        .tooltip(tooltip("Click to show every process"))
                        .child(icon("close", 11., MUTED))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_app = None;
                            cx.notify();
                        })),
                )
            })
            .when(self.request_app.is_none(), |d| {
                d.child(div().text_size(px(10.5)).text_color(rgb(FAINT)).pl(px(4.)).child("click a process to filter by it"))
            })
    }

    fn requests_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (key, descending) = self.request_sort;
        let sorted = |k: RequestSort| (key == k).then_some(descending);
        let sort = |k: RequestSort| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.sort_requests(k, cx))
        };
        header_row()
            .child(
                column("sort-time", "Time", sorted(RequestSort::Time), false)
                    .flex_none()
                    .w(px(COL_TIME + 15.))
                    .on_click(sort(RequestSort::Time)),
            )
            .child(
                column("sort-process", "Process", sorted(RequestSort::Process), false)
                    .flex_none()
                    .w(px(COL_PROCESS))
                    .on_click(sort(RequestSort::Process)),
            )
            .child(
                column("sort-destination", "Destination", sorted(RequestSort::Destination), false)
                    .flex_1()
                    .on_click(sort(RequestSort::Destination)),
            )
            .child(div().flex_none().w(px(54.)))
            .child(
                column("sort-status", "Status", sorted(RequestSort::Status), true)
                    .flex_none()
                    .w(px(COL_STATUS))
                    .on_click(sort(RequestSort::Status)),
            )
    }

    fn requests(&self, cx: &mut Context<Self>) -> AnyElement {
        let any = !self.backend.read(cx).requests.is_empty();
        let icons = Rc::new(self.backend.read(cx).icons.clone());
        let decisions = Rc::new(self.backend.read(cx).host_decisions.clone());
        let requests = Rc::new(self.visible_requests(cx));
        let body = if requests.is_empty() {
            empty(if any { "Nothing matches." } else { "No requests seen yet." })
        } else {
            let this = cx.entity().downgrade();
            let count = requests.len();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list("requests", count, move |range, _, _| {
                        range.map(|i| request_row(i, &requests[i], &icons, &decisions, this.clone())).collect::<Vec<_>>()
                    })
                    .track_scroll(self.requests_scroll.clone())
                    .size_full()
                    .pl(px(6.))
                    .pr(px(12.)),
                )
                .child(scrollbar(self.requests_scroll.0.borrow().base_handle.clone(), self.requests_drag.clone()))
                .into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.request_filters(cx))
            .child(self.requests_header(cx))
            .child(body)
            .into_any_element()
    }

    // ---- settings -----------------------------------------------------------------------------------------------

    fn settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let backend = self.backend.read(cx);
        let status = backend.status.clone();
        let autostart = backend.autostart();
        let can_stall = status.as_ref().is_some_and(|s| s.capabilities.can_stall);
        let stall = status.as_ref().is_some_and(|s| s.stall);
        let platform = status.as_ref().map(|s| s.capabilities.platform.clone()).unwrap_or_default();
        let backend_autostart = status.as_ref().and_then(|s| s.autostart);
        let connected = backend.connection == Connection::Connected;

        let row = |icon_name: &'static str, title: &'static str, description: String, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_4()
                .px(px(12.))
                .py(px(12.))
                .rounded(px(8.))
                .bg(rgb(PANEL))
                .border_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex_none()
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(rgb(RAISED))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(icon_name, 18., MUTED)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(13.)).child(title))
                        .child(div().text_size(px(11.)).text_color(rgb(MUTED)).child(description)),
                )
                .child(control)
        };

        let autostart_text = match backend_autostart {
            Some(_) => "Starts faiawooru and its backend when you log in, without an administrator prompt. \
                        The backend also starts without a prompt from then on."
                .to_string(),
            None => "Starts faiawooru when you log in.".to_string(),
        };
        let stall_text = if can_stall || platform != "windows" {
            "Blocked apps see their connections time out, as if nothing answered, instead of failing at once. \
             Some apps then wait longer before giving up; others stop retrying."
                .to_string()
        } else {
            "Not available on Windows: the firewall there refuses connections at once, and dropping them silently \
             needs a kernel driver."
                .to_string()
        };

        div()
            .id("settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .px(px(12.))
            .pb(px(12.))
            .child(row(
                "login",
                "Start at login",
                autostart_text,
                switch("set-autostart", autostart, !connected && backend_autostart.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.backend.update(cx, |b, cx| b.set_autostart(!autostart, cx))
                    }))
                    .into_any_element(),
            ))
            .child(row(
                "timer",
                "Time out blocked connections",
                stall_text,
                switch("set-stall", stall, !can_stall)
                    .when(can_stall, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| this.backend.update(cx, |b, cx| b.set_stall(!stall, cx))))
                    })
                    .when(!can_stall, |d| d.cursor_default())
                    .into_any_element(),
            ))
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
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(rgb(ACCENT))
                    .child(icon("schedule", 13., ACCENT))
                    .child(if prompts == 1 {
                        "1 app is waiting for a decision".to_string()
                    } else {
                        format!("{prompts} apps are waiting for a decision")
                    })
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(icon("dns", 13., FAINT))
                    .child(format!("backend: 127.0.0.1:{} {platform}", self.backend.read(cx).port))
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
                    .child(icon("power", 14., MUTED))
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

fn request_row(
    index: usize,
    request: &Request,
    icons: &HashMap<String, Option<Arc<Image>>>,
    decisions: &HashMap<(AppId, String), Decision>,
    panel: WeakEntity<Panel>,
) -> impl IntoElement + use<> {
    let host = request.host.clone().unwrap_or_else(|| request.remote.clone());
    let decided = decisions.get(&(request.app.clone(), host.clone())).copied();
    let group = SharedString::from(format!("request-row-{index}"));
    let mut toggles = icon_toggles().when(decided.is_none(), |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)));
    for (k, (icon, color, value, tip)) in [
        ("block", DENY, Decision::Deny, format!("Block {host} (and its subdomains) for {}", request.name)),
        ("check", ALLOW, Decision::Allow, format!("Always allow {host} (and its subdomains) for {}", request.name)),
    ]
    .into_iter()
    .enumerate()
    {
        let (app, host, panel) = (request.app.clone(), host.clone(), panel.clone());
        let selected = decided == Some(value);
        let tip = if selected { format!("{tip}\nSet: click to follow the app again") } else { tip };
        toggles = toggles.child(icon_toggle(("request-rule", index * 2 + k), icon, color, selected, tip).on_click(
            move |_, _, cx| {
                cx.stop_propagation();
                let (app, host) = (app.clone(), host.clone());
                let decision = if selected { None } else { Some(value) };
                let _ = panel.update(cx, |this, cx| this.backend.update(cx, |b, cx| b.set_host_rule(app, host, decision, cx)));
            },
        ));
    }
    let (color, status, status_icon) = match request.action {
        Action::Allowed => (ALLOW, "allowed", "allowed"),
        Action::Blocked => (DENY, "blocked", "block"),
    };
    let target = match &request.host {
        Some(host) => format!("{host}:{}", request.port),
        None if request.remote.contains(':') => format!("[{}]:{}", request.remote, request.port),
        None => format!("{}:{}", request.remote, request.port),
    };
    let detail = format!(
        "{} · {}{}",
        request.protocol,
        request.remote,
        request.pid.map(|p| format!(" · pid {p}")).unwrap_or_default()
    );
    let app_image = icons.get(&request.app.path).cloned().flatten();
    let (app, name) = (request.app.clone(), request.name.clone());
    div()
        .id(("request", index))
        .group(group)
        .w_full()
        .h(px(REQUEST_ROW))
        .flex()
        .items_center()
        .gap_3()
        .px(px(8.))
        .rounded(px(6.))
        .hover(|s| s.bg(rgb(PANEL)))
        .child(
            div()
                .flex_none()
                .w(px(COL_TIME + 15.))
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(color)))
                .child(div().text_size(px(11.)).text_color(rgb(FAINT)).child(clock(request.time_ms))),
        )
        .child(
            div()
                .id(("request-process", index))
                .flex_none()
                .w(px(COL_PROCESS))
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(ACCENT)))
                .tooltip(tooltip(format!("{}\nClick to show only this process", request.app.path)))
                .on_click(move |_, _, cx| {
                    let _ = panel.update(cx, |this, cx| {
                        this.request_app = Some((app.clone(), name.clone()));
                        cx.notify();
                    });
                })
                .child(app_icon(app_image, &request.name, 16.))
                .child(div().min_w_0().truncate().text_size(px(12.)).child(request.name.clone())),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(px(12.)).truncate().text_color(rgb(TEXT)).child(target))
                .child(div().text_size(px(10.5)).text_color(rgb(FAINT)).truncate().child(detail)),
        )
        .child(toggles)
        .child(
            div()
                .flex_none()
                .w(px(COL_STATUS))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(3.))
                .text_size(px(11.))
                .text_color(rgb(color))
                .child(icon(status_icon, 12., color))
                .child(status),
        )
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.view {
            View::Apps => self.apps(cx),
            View::Requests => self.requests(cx),
            View::Settings => self.settings(cx),
        };
        let search_focus = self.search.read(cx).focus.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER))
            .font_family(ui_font())
            .text_color(rgb(TEXT))
            .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                // Ctrl+F / Cmd+F: search.
                if event.keystroke.key == "f" && event.keystroke.modifiers.secondary() {
                    window.focus(&search_focus);
                    cx.stop_propagation();
                }
            }))
            .when(self.kind == Kind::Window, |d| {
                d.on_mouse_down(MouseButton::Left, |event, window, cx| {
                    if crate::titlebar::resize_edges(window, event.position) {
                        cx.stop_propagation();
                    }
                })
            })
            .child(self.header(window, cx))
            .children(self.banner(cx))
            .child(self.interface_tabs(cx))
            .child(self.overview(cx))
            .child(self.view_tabs(cx))
            .child(content)
            .child(self.footer(cx))
    }
}

/// `C:\Program Files (x86)\Steam\steam.exe` → `…\steam\steam.exe`: the folder and the file.
fn short_path(path: &str) -> String {
    let parts = path.split(['\\', '/']).filter(|p| !p.is_empty()).collect::<Vec<_>>();
    if parts.len() <= 2 {
        return path.to_string();
    }
    let separator = if path.contains('\\') { '\\' } else { '/' };
    format!("…{separator}{}{separator}{}", parts[parts.len() - 2], parts[parts.len() - 1])
}

fn backend_expanded(backend: &Entity<Backend>, app: &AppId, cx: &App) -> bool {
    backend.read(cx).expanded.contains(app)
}

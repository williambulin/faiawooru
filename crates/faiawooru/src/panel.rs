//! The main view, in one of two windows:
//! - the tray popup, which drops down from a menu bar / top panel and up from a taskbar at the bottom, and
//!   closes when it loses focus;
//! - a normal window (tray menu "Open in a window", or the popup's expand button) with minimize, maximize and
//!   close, that can be resized and stays open.
//!
//! Both show the interface tabs, the overall graph and three tabs: the apps with network activity (each with
//! its icon, graph, totals and an on / off switch), the request log, and settings. The apps and the requests
//! can be searched, filtered and sorted by clicking their column headers.

use crate::backend::{Backend, Connection, UiSettings};
use crate::theme::{LOCAL, RX, TX};
use buhin::format::{ago_ms, bytes, clock, count, rate};
use buhin::prelude::*;
use buhin::{titlebar, window};
use faiawooru_api::{
    Action, AppId, AppTraffic, Decision, InterfaceKind, Request, Series, TopDestination, Zone, ZoneMode, ZoneModes, ZoneRules,
};
use gpui::prelude::FluentBuilder;
use gpui::*;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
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
const COL_ACCESS: f32 = 92.;
const COL_RULES: f32 = 40.;
/// How see-through hidden apps are.
const HIDDEN_OPACITY: f32 = 0.4;
const COL_TIME: f32 = 58.;
const COL_PROCESS: f32 = 132.;
const COL_STATUS: f32 = 70.;
const COL_APP: f32 = 120.;
const COL_HITS: f32 = 60.;
const COL_BLOCKED: f32 = 52.;
const COL_LAST: f32 = 58.;
const COL_RULE: f32 = 80.;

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
    Destinations,
    Settings,
}

#[derive(Clone, Copy, PartialEq)]
enum AppSort {
    Name,
    Recent,
    Total,
    Rules,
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
enum TopSort {
    Hits,
    Blocked,
    Host,
    App,
    Last,
}

/// Which destinations: every one, those that got through at least once, those blocked at least once.
#[derive(Clone, Copy, PartialEq)]
enum TopFilter {
    All,
    Passed,
    Blocked,
    /// Temporary allows that are still on.
    Temporary,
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
    search: Entity<TextInput>,
    /// The Apps menu's own search, pinned at its top.
    app_search: Entity<TextInput>,
    app_sort: (AppSort, bool),
    app_filter: AppFilter,
    request_sort: (RequestSort, bool),
    request_filter: RequestFilter,
    /// Only this app's requests.
    request_app: Option<(AppId, String)>,
    apps_scroll: ScrollHandle,
    apps_bar: Scrollbar,
    app_menu_scroll: ScrollHandle,
    app_menu_bar: Scrollbar,
    requests_scroll: UniformListScrollHandle,
    requests_bar: Scrollbar,
    top_sort: (TopSort, bool),
    top_filter: TopFilter,
    /// Apps whose expanded destination list shows everything, not just the first `DESTINATIONS_SHOWN`.
    dest_all: HashSet<AppId>,
    /// Apps whose expanded destination list shows only destinations with a rule or a temporary allow.
    dest_custom: HashSet<AppId>,
    /// Requests and Destinations: the apps unticked in the Apps menu, and whether hidden apps show (dimmed).
    excluded_apps: HashSet<AppId>,
    show_hidden: bool,
    /// The Apps menu is open.
    app_menu: bool,
    /// When a click outside closed it: the click on its own button that follows mustn't reopen it.
    app_menu_closed: Option<Instant>,
    /// The zones switched off in the Requests list (all on by default).
    request_zones_off: HashSet<Zone>,
    /// The zones switched off in the Destinations list (all on by default).
    top_zones_off: HashSet<Zone>,
    top_scroll: UniformListScrollHandle,
    top_bar: Scrollbar,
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
    let options = window::popup_options(anchor, size(px(POPUP_WIDTH), px(POPUP_HEIGHT)), "faiawooru", cx);
    let opened = cx.open_window(options, |window, cx| cx.new(|cx| Panel::new(backend, Kind::Popup, window, cx)));
    match opened {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, _| window::bring_to_front(window));
            cx.global_mut::<Windows>().popup = Some(handle);
        }
        Err(e) => eprintln!("faiawooru: could not open the popup: {e}"),
    }
}

/// Opens the main window, or brings it forward when it is open already.
pub fn open_window(backend: Entity<Backend>, cx: &mut App) {
    let existing = cx.default_global::<Windows>().window;
    if let Some(handle) = existing {
        let shown = handle.update(cx, |_, window, _| window::bring_to_front(window));
        if shown.is_ok() {
            return;
        }
    }
    let options = window::options(
        "faiawooru",
        size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)),
        Some(size(px(440.), px(520.))),
        cx,
    );
    match cx.open_window(options, |window, cx| cx.new(|cx| Panel::new(backend, Kind::Window, window, cx))) {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
            cx.global_mut::<Windows>().window = Some(handle);
        }
        Err(e) => eprintln!("faiawooru: could not open the window: {e}"),
    }
}

pub(crate) fn zone_icon(zone: Zone) -> &'static str {
    match zone {
        Zone::Lan => "lan",
        Zone::Tailnet => "vpn",
        Zone::Internet => "globe",
    }
}

/// What a zone's mode does, in a few words.
pub(crate) fn mode_text(mode: ZoneMode) -> &'static str {
    match mode {
        ZoneMode::Allow => "allowed",
        ZoneMode::Block => "blocked",
        ZoneMode::Ask => "blocked and asked about",
    }
}

pub(crate) fn mode_color(mode: ZoneMode) -> u32 {
    match mode {
        ZoneMode::Allow => theme().success,
        ZoneMode::Block => theme().danger,
        ZoneMode::Ask => theme().accent,
    }
}

/// Whether the app gets through in `zone`: its rule there, else the zone's mode.
fn zone_allowed(rules: &ZoneRules, modes: ZoneModes, zone: Zone) -> bool {
    match rules.get(zone) {
        Some(decision) => decision == Decision::Allow,
        None => modes.get(zone) == ZoneMode::Allow,
    }
}

/// In how many of `zones` the app gets through.
fn allowed_zones(app: &AppTraffic, modes: ZoneModes, zones: &[Zone]) -> usize {
    zones.iter().filter(|z| zone_allowed(&app.rules, modes, **z)).count()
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
            .bg(rgb(theme().raised))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(size * 0.55))
            .text_color(rgb(theme().muted))
            .child(name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default())
            .into_any_element(),
    }
}

/// A zone's chip in an app row: its icon in `color`, on a tinted fill when it's the app's own rule.
fn zone_chip(id: impl Into<ElementId>, zone: Zone, color: u32, own_rule: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .w(px(26.))
        .h(px(22.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(own_rule, |d| d.bg(rgba((color << 8) | 0x2e)))
        .hover(|s| s.bg(rgb(theme().hover)))
        .child(icon(zone_icon(zone), 14., color).when(!own_rule, |d| d.opacity(0.55)))
}

/// The download / upload graph of `series`; `peak` sets the scale (0: the series' own peak).
fn graph(series: &Series, peak: u64, grid: bool) -> impl IntoElement {
    let values = |v: &[u64]| v.iter().map(|&x| x as f32).collect();
    mirrored_area(values(&series.rx), values(&series.tx), peak as f32, grid, RX, TX)
}

impl Panel {
    fn new(backend: Entity<Backend>, kind: Kind, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx).placeholder("Search").icon("search").clearable(true));
        let app_search = cx.new(|cx| TextInput::new(cx).placeholder("Search apps").icon("search").clearable(true));
        let mut subscriptions = vec![
            cx.observe(&backend, |_, _, cx| cx.notify()),
            cx.subscribe(&app_search, |this, _, _: &Changed, cx| {
                this.app_menu_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify()
            }),
            // Escape in the empty field closes the menu.
            cx.subscribe(&app_search, |this, _, _: &Dismissed, cx| {
                this.app_menu = false;
                cx.notify();
            }),
            cx.subscribe(&search, |this, _, _: &Changed, cx| {
                // A new query starts at the top.
                this.apps_scroll.set_offset(point(px(0.), px(0.)));
                this.requests_scroll.0.borrow().base_handle.set_offset(point(px(0.), px(0.)));
                this.top_scroll.0.borrow().base_handle.set_offset(point(px(0.), px(0.)));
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
        let (apps_scroll, app_menu_scroll) = (ScrollHandle::new(), ScrollHandle::new());
        let (requests_scroll, top_scroll) = (UniformListScrollHandle::new(), UniformListScrollHandle::new());
        let requests_bar = Scrollbar::for_handle(requests_scroll.0.borrow().base_handle.clone());
        let top_bar = Scrollbar::for_handle(top_scroll.0.borrow().base_handle.clone());
        Self {
            backend,
            kind,
            view: View::Apps,
            search,
            app_search,
            app_sort: (AppSort::Recent, true),
            app_filter: AppFilter::All,
            request_sort: (RequestSort::Time, true),
            request_filter: RequestFilter::All,
            request_app: None,
            apps_bar: Scrollbar::for_handle(apps_scroll.clone()),
            apps_scroll,
            app_menu_bar: Scrollbar::for_handle(app_menu_scroll.clone()),
            app_menu_scroll,
            requests_scroll,
            requests_bar,
            top_sort: (TopSort::Hits, true),
            top_filter: TopFilter::All,
            dest_all: HashSet::new(),
            dest_custom: HashSet::new(),
            excluded_apps: HashSet::new(),
            show_hidden: true,
            app_menu: false,
            app_menu_closed: None,
            request_zones_off: HashSet::new(),
            top_zones_off: HashSet::new(),
            top_scroll,
            top_bar,
            _subscriptions: subscriptions,
        }
    }

    fn query(&self, cx: &App) -> String {
        lower(self.search.read(cx).value().trim())
    }

    /// Per zone: block / ask / allow for apps without a rule there.
    fn mode_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let modes = backend.modes();
        let zones = backend.zones();
        let can_block = backend.status.as_ref().is_some_and(|s| s.capabilities.can_block);
        let connected = backend.connection == Connection::Connected;
        let mut row = div().flex().items_center().gap(px(6.)).when(!connected, |d| d.opacity(0.5));
        for (z, zone) in zones.into_iter().enumerate() {
            let current = modes.get(zone);
            let mut toggles = segmented()
                .items_center()
                .child(div().flex_none().px(px(3.)).child(icon(zone_icon(zone), 14., theme().muted)));
            for (k, (icon_name, value, tip)) in [
                ("block", ZoneMode::Block, "block apps without a rule there"),
                ("ask", ZoneMode::Ask, "block apps without a rule there, and ask about them"),
                ("check", ZoneMode::Allow, "allow apps without a rule there"),
            ]
            .into_iter()
            .enumerate()
            {
                let usable = connected && (value == ZoneMode::Allow || can_block);
                let tip = format!("{}: {tip}", zone.label());
                toggles = toggles.child(
                    segment(("zone-mode", z * 3 + k), icon_name, mode_color(value), current == value, tip)
                        .when(!usable, |d| d.opacity(0.4).cursor_default())
                        .when(usable, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.backend.update(cx, |b, cx| b.set_zone_mode(zone, value, cx))
                            }))
                        }),
                );
            }
            row = row.child(toggles);
        }
        row
    }

    fn header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let title = titlebar::app_title("wall", "faiawooru", None);
        match self.kind {
            Kind::Window => {
                titlebar::window_bar(window, title, self.mode_switch(cx)).into_any_element()
            }
            Kind::Popup => div()
                .flex_none()
                .h(px(metrics::TITLEBAR))
                .px(px(metrics::PAD))
                .flex()
                .items_center()
                .gap_2()
                .border_b_1()
                .border_color(rgb(theme().border))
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
                        .hover(|s| s.bg(rgb(theme().hover)))
                        .tooltip(tooltip("Open in a window"))
                        .child(icon("expand", 15., theme().muted))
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
        let t = theme();
        let backend = self.backend.read(cx);
        // The button: None, Some(false) "Retry", Some(true) "Restart backend".
        let mut filter_settings = false;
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
                        theme().accent,
                        Some(true),
                    )
                } else if let Some(error) = &status.error {
                    (format!("Firewall error: {error}"), theme().danger, None)
                } else if let Some(note) = status.capabilities.note.clone().filter(|_| !status.capabilities.can_block) {
                    // On macOS blocking waits for the user to turn the filter on in System Settings.
                    filter_settings = cfg!(target_os = "macos") && status.capabilities.platform == "macos";
                    (note, TX, None)
                } else {
                    return None;
                }
            }
            Connection::Connecting => ("Connecting to the backend…".into(), theme().muted, None),
            Connection::Starting(_) => (
                "Starting the backend; approve the administrator prompt to let it manage the firewall.".into(),
                TX,
                None,
            ),
            Connection::Failed(e) => (e.clone(), theme().danger, Some(false)),
        };
        Some(
            div()
                .flex_none()
                .mx(px(12.))
                .mt(px(10.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(7.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(color))
                .text_size(px(12.))
                .text_color(rgb(color))
                .flex()
                .items_center()
                .gap_2()
                .child(icon(
                    match color {
                        c if c == t.danger => "error",
                        c if c == t.accent => "warning",
                        c if c == t.muted => "schedule",
                        _ => "info",
                    },
                    16.,
                    color,
                ))
                .child(div().flex_1().min_w_0().child(text))
                .when(action == Some(false), |d| {
                    d.child(
                        icon_button("retry", "refresh", "Retry", Variant::Outline(color))
                            .on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.retry(cx)))),
                    )
                })
                .when(filter_settings, |d| {
                    d.child(
                        icon_button("filter-settings", "settings", "Open System Settings", Variant::Outline(color))
                            .tooltip(tooltip("Login Items & Extensions → Network Extensions: turn on faiawooru filter"))
                            .on_click(|_, _, _| {
                                #[cfg(target_os = "macos")]
                                crate::platform::open_filter_settings();
                            }),
                    )
                })
                .when(action == Some(true), |d| {
                    d.child(
                        icon_button("restart", "restart", "Restart backend", Variant::Outline(color))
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
        let mut group = tab_group().child(tab("iface-all", Some("globe"), "All", selected.is_none()).on_click(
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
            group = group.child(
                tab(SharedString::from(format!("iface-{id}")), Some(kind_icon), interface.name.clone(), is_selected)
                    .tooltip(tooltip(interface.addresses.join("\n")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = id.clone();
                        this.backend.update(cx, |b, cx| b.select_interface(Some(id), cx))
                    })),
            );
        }
        div()
            .id("interfaces")
            .flex_none()
            .flex()
            .px(px(metrics::PAD))
            .pt(px(metrics::GAP_SECTION))
            .overflow_x_scroll()
            .child(group)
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
                .child(div().text_size(px(11.)).text_color(rgb(theme().faint)).child(total_text))
        };
        let graph_height = if self.kind == Kind::Window { 110. } else { 80. };
        div()
            .flex_none()
            .mx(px(12.))
            .mt(px(10.))
            .p(px(10.))
            .rounded(px(8.))
            .bg(rgb(theme().panel))
            .border_1()
            .border_color(rgb(theme().border))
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
                            .text_color(rgb(theme().faint))
                            .child(icon("history", 13., theme().faint))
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
                            .child(svg().path("icons/block.svg").size(px(11.)).text_color(rgb(theme().danger)))
                            .child(div().text_size(px(11.)).text_color(rgb(if blocked_total > 0 { theme().danger } else { theme().faint })).child(
                                format!("{blocked_total} blocked"),
                            )),
                    )
                    .child(div().flex_1().h(px(22.)).child(bars(blocked.iter().map(|&v| v as f32).collect(), theme().danger))),
            )
    }

    fn view_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let backend = self.backend.read(cx);
        let apps = backend.traffic.apps.len();
        let requests = backend.requests.len();
        let destinations = match &backend.top {
            Some(top) => format!("Destinations  {}", top.len()),
            None => "Destinations".to_string(),
        };
        let select = |view: View| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                this.view = view;
                if view == View::Destinations {
                    // Polled from now on (a second at most); not worth stopping when the tab is left.
                    this.backend.update(cx, |b, _| b.watch_top = true);
                }
                cx.notify();
            })
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(metrics::GAP))
            .px(px(metrics::PAD))
            .pt(px(metrics::GAP_SECTION))
            .pb(px(metrics::GAP))
            .child(
                tab_group()
                    .child(tab("view-apps", Some("apps"), format!("Apps  {apps}"), self.view == View::Apps).on_click(select(View::Apps)))
                    .child(
                        tab("view-requests", Some("requests"), format!("Requests  {requests}"), self.view == View::Requests)
                            .on_click(select(View::Requests)),
                    )
                    .child(
                        tab("view-destinations", Some("dns"), destinations, self.view == View::Destinations)
                            .on_click(select(View::Destinations)),
                    )
                    .child(
                        tab("view-settings", Some("settings"), "Settings", self.view == View::Settings)
                            .on_click(select(View::Settings)),
                    ),
            )
            .child(div().flex_1())
            .when(self.view != View::Settings, |d| d.child(div().w(px(190.)).min_w(px(96.)).text_size(px(12.)).child(self.search.clone())))
    }

    // ---- apps ---------------------------------------------------------------------------------------------------

    fn sort_apps(&mut self, key: AppSort, cx: &mut Context<Self>) {
        self.app_sort = if self.app_sort.0 == key {
            (key, !self.app_sort.1)
        } else {
            // Names A→Z and blocked apps first; numbers biggest first.
            (key, matches!(key, AppSort::Recent | AppSort::Total | AppSort::Rules))
        };
        cx.notify();
    }

    fn visible_apps(&self, cx: &App) -> Vec<AppTraffic> {
        let backend = self.backend.read(cx);
        let modes = backend.modes();
        let zones = backend.zones();
        let query = self.query(cx);
        let mut apps: Vec<AppTraffic> = backend
            .traffic
            .apps
            .iter()
            .filter(|a| match self.app_filter {
                AppFilter::All => true,
                AppFilter::Active => a.rx_total + a.tx_total > 0 || a.connections > 0,
                AppFilter::Allowed => allowed_zones(a, modes, &zones) > 0,
                AppFilter::Blocked => allowed_zones(a, modes, &zones) == 0,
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
                // By how many zones it gets through in; then explicit rules last.
                AppSort::Access => allowed_zones(a, modes, &zones)
                    .cmp(&allowed_zones(b, modes, &zones))
                    .then(a.rules.is_empty().cmp(&b.rules.is_empty()).reverse()),
                AppSort::Recent => (a.rx_total + a.tx_total)
                    .cmp(&(b.rx_total + b.tx_total))
                    .then((a.rx_rate + a.tx_rate).cmp(&(b.rx_rate + b.tx_rate))),
                AppSort::Total => (a.lifetime_rx + a.lifetime_tx).cmp(&(b.lifetime_rx + b.lifetime_tx)),
                AppSort::Rules => a.host_rules.cmp(&b.host_rules),
            };
            let by_name = lower(&a.name).cmp(&lower(&b.name));
            let order = if key == AppSort::Name { by_name } else { order };
            if descending { order.reverse() } else { order }.then(by_name)
        });
        // Hidden apps last, whatever the sort; the sort still holds among them (a stable sort keeps it).
        apps.sort_by_key(|a| backend.hidden.contains(&a.app));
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
            .child(filter("apps-allowed", Some(("allowed", theme().success)), "Allowed", AppFilter::Allowed))
            .child(filter("apps-blocked", Some(("block", theme().danger)), "Blocked", AppFilter::Blocked))
    }

    fn apps_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (key, descending) = self.app_sort;
        let sorted = |k: AppSort| (key == k).then_some(descending);
        let sort = |k: AppSort| cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.sort_apps(k, cx));
        header_row().mx(px(6.))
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
                column("sort-rules", "Rules", sorted(AppSort::Rules), true)
                    .flex_none()
                    .w(px(COL_RULES))
                    .tooltip(tooltip("Destination rules: hosts the app has its own block or allow for"))
                    .on_click(sort(AppSort::Rules)),
            )
            .child(div().flex_none().w(px(22.)))
            .child(
                column("sort-access", "Access", sorted(AppSort::Access), true)
                    .flex_none()
                    .w(px(COL_ACCESS))
                    .on_click(sort(AppSort::Access)),
            )
    }

    fn apps(&self, cx: &mut Context<Self>) -> AnyElement {
        let backend = self.backend.read(cx);
        let (modes, zones) = (backend.modes(), backend.zones());
        let empty_list = backend.traffic.apps.is_empty();
        let icons = backend.icons.clone();
        let apps = self.visible_apps(cx);
        // Rows share the busiest app's scale, so their graphs compare.
        let peak = apps.iter().map(|a| a.history.peak()).max().unwrap_or(0);
        let body = if apps.is_empty() {
            empty_state(if empty_list { "No network activity yet." } else { "Nothing matches." }).into_any_element()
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
                let destinations = open.then(|| self.destination_list(index, &app, modes, &zones, cx));
                list = list.child(self.app_row(index, app, icon, modes, &zones, peak, open, cx)).children(destinations);
            }
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(list)
                .child(scrollbar(&self.apps_bar))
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
        modes: ZoneModes,
        zones: &[Zone],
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
        // One chip per zone: what happens there, filled when it's the app's own rule. A click cycles
        // follow the mode → allow → block.
        let access = {
            let mut chips = segmented();
            for (z, &zone) in zones.iter().enumerate() {
                let rule = app.rules.get(zone);
                let mode = modes.get(zone);
                let (color, state) = match rule {
                    Some(Decision::Allow) => (theme().success, "allowed (its rule)".to_string()),
                    Some(Decision::Deny) => (theme().danger, "blocked (its rule)".to_string()),
                    None => (mode_color(mode), format!("follows the zone: {}", mode_text(mode))),
                };
                let next = match rule {
                    None => Some(Decision::Allow),
                    Some(Decision::Allow) => Some(Decision::Deny),
                    Some(Decision::Deny) => None,
                };
                let next_text = match next {
                    Some(Decision::Allow) => "allow",
                    Some(Decision::Deny) => "block",
                    None => "follow the zone",
                };
                let app_id = app.app.clone();
                chips = chips.child(
                    zone_chip(("access", index * 3 + z), zone, color, rule.is_some())
                        .tooltip(tooltip(format!("{}: {state}\nClick to {next_text}", zone.label())))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let app = app_id.clone();
                            this.backend.update(cx, |b, cx| b.set_rule(app, Some(zone), next, cx));
                        })),
                );
            }
            chips
        };
        let hidden = self.backend.read(cx).hidden.contains(&app.app);
        let eye = {
            let app_id = app.app.clone();
            let group = SharedString::from(format!("app-row-{index}"));
            div()
                .id(("app-eye", index))
                .flex_none()
                .p(px(4.))
                .rounded(px(5.))
                .cursor_pointer()
                .when(!hidden, |d| d.opacity(0.).group_hover(group, |s| s.opacity(1.)))
                .hover(|s| s.bg(rgb(theme().raised)))
                .tooltip(tooltip(if hidden {
                    "Hidden: dimmed and listed last. Click to show it normally."
                } else {
                    "Hide: dim it and list it last, whatever the sort"
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    let app = app_id.clone();
                    this.backend.update(cx, |b, cx| b.toggle_hidden(app, cx));
                }))
                .child(buhin::widgets::icon(if hidden { "visibility-off" } else { "visibility" }, 14., if hidden { theme().muted } else { theme().faint }))
        };
        let effective = match allowed_zones(&app, modes, zones) {
            0 => theme().danger,
            n if n == zones.len() => theme().success,
            _ => LOCAL,
        };
        div()
            .id(("app", index))
            .group(SharedString::from(format!("app-row-{index}")))
            .when(hidden, |d| d.opacity(HIDDEN_OPACITY))
            .flex_none()
            .h(px(APP_ROW))
            .flex()
            .items_center()
            .gap_3()
            .px(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(open, |d| d.bg(rgb(theme().panel)))
            .hover(|s| s.bg(rgb(theme().panel)))
            .on_click(cx.listener(move |this, _, _, cx| {
                let app = toggle_id.clone();
                this.backend.update(cx, |b, cx| b.toggle_expanded(app, cx));
            }))
            .child(
                svg()
                    .flex_none()
                    .path(if open { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" })
                    .size(px(10.))
                    .text_color(rgb(theme().faint)),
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
                            .border_color(rgb(theme().bg))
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
                            .text_color(rgb(if app.blocked_attempts > 0 { theme().danger } else { theme().faint }))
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
                    .text_color(rgb(theme().muted))
                    .tooltip(tooltip(format!("↓ {}   ↑ {}", bytes(app.lifetime_rx), bytes(app.lifetime_tx))))
                    .child(if lifetime > 0 { bytes(lifetime) } else { "–".into() }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(COL_RULES))
                    .flex()
                    .justify_end()
                    .text_size(px(11.))
                    .text_color(rgb(if app.host_rules > 0 { theme().muted } else { theme().faint }))
                    .child(if app.host_rules > 0 { app.host_rules.to_string() } else { "–".into() }),
            )
            .child(eye)
            .child(div().flex_none().w(px(COL_ACCESS)).flex().justify_end().child(access))
    }

    /// The app's rule per zone, then the places it connected or tried to, each with block / follow the app / allow.
    fn destination_list(
        &self,
        index: usize,
        app: &AppTraffic,
        modes: ZoneModes,
        zones: &[Zone],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list = self.backend.read(cx).destinations.get(&app.app).cloned();
        let failed = self.backend.read(cx).destination_errors.get(&app.app).cloned();
        let frame = div()
            .flex_none()
            .ml(px(36.))
            .mr(px(4.))
            .mb(px(6.))
            .pl(px(10.))
            .border_l_1()
            .border_color(rgb(theme().border))
            .flex()
            .flex_col();
        let Some(list) = list else {
            let (text, color) = match failed {
                Some(e) => (format!("Couldn't load the destinations: {e}"), theme().danger),
                None => ("Loading…".to_string(), theme().faint),
            };
            return frame.child(div().py(px(6.)).text_size(px(11.)).text_color(rgb(color)).child(text)).into_any_element();
        };
        let (app_id, app_name) = (app.app.clone(), app.name.clone());
        let custom_only = self.dest_custom.contains(&app.app);
        let show_all = self.dest_all.contains(&app.app);
        let is_custom = |d: &faiawooru_api::Destination| d.rule.is_some() || minutes_left(d.allowed_until_ms).is_some();
        let custom = list.iter().filter(|d| is_custom(d)).count();
        let total = list.len();
        let list: Vec<_> = list.into_iter().filter(|d| !custom_only || is_custom(d)).collect();
        let more = if show_all { 0 } else { list.len().saturating_sub(DESTINATIONS_SHOWN) };
        let mut frame = frame.child(self.zone_rules(index, app, modes, zones, cx));
        frame = frame.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .py(px(4.))
                .text_size(px(10.5))
                .text_color(rgb(theme().faint))
                .child(if total == 0 {
                    "No destinations seen yet.".to_string()
                } else {
                    format!("{total} destination{} seen", if total == 1 { "" } else { "s" })
                })
                .when(total > 0, |row| {
                    let key = app.app.clone();
                    row.child(
                        chip(("dest-custom", index), Some(("settings", theme().accent)), format!("With rules {custom}"), custom_only)
                            .tooltip(tooltip(if custom_only {
                                "Click to show every destination"
                            } else {
                                "Only the destinations with a rule or a temporary allow"
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.dest_custom.remove(&key) {
                                    this.dest_custom.insert(key.clone());
                                }
                                cx.notify();
                            })),
                    )
                })
                .child(div().flex_1())
                .child(
                    div()
                        .id(("show-requests", index))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .cursor_pointer()
                        .text_color(rgb(theme().muted))
                        .hover(|s| s.text_color(rgb(theme().accent)))
                        .child(icon("requests", 12., theme().muted))
                        .child("Show requests")
                        .child(icon("forward", 12., theme().muted))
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
            Some(Decision::Allow) => 2,
        });
        let shown = if show_all { usize::MAX } else { DESTINATIONS_SHOWN };
        let listed = list.len();
        for (n, destination) in list.into_iter().take(shown).enumerate() {
            let temporary = minutes_left(destination.allowed_until_ms);
            let through = match destination.rule {
                _ if temporary.is_some() => true,
                Some(decision) => decision == Decision::Allow,
                None => zone_allowed(&app.rules, modes, destination.zone),
            };
            let inherit_tip = format!(
                "Follow the app in its zone ({}): {}",
                destination.zone.label(),
                if through { "allowed" } else { "blocked" }
            );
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
                stats.push_str(&format!(" · {}", ago_ms(destination.last_ms)));
            }
            let mut toggles = segmented();
            for (k, (icon, color, value, tip)) in [
                ("block", theme().danger, Some(Decision::Deny), SharedString::from("Block this destination (and its subdomains)")),
                ("inherit", theme().muted, None, SharedString::from(inherit_tip)),
                ("check", theme().success, Some(Decision::Allow), SharedString::from("Allow this destination (and its subdomains)")),
            ]
            .into_iter()
            .enumerate()
            {
                let (app, host) = (app.app.clone(), destination.host.clone());
                toggles = toggles.child(
                    segment(("dest", (index << 16) | (n << 2) | k), icon, color, destination.rule == value, tip)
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
                    .group(COPY_ROW)
                    .hover(|s| s.bg(rgb(theme().panel)))
                    .child(div().flex_none().size(px(6.)).rounded_full().bg(rgb(if through { theme().success } else { theme().danger })))
                    .child(
                        div()
                            .id(("dest-zone", (index << 16) | n))
                            .flex_none()
                            .tooltip(tooltip(destination.zone.label()))
                            .child(icon(zone_icon(destination.zone), 13., theme().faint)),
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
                                    .items_center()
                                    .gap(px(2.))
                                    .min_w_0()
                                    .child(div().min_w_0().text_size(px(12.)).truncate().child(destination.host.clone()))
                                    .child(copy_button(("dest-copy", (index << 16) | n), destination.host.clone()))
                                    .when_some(temporary, |row, left| {
                                        let (app, host, panel) = (app.app.clone(), destination.host.clone(), cx.entity().downgrade());
                                        row.child(temporary_pill(("dest-temp", (index << 16) | n), left, move |cx| {
                                            let (app, host) = (app.clone(), host.clone());
                                            let _ = panel.update(cx, |this, cx| {
                                                this.backend.update(cx, |b, cx| b.allow_host_for(app, host, 0, cx))
                                            });
                                        }))
                                    }),
                            )
                            .when(!addresses.is_empty(), |d| {
                                d.child(div().text_size(px(10.)).text_color(rgb(theme().faint)).truncate().child(addresses))
                            }),
                    )
                    .child(div().flex_none().text_size(px(10.5)).text_color(rgb(theme().faint)).child(stats))
                    .child(toggles),
            );
        }
        if more > 0 || (show_all && listed > DESTINATIONS_SHOWN) {
            let key = app.app.clone();
            let label = if show_all { "Show fewer".to_string() } else { format!("View all {listed}") };
            frame = frame.child(
                div().py(px(4.)).flex().child(
                    div()
                        .id(("dest-all", index))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(11.))
                        .text_color(rgb(theme().muted))
                        .hover(|s| s.bg(rgb(theme().raised)).text_color(rgb(theme().text)))
                        .child(icon(if show_all { "chevron-up" } else { "chevron-down" }, 12., theme().muted))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.dest_all.remove(&key) {
                                this.dest_all.insert(key.clone());
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        frame.into_any_element()
    }

    /// An expanded app's rule per zone: block / follow the zone / allow, with what following means now.
    fn zone_rules(&self, index: usize, app: &AppTraffic, modes: ZoneModes, zones: &[Zone], cx: &mut Context<Self>) -> impl IntoElement {
        let mut section = div().flex_none().flex().flex_col().pt(px(4.)).pb(px(6.)).border_b_1().border_color(rgb(theme().border));
        for (z, &zone) in zones.iter().enumerate() {
            let rule = app.rules.get(zone);
            let mode = modes.get(zone);
            let (status, color) = match rule {
                Some(Decision::Allow) => ("allowed".to_string(), theme().success),
                Some(Decision::Deny) => ("blocked".to_string(), theme().danger),
                None => (format!("follows the zone: {}", mode_text(mode)), mode_color(mode)),
            };
            let mut toggles = segmented();
            for (k, (icon_name, toggle_color, value, tip)) in [
                ("block", theme().danger, Some(Decision::Deny), format!("Block {} for this app", zone.label())),
                ("inherit", theme().muted, None, format!("Follow the zone ({})", mode_text(mode))),
                ("check", theme().success, Some(Decision::Allow), format!("Allow {} for this app", zone.label())),
            ]
            .into_iter()
            .enumerate()
            {
                let app_id = app.app.clone();
                toggles = toggles.child(
                    segment(("zone-rule", (index << 8) | (z << 2) | k), icon_name, toggle_color, rule == value, tip).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let app = app_id.clone();
                            this.backend.update(cx, |b, cx| b.set_rule(app, Some(zone), value, cx));
                        }),
                    ),
                );
            }
            section = section.child(
                div()
                    .flex_none()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px(px(6.))
                    .child(icon(zone_icon(zone), 15., color))
                    .child(div().flex_none().w(px(96.)).text_size(px(12.)).child(zone.label()))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(10.5)).text_color(rgb(theme().faint)).child(status))
                    .child(toggles),
            );
        }
        section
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
            .filter(|r| self.app_shown(&r.app, &backend.hidden))
            .filter(|r| !self.request_zones_off.contains(&r.zone))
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
            .items_center()
            .gap_1()
            .px(px(12.))
            .pb(px(6.))
            .child(filter("requests-all", None, "All", RequestFilter::All))
            .child(filter("requests-allowed", Some(("allowed", theme().success)), "Allowed", RequestFilter::Allowed))
            .child(filter("requests-blocked", Some(("block", theme().danger)), "Blocked", RequestFilter::Blocked))
            .child(self.apps_menu(View::Requests, cx))
            .child(div().flex_none().w(px(1.)).h(px(14.)).mx(px(4.)).bg(rgb(theme().border)))
            .children(self.backend.read(cx).zones().into_iter().enumerate().map(|(z, zone)| {
                let on = !self.request_zones_off.contains(&zone);
                zone_toggle(("requests-zone", z), zone, on).on_click(cx.listener(move |this, _, _, cx| {
                    if !this.request_zones_off.remove(&zone) {
                        this.request_zones_off.insert(zone);
                    }
                    cx.notify();
                }))
            }))
            .when_some(self.request_app.clone(), |d, (_, name)| {
                d.child(
                    chip("requests-app", Some(("apps", theme().accent)), format!("Process: {name}"), true)
                        .tooltip(tooltip("Click to show every process"))
                        .child(icon("close", 11., theme().muted))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_app = None;
                            cx.notify();
                        })),
                )
            })
            .when(self.request_app.is_none(), |d| {
                d.child(div().text_size(px(10.5)).text_color(rgb(theme().faint)).pl(px(4.)).child("click a process to filter by it"))
            })
    }

    /// Whether the Apps menu lets `app` into the Requests / Destinations lists.
    fn app_shown(&self, app: &AppId, hidden: &HashSet<AppId>) -> bool {
        (self.show_hidden || !hidden.contains(app)) && !self.excluded_apps.contains(app)
    }

    /// "Apps ▾": All apps, Show hidden, then a tick per app seen in `view`'s list.
    fn apps_menu(&self, view: View, cx: &mut Context<Self>) -> AnyElement {
        let backend = self.backend.read(cx);
        let hidden = backend.hidden.clone();
        let mut apps: Vec<(AppId, String)> = match view {
            View::Requests => backend.requests.iter().map(|r| (r.app.clone(), r.name.clone())).collect(),
            _ => backend.top.iter().flatten().map(|d| (d.app.clone(), d.name.clone())).collect(),
        };
        apps.sort_by(|a, b| lower(&a.1).cmp(&lower(&b.1)).then(a.0.cmp(&b.0)));
        apps.dedup_by(|a, b| a.0 == b.0);
        let icons = backend.icons.clone();
        let shown = apps.iter().filter(|(a, _)| self.app_shown(a, &hidden)).count();
        let filtered = shown < apps.len();
        let label = if filtered { format!("Apps {shown}/{}", apps.len()) } else { "Apps".to_string() };
        let button = chip(if view == View::Requests { "apps-menu-requests" } else { "apps-menu-top" }, Some(("apps", theme().accent)), label, filtered || self.app_menu)
            .child(icon(if self.app_menu { "chevron-up" } else { "chevron-down" }, 11., theme().muted))
            .on_click(cx.listener(|this, _, window, cx| {
                // The mouse down outside the menu just closed it: this click is that same one.
                if this.app_menu_closed.is_some_and(|at| at.elapsed() < Duration::from_millis(300)) {
                    this.app_menu_closed = None;
                    return;
                }
                this.app_menu = !this.app_menu;
                if this.app_menu {
                    this.app_search.update(cx, |s, cx| s.clear(cx));
                    let focus = this.app_search.read(cx).focus.clone();
                    window.focus(&focus);
                }
                cx.notify();
            }));
        if !self.app_menu {
            return button.into_any_element();
        }
        let query = lower(self.app_search.read(cx).value().trim());
        let apps: Vec<(AppId, String)> = apps
            .into_iter()
            .filter(|(a, name)| {
                query.is_empty()
                    || lower(name).contains(&query)
                    || lower(&a.path).contains(&query)
                    || a.service.as_deref().is_some_and(|s| lower(s).contains(&query))
            })
            .collect();
        // With a search, "All apps" ticks / unticks the matching ones.
        let all = apps.iter().all(|(a, _)| !self.excluded_apps.contains(a));
        let all_ids: Vec<AppId> = apps.iter().map(|(a, _)| a.clone()).collect();
        let all_label = if query.is_empty() { "All apps".to_string() } else { format!("All matching ({})", apps.len()) };
        let frame = div()
            .id("apps-menu")
            .occlude()
            .mt(px(4.))
            .w(px(260.))
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(rgb(theme().border))
            .bg(rgb(theme().panel))
            .shadow_lg()
            .text_size(px(12.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.app_menu = false;
                this.app_menu_closed = Some(Instant::now());
                cx.notify();
            }))
            // Pinned: outside the scrolling part.
            .child(
                div()
                    .flex_none()
                    .p(px(6.))
                    .border_b_1()
                    .border_color(rgb(theme().border))
                    .child(self.app_search.clone()),
            );
        let mut menu = div()
            .id("apps-menu-list")
            .max_h(px(340.))
            .overflow_y_scroll()
            .track_scroll(&self.app_menu_scroll)
            .flex()
            .flex_col()
            .p(px(4.))
            .pr(px(12.))
            .child(menu_check("apps-menu-all", all, Some(icon("apps", 14., theme().accent).into_any_element()), all_label, false).on_click(cx.listener(
                move |this, _, _, cx| {
                    if all {
                        this.excluded_apps.extend(all_ids.iter().cloned());
                    } else {
                        for app in &all_ids {
                            this.excluded_apps.remove(app);
                        }
                    }
                    cx.notify();
                },
            )))
            .child(
                menu_check(
                    "apps-menu-hidden",
                    self.show_hidden,
                    Some(icon(if self.show_hidden { "visibility" } else { "visibility-off" }, 14., theme().muted).into_any_element()), format!("Show hidden ({})", hidden.len()), false)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_hidden = !this.show_hidden;
                        cx.notify();
                    })),
            )
            .child(div().flex_none().h(px(1.)).my(px(4.)).bg(rgb(theme().border)));
        for (n, (app, name)) in apps.into_iter().enumerate() {
            let is_hidden = hidden.contains(&app);
            let image = icons.get(&app.path).cloned().flatten();
            let ticked = !self.excluded_apps.contains(&app);
            let label = match &app.service {
                Some(service) => format!("{name} · {service}"),
                None => name.clone(),
            };
            menu = menu.child(
                menu_check(("apps-menu-app", n), ticked, Some(app_icon(image, &name, 14.).into_any_element()), label, is_hidden)
                    .tooltip(tooltip(app.path.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.excluded_apps.remove(&app) {
                            this.excluded_apps.insert(app.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .flex_none()
            .flex()
            .flex_col()
            .child(button)
            .child(deferred(anchored().snap_to_window_with_margin(px(8.)).child(frame.child(
                div()
                    .relative()
                    .child(menu)
                    .child(scrollbar(&self.app_menu_bar)),
            ))).with_priority(1))
            .into_any_element()
    }

    fn requests_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (key, descending) = self.request_sort;
        let sorted = |k: RequestSort| (key == k).then_some(descending);
        let sort = |k: RequestSort| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.sort_requests(k, cx))
        };
        header_row().mx(px(6.))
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
            .child(div().flex_none().w(px(15.)))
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
        let hidden = Rc::new(self.backend.read(cx).hidden.clone());
        let requests = Rc::new(self.visible_requests(cx));
        let body = if requests.is_empty() {
            empty_state(if any { "Nothing matches." } else { "No requests seen yet." }).into_any_element()
        } else {
            let this = cx.entity().downgrade();
            let count = requests.len();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list("requests", count, move |range, _, _| {
                        range
                            .map(|i| request_row(i, &requests[i], &icons, &decisions, hidden.contains(&requests[i].app), this.clone()))
                            .collect::<Vec<_>>()
                    })
                    .track_scroll(self.requests_scroll.clone())
                    .size_full()
                    .pl(px(6.))
                    .pr(px(12.)),
                )
                .child(scrollbar(&self.requests_bar))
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

    // ---- destinations -------------------------------------------------------------------------------------------

    fn sort_top(&mut self, key: TopSort, cx: &mut Context<Self>) {
        self.top_sort = if self.top_sort.0 == key {
            (key, !self.top_sort.1)
        } else {
            // Most first; names A→Z; newest first.
            (key, !matches!(key, TopSort::Host | TopSort::App))
        };
        cx.notify();
    }

    fn visible_top(&self, cx: &App) -> Vec<TopDestination> {
        let backend = self.backend.read(cx);
        let query = self.query(cx);
        let mut list: Vec<TopDestination> = backend
            .top
            .iter()
            .flatten()
            .filter(|d| match self.top_filter {
                TopFilter::All => true,
                TopFilter::Passed => d.blocked == 0,
                TopFilter::Blocked => d.blocked > 0,
                TopFilter::Temporary => minutes_left(d.allowed_until_ms).is_some(),
            })
            .filter(|d| !self.top_zones_off.contains(&d.zone))
            .filter(|d| self.app_shown(&d.app, &backend.hidden))
            .filter(|d| {
                query.is_empty()
                    || lower(&d.host).contains(&query)
                    || d.addresses.iter().any(|a| a.contains(&query))
                    || lower(&d.name).contains(&query)
                    || lower(&d.app.path).contains(&query)
            })
            .cloned()
            .collect();
        let (key, descending) = self.top_sort;
        list.sort_by(|a, b| {
            let order = match key {
                TopSort::Hits => a.attempts.cmp(&b.attempts),
                TopSort::Blocked => a.blocked.cmp(&b.blocked).then(a.attempts.cmp(&b.attempts)),
                TopSort::Host => lower(&a.host).cmp(&lower(&b.host)).then(lower(&a.name).cmp(&lower(&b.name))),
                TopSort::App => lower(&a.name).cmp(&lower(&b.name)).then(b.attempts.cmp(&a.attempts)),
                TopSort::Last => a.last_ms.cmp(&b.last_ms),
            };
            if descending { order.reverse() } else { order }.then(a.host.cmp(&b.host)).then(a.name.cmp(&b.name))
        });
        list
    }

    fn top_filters(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let filter = |id: &'static str, icon_name: Option<(&'static str, u32)>, label: &'static str, value: TopFilter| {
            chip(id, icon_name, label, self.top_filter == value).on_click(cx.listener(move |this, _, _, cx| {
                this.top_filter = value;
                cx.notify();
            }))
        };
        let mut row = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_1()
            .px(px(12.))
            .pb(px(6.))
            .child(filter("top-all", None, "All", TopFilter::All))
            .child(
                filter("top-passed", Some(("allowed", theme().success)), "Passed", TopFilter::Passed)
                    .tooltip(tooltip("Never blocked")),
            )
            .child(
                filter("top-blocked", Some(("block", theme().danger)), "Blocked", TopFilter::Blocked)
                    .tooltip(tooltip("Blocked at least once")),
            )
            .child({
                let count = self
                    .backend
                    .read(cx)
                    .top
                    .iter()
                    .flatten()
                    .filter(|d| minutes_left(d.allowed_until_ms).is_some())
                    .count();
                chip("top-temporary", Some(("timer", LOCAL)), format!("Temporary {count}"), self.top_filter == TopFilter::Temporary)
                    .tooltip(tooltip("Allowed for a while from a prompt, without a rule"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.top_filter = TopFilter::Temporary;
                        cx.notify();
                    }))
            })
            .child(self.apps_menu(View::Destinations, cx))
            .child(div().flex_none().w(px(1.)).h(px(14.)).mx(px(4.)).bg(rgb(theme().border)));
        for (z, zone) in self.backend.read(cx).zones().into_iter().enumerate() {
            let on = !self.top_zones_off.contains(&zone);
            row = row.child(zone_toggle(("top-zone", z), zone, on).on_click(cx.listener(move |this, _, _, cx| {
                if !this.top_zones_off.remove(&zone) {
                    this.top_zones_off.insert(zone);
                }
                cx.notify();
            })));
        }
        row
    }

    fn top_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (key, descending) = self.top_sort;
        let sorted = |k: TopSort| (key == k).then_some(descending);
        let sort = |k: TopSort| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| this.sort_top(k, cx))
        };
        header_row().mx(px(6.))
            .child(column("top-sort-host", "Destination", sorted(TopSort::Host), false).flex_1().on_click(sort(TopSort::Host)))
            .child(
                column("top-sort-app", "App", sorted(TopSort::App), false)
                    .flex_none()
                    .w(px(COL_APP))
                    .on_click(sort(TopSort::App)),
            )
            .child(
                column("top-sort-hits", "Hits", sorted(TopSort::Hits), true)
                    .flex_none()
                    .w(px(COL_HITS))
                    .on_click(sort(TopSort::Hits)),
            )
            .child(
                column("top-sort-blocked", "Blocked", sorted(TopSort::Blocked), true)
                    .flex_none()
                    .w(px(COL_BLOCKED))
                    .on_click(sort(TopSort::Blocked)),
            )
            .child(
                column("top-sort-last", "Last", sorted(TopSort::Last), true)
                    .flex_none()
                    .w(px(COL_LAST))
                    .on_click(sort(TopSort::Last)),
            )
            .child(div().flex_none().w(px(COL_RULE)).flex().justify_center().text_color(rgb(theme().faint)).child("Rule"))
    }

    fn destinations_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let loaded = self.backend.read(cx).top.as_ref().map(|t| !t.is_empty());
        let icons = Rc::new(self.backend.read(cx).icons.clone());
        let hidden = Rc::new(self.backend.read(cx).hidden.clone());
        let list = self.visible_top(cx);
        // Bars against the busiest one in the whole list, so filtering doesn't rescale them.
        let peak = self.backend.read(cx).top.iter().flatten().map(|d| d.attempts).max().unwrap_or(1).max(1);
        let list = Rc::new(list);
        let this = cx.entity().downgrade();
        let body = if list.is_empty() {
            empty_state(match loaded {
                None => "Loading…",
                Some(false) => "No destinations seen yet.",
                Some(true) => "Nothing matches.",
            }).into_any_element()
        } else {
            let count = list.len();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    uniform_list("top-destinations", count, move |range, _, _| {
                        range.map(|i| top_row(i, &list[i], peak, &icons, hidden.contains(&list[i].app), this.clone())).collect::<Vec<_>>()
                    })
                    .track_scroll(self.top_scroll.clone())
                    .size_full()
                    .pl(px(6.))
                    .pr(px(12.)),
                )
                .child(scrollbar(&self.top_bar))
                .into_any_element()
        };
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.top_filters(cx))
            .child(self.top_header(cx))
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
        let (modes, zones) = (backend.modes(), backend.zones());
        let can_block = status.as_ref().is_some_and(|s| s.capabilities.can_block);
        let ui = backend.ui;

        let row = |icon_name: &'static str, title: &'static str, description: String, control: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap_4()
                .px(px(12.))
                .py(px(12.))
                .rounded(px(8.))
                .bg(rgb(theme().panel))
                .border_1()
                .border_color(rgb(theme().border))
                .child(
                    div()
                        .flex_none()
                        .size(px(32.))
                        .rounded(px(8.))
                        .bg(rgb(theme().raised))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(icon_name, 18., theme().muted)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_size(px(13.)).child(title))
                        .child(div().text_size(px(11.)).text_color(rgb(theme().muted)).child(description)),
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

        let mut list = div()
            .id("settings")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .px(px(12.))
            .pb(px(12.))
            .child(div().pt(px(2.)).text_size(px(11.)).text_color(rgb(theme().muted)).child("Apps without a rule for a zone"));
        for (z, zone) in zones.into_iter().enumerate() {
            let description = match zone {
                Zone::Lan => "Your local network: private and link-local addresses, multicast and broadcast.",
                Zone::Tailnet => "Your Tailscale network (100.64.0.0/10). Exit-node traffic to the internet counts as the internet.",
                Zone::Internet => "Everything else.",
            };
            let current = modes.get(zone);
            let mut segments = div().flex().gap(px(4.));
            for (k, (icon_name, label, value)) in
                [("block", "Block", ZoneMode::Block), ("ask", "Ask", ZoneMode::Ask), ("check", "Allow", ZoneMode::Allow)]
                    .into_iter()
                    .enumerate()
            {
                let usable = connected && (value == ZoneMode::Allow || can_block);
                segments = segments.child(
                    icon_button(("zone-setting", z * 3 + k), icon_name, label, {
                        let color = mode_color(value);
                        if current == value { Variant::Filled(color) } else { Variant::Outline(color) }
                    })
                        .when(!usable, |d| d.opacity(0.4).cursor_default())
                        .when(usable, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.backend.update(cx, |b, cx| b.set_zone_mode(zone, value, cx))
                            }))
                        }),
                );
            }
            list = list.child(row(zone_icon(zone), zone.label(), description.to_string(), segments.into_any_element()));
        }
        list.child(div().pt(px(6.)).text_size(px(11.)).text_color(rgb(theme().muted)).child("General"))
            .child(row(
                "login",
                "Start at login",
                autostart_text,
                switch("set-autostart", autostart).when(!connected && backend_autostart.is_some(), |d| d.opacity(0.45))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.backend.update(cx, |b, cx| b.set_autostart(!autostart, cx))
                    }))
                    .into_any_element(),
            ))
            .child(row(
                "timer",
                "Time out blocked connections",
                stall_text,
                switch("set-stall", stall).when(!can_stall, |d| d.opacity(0.45))
                    .when(can_stall, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| this.backend.update(cx, |b, cx| b.set_stall(!stall, cx))))
                    })
                    .when(!can_stall, |d| d.cursor_default())
                    .into_any_element(),
            ))
            .child(div().pt(px(6.)).text_size(px(11.)).text_color(rgb(theme().muted)).child("New connection popup"))
            .child(row(
                "list",
                "List the destinations",
                "Every place the app tried, each with its own switch. Off: one line sums them up, and you decide \
                 for the whole zone."
                    .to_string(),
                switch("set-prompt-destinations", ui.prompt_destinations)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = UiSettings { prompt_destinations: !ui.prompt_destinations, ..ui };
                        this.backend.update(cx, |b, cx| b.set_ui(ui, cx))
                    }))
                    .into_any_element(),
            ))
            .child(row(
                "network",
                "List the zones",
                "The app's rule in every zone, to set them all at once. Off: only Block and Allow for the zone it \
                 asked about."
                    .to_string(),
                switch("set-prompt-zones", ui.prompt_zones)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let ui = UiSettings { prompt_zones: !ui.prompt_zones, ..ui };
                        this.backend.update(cx, |b, cx| b.set_ui(ui, cx))
                    }))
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
            .border_color(rgb(theme().border))
            .text_size(px(11.))
            .text_color(rgb(theme().faint))
            .child(if prompts > 0 {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(rgb(theme().accent))
                    .child(icon("schedule", 13., theme().accent))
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
                    .child(icon("dns", 13., theme().faint))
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
                    .text_color(rgb(theme().muted))
                    .hover(|s| s.bg(rgb(theme().hover)).text_color(rgb(theme().danger)))
                    .tooltip(tooltip("Stops the backend (every firewall rule is removed) and quits"))
                    .child(icon("power", 14., theme().muted))
                    .child("Quit")
                    .on_click(cx.listener(|this, _, _, cx| this.backend.update(cx, |b, cx| b.shutdown_and_quit(cx)))),
            )
    }
}

fn request_row(
    index: usize,
    request: &Request,
    icons: &HashMap<String, Option<Arc<Image>>>,
    decisions: &HashMap<(AppId, String), Decision>,
    hidden: bool,
    panel: WeakEntity<Panel>,
) -> impl IntoElement + use<> {
    let host = request.host.clone().unwrap_or_else(|| request.remote.clone());
    let decided = decisions.get(&(request.app.clone(), host.clone())).copied();
    let group = SharedString::from(format!("request-row-{index}"));
    let mut toggles = segmented().when(decided.is_none(), |d| d.opacity(0.).group_hover(group.clone(), |s| s.opacity(1.)));
    for (k, (icon, color, value, tip)) in [
        ("block", theme().danger, Decision::Deny, format!("Block {host} (and its subdomains) for {}", request.name)),
        ("check", theme().success, Decision::Allow, format!("Always allow {host} (and its subdomains) for {}", request.name)),
    ]
    .into_iter()
    .enumerate()
    {
        let (app, host, panel) = (request.app.clone(), host.clone(), panel.clone());
        let selected = decided == Some(value);
        let tip = if selected { format!("{tip}\nSet: click to follow the app again") } else { tip };
        toggles = toggles.child(segment(("request-rule", index * 2 + k), icon, color, selected, tip).on_click(
            move |_, _, cx| {
                cx.stop_propagation();
                let (app, host) = (app.clone(), host.clone());
                let decision = if selected { None } else { Some(value) };
                let _ = panel.update(cx, |this, cx| this.backend.update(cx, |b, cx| b.set_host_rule(app, host, decision, cx)));
            },
        ));
    }
    let (color, status, status_icon) = match request.action {
        Action::Allowed => (theme().success, "allowed", "allowed"),
        Action::Blocked => (theme().danger, "blocked", "block"),
    };
    let target = match &request.host {
        Some(host) => format!("{host}:{}", request.port),
        None if request.remote.contains(':') => format!("[{}]:{}", request.remote, request.port),
        None => format!("{}:{}", request.remote, request.port),
    };
    let detail = format!(
        "{} · {} · {}{}",
        request.zone.short(),
        request.protocol,
        request.remote,
        request.pid.map(|p| format!(" · pid {p}")).unwrap_or_default()
    );
    let app_image = icons.get(&request.app.path).cloned().flatten();
    let (app, name) = (request.app.clone(), request.name.clone());
    div()
        .id(("request", index))
        .group(group)
        .when(hidden, |d| d.opacity(HIDDEN_OPACITY))
        .w_full()
        .h(px(REQUEST_ROW))
        .flex()
        .items_center()
        .gap_3()
        .px(px(8.))
        .rounded(px(6.))
        .hover(|s| s.bg(rgb(theme().panel)))
        .child(
            div()
                .flex_none()
                .w(px(COL_TIME + 15.))
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(color)))
                .child(div().text_size(px(11.)).text_color(rgb(theme().faint)).child(clock(request.time_ms))),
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
                .hover(|s| s.text_color(rgb(theme().accent)))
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
                .id(("request-zone", index))
                .flex_none()
                .tooltip(tooltip(request.zone.label()))
                .child(icon(zone_icon(request.zone), 15., LOCAL)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().text_size(px(12.)).truncate().text_color(rgb(theme().text)).child(target))
                .child(div().text_size(px(10.5)).text_color(rgb(theme().faint)).truncate().child(detail)),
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

/// One app's destination in the top list: where, who, how often, how often blocked, when last, and the app's
/// rule for it (block / follow the app / allow; for this app only).
fn top_row(
    index: usize,
    d: &TopDestination,
    peak: u64,
    icons: &HashMap<String, Option<Arc<Image>>>,
    hidden: bool,
    panel: WeakEntity<Panel>,
) -> impl IntoElement + use<> {
    let color = match (d.blocked, d.attempts) {
        (0, _) => theme().success,
        (b, a) if b >= a => theme().danger,
        _ => theme().accent,
    };
    let state = match (d.blocked, d.attempts) {
        (0, _) => "always got through",
        (b, a) if b >= a => "always blocked",
        _ => "sometimes blocked",
    };
    let mut detail = d.zone.label().to_string();
    let addresses: Vec<&str> = d.addresses.iter().map(String::as_str).filter(|a| *a != d.host).collect();
    if !addresses.is_empty() {
        detail.push_str(" · ");
        detail.push_str(&addresses.join(", "));
    }
    let mut toggles = segmented();
    for (k, (icon_name, toggle_color, value, tip)) in [
        ("block", theme().danger, Some(Decision::Deny), format!("Block {} (and its subdomains) for {}", d.host, d.name)),
        ("inherit", theme().muted, None, format!("Follow {}'s rules for {}", d.name, d.zone.label())),
        ("check", theme().success, Some(Decision::Allow), format!("Allow {} (and its subdomains) for {}", d.host, d.name)),
    ]
    .into_iter()
    .enumerate()
    {
        let (app, host, panel) = (d.app.clone(), d.host.clone(), panel.clone());
        toggles = toggles.child(
            segment(("top-rule", index * 3 + k), icon_name, toggle_color, d.rule == value, tip).on_click(
                move |_, _, cx| {
                    let (app, host) = (app.clone(), host.clone());
                    let _ = panel.update(cx, |this, cx| this.backend.update(cx, |b, cx| b.set_host_rule(app, host, value, cx)));
                },
            ),
        );
    }
    let image = icons.get(&d.app.path).cloned().flatten();
    let share = d.attempts as f32 / peak as f32;
    let passed = if d.attempts == 0 { 0. } else { (d.attempts - d.blocked.min(d.attempts)) as f32 / d.attempts as f32 };
    div()
        .id(("top", index))
        .when(hidden, |d| d.opacity(HIDDEN_OPACITY))
        .w_full()
        .h(px(REQUEST_ROW))
        .flex()
        .items_center()
        .gap_3()
        .px(px(8.))
        .rounded(px(6.))
        .group(COPY_ROW)
        .hover(|s| s.bg(rgb(theme().panel)))
        .child(
            div()
                .id(("top-host", index))
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .tooltip(tooltip(format!("{} → {}: {state}", d.name, d.host)))
                .child(div().flex_none().size(px(7.)).rounded_full().bg(rgb(color)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .min_w_0()
                                .child(div().min_w_0().text_size(px(12.)).truncate().child(d.host.clone()))
                                .child(copy_button(("top-copy", index), d.host.clone()))
                                .when_some(minutes_left(d.allowed_until_ms), |row, left| {
                                    let (app, host, panel) = (d.app.clone(), d.host.clone(), panel.clone());
                                    row.child(temporary_pill(("top-temp", index), left, move |cx| {
                                        let (app, host) = (app.clone(), host.clone());
                                        let _ = panel.update(cx, |this, cx| {
                                            this.backend.update(cx, |b, cx| b.allow_host_for(app, host, 0, cx))
                                        });
                                    }))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .min_w_0()
                                .child(icon(zone_icon(d.zone), 11., theme().faint))
                                .child(div().text_size(px(10.5)).text_color(rgb(theme().faint)).truncate().child(detail)),
                        ),
                ),
        )
        .child(
            div()
                .id(("top-app", index))
                .flex_none()
                .w(px(COL_APP))
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .tooltip(tooltip(d.app.path.clone()))
                .child(app_icon(image, &d.name, 16.))
                .child(div().min_w_0().truncate().text_size(px(12.)).child(d.name.clone())),
        )
        .child(
            // The count, over a bar against the busiest destination: green for what got through, red for blocked.
            div()
                .flex_none()
                .w(px(COL_HITS))
                .flex()
                .flex_col()
                .items_end()
                .gap(px(3.))
                .child(div().text_size(px(12.)).child(count(d.attempts)))
                .child(
                    div()
                        .w_full()
                        .h(px(3.))
                        .rounded_full()
                        .bg(rgb(theme().raised))
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .h_full()
                                .w(relative(share.max(0.03)))
                                .rounded_full()
                                .flex()
                                .overflow_hidden()
                                .child(div().h_full().w(relative(passed)).bg(rgb(theme().success)))
                                .child(div().h_full().flex_1().bg(rgb(theme().danger))),
                        ),
                ),
        )
        .child(
            div()
                .flex_none()
                .w(px(COL_BLOCKED))
                .flex()
                .justify_end()
                .text_size(px(12.))
                .text_color(rgb(if d.blocked > 0 { theme().danger } else { theme().faint }))
                .child(if d.blocked > 0 { count(d.blocked) } else { "–".to_string() }),
        )
        .child(
            div()
                .flex_none()
                .w(px(COL_LAST))
                .flex()
                .justify_end()
                .text_size(px(11.))
                .text_color(rgb(theme().faint))
                .child(if d.last_ms > 0 { ago_ms(d.last_ms) } else { "–".to_string() }),
        )
        .child(div().flex_none().w(px(COL_RULE)).flex().justify_center().child(toggles))
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.view {
            View::Apps => self.apps(cx),
            View::Requests => self.requests(cx),
            View::Destinations => self.destinations_view(cx),
            View::Settings => self.settings(cx),
        };
        let search_focus = self.search.read(cx).focus.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme().bg))
            .border_1()
            .border_color(rgb(theme().border))
            .font_family(theme().font)
            .text_color(rgb(theme().text))
            .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                // Ctrl+F / Cmd+F: search.
                if event.keystroke.key == "f" && event.keystroke.modifiers.secondary() {
                    window.focus(&search_focus);
                    cx.stop_propagation();
                }
            }))
            .when(self.kind == Kind::Window, |d| {
                d.on_mouse_down(MouseButton::Left, |event, window, cx| {
                    if titlebar::resize_edges(window, event.position) {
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

/// Whole minutes left of a temporary allow (rounded up), if it's still on.
fn minutes_left(until_ms: Option<u64>) -> Option<u64> {
    let now = faiawooru_api::now_ms();
    until_ms.filter(|&until| until > now).map(|until| (until - now).div_ceil(60_000))
}

/// "⏱ 9 min ✕": a temporary allow that's on, with a click to end it now.
fn temporary_pill(id: impl Into<ElementId>, minutes_left: u64, cancel: impl Fn(&mut App) + 'static) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(3.))
        .ml(px(4.))
        .pl(px(5.))
        .pr(px(3.))
        .py(px(1.))
        .rounded_full()
        .cursor_pointer()
        .text_size(px(10.5))
        .text_color(rgb(LOCAL))
        .bg(rgba((LOCAL << 8) | 0x1c))
        .hover(|s| s.bg(rgba((theme().danger << 8) | 0x24)).text_color(rgb(theme().text)))
        .tooltip(tooltip(format!("Allowed for {minutes_left} more min, without a rule. Click to end it now.")))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cancel(cx);
        })
        .child(icon("timer", 11., LOCAL))
        .child(format!("{minutes_left} min"))
        .child(icon("close", 10., theme().muted))
}

/// A zone pill that switches the zone in or out of a list (on by default).
fn zone_toggle(id: impl Into<ElementId>, zone: Zone, on: bool) -> Stateful<Div> {
    chip(id, Some((zone_icon(zone), LOCAL)), zone.short(), on).tooltip(tooltip(if on {
        format!("Click to leave out {}", zone.label().to_lowercase())
    } else {
        format!("Click to show {} too", zone.label().to_lowercase())
    }))
}


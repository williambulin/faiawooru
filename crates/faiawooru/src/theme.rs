//! Colors, small widgets and number formatting shared by the windows.

use gpui::prelude::FluentBuilder;
use gpui::*;

pub const BG: u32 = 0x161616;
pub const PANEL: u32 = 0x1e1e1e;
pub const RAISED: u32 = 0x262626;
pub const HOVER: u32 = 0x2e2e2e;
pub const BORDER: u32 = 0x2f2f2f;
pub const TEXT: u32 = 0xe8e8e8;
pub const MUTED: u32 = 0x8a8a8a;
pub const FAINT: u32 = 0x5c5c5c;
/// Download.
pub const RX: u32 = 0x4ea1ff;
/// Upload.
pub const TX: u32 = 0xff8a3d;
pub const ALLOW: u32 = 0x3ccf7a;
pub const DENY: u32 = 0xf0524f;
pub const ACCENT: u32 = 0xff6a3d;
/// "Local network only".
pub const LOCAL: u32 = 0xa58bff;

pub fn ui_font() -> &'static str {
    ".SystemUIFont"
}

/// "1.2 MB/s"-style rate.
pub fn rate(bytes_per_second: u64) -> String {
    format!("{}/s", bytes(bytes_per_second))
}

pub fn bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// Local "HH:MM:SS" for a unix-ms time.
pub fn clock(time_ms: u64) -> String {
    let offset = crate::platform::utc_offset_seconds();
    let secs = (time_ms / 1000) as i64 + offset;
    let secs = secs.rem_euclid(86_400);
    format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60)
}

/// "3 s ago", "2 min ago".
pub fn ago(time_ms: u64) -> String {
    let now = faiawooru_api::now_ms();
    let secs = now.saturating_sub(time_ms) / 1000;
    match secs {
        0..=4 => "now".into(),
        5..=59 => format!("{secs} s ago"),
        60..=3599 => format!("{} min ago", secs / 60),
        _ => format!("{} h ago", secs / 3600),
    }
}

/// An on / off switch. `on` is green, off red.
pub fn switch(id: impl Into<ElementId>, on: bool, dimmed: bool) -> Stateful<Div> {
    let track = if on { ALLOW } else { DENY };
    div()
        .id(id.into())
        .flex_none()
        .w(px(34.))
        .h(px(20.))
        .rounded_full()
        .p(px(2.))
        .flex()
        .when(on, |d| d.justify_end())
        .bg(rgb(track))
        .when(dimmed, |d| d.opacity(0.45))
        .cursor_pointer()
        .child(div().size(px(16.)).rounded_full().bg(rgb(0xffffff)))
}

/// One button of a row of icon buttons (a multi-state switch): tinted with `color` when selected.
pub fn icon_toggle(
    id: impl Into<ElementId>,
    icon: &'static str,
    color: u32,
    selected: bool,
    tip: impl Into<SharedString>,
) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .size(px(22.))
        .rounded(px(5.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .border_1()
        .when(selected, |d| d.bg(rgba((color << 8) | 0x30)).border_color(rgb(color)))
        .when(!selected, |d| d.border_color(transparent_black()).hover(|s| s.bg(rgb(HOVER))))
        .tooltip(tooltip(tip))
        .child(svg().path(format!("icons/{icon}.svg")).size(px(12.)).text_color(rgb(if selected { color } else { MUTED })))
}

/// The frame around a row of `icon_toggle`s.
pub fn icon_toggles() -> Div {
    div().flex_none().flex().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(rgb(BG)).border_1().border_color(rgb(BORDER))
}

/// A tab in a row of tabs.
pub fn tab(id: impl Into<ElementId>, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .text_size(px(12.))
        .cursor_pointer()
        .whitespace_nowrap()
        .when(selected, |d| d.bg(rgb(RAISED)).text_color(rgb(TEXT)))
        .when(!selected, |d| d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(PANEL)).text_color(rgb(TEXT))))
        .child(label.into())
}

/// A plain button.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>, color: u32, filled: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .px(px(14.))
        .py(px(7.))
        .rounded(px(7.))
        .text_size(px(13.))
        .cursor_pointer()
        .border_1()
        .border_color(rgb(color))
        .when(filled, |d| d.bg(rgb(color)).text_color(rgb(0x101010)).hover(|s| s.opacity(0.9)))
        .when(!filled, |d| d.text_color(rgb(color)).hover(|s| s.bg(rgb(HOVER))))
        .child(label.into())
}

/// A tooltip with plain text, for `.tooltip(...)`.
pub fn tooltip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text = text.into();
    move |_, cx| cx.new(|_| Tooltip(text.clone())).into()
}

struct Tooltip(SharedString);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .font_family(ui_font())
            .text_size(px(11.))
            .text_color(rgb(TEXT))
            .bg(rgb(RAISED))
            .border_1()
            .border_color(rgb(BORDER))
            .rounded(px(5.))
            .px(px(7.))
            .py(px(4.))
            .child(self.0.clone())
    }
}

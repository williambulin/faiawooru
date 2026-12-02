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

/// An on / off switch: on is green with the knob on the right, off a grey track with a grey knob on the left.
pub fn switch(id: impl Into<ElementId>, on: bool, dimmed: bool) -> Stateful<Div> {
    let (track, knob) = if on { (ALLOW, 0xffffff) } else { (0x3a3a3a, 0x9a9a9a) };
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
        .child(div().size(px(16.)).rounded_full().bg(rgb(knob)))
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
        .child(svg().path(format!("icons/{icon}.svg")).size(px(14.)).text_color(rgb(if selected { color } else { MUTED })))
}

/// The frame around a row of `icon_toggle`s.
pub fn icon_toggles() -> Div {
    div().flex_none().flex().gap(px(2.)).p(px(2.)).rounded(px(7.)).bg(rgb(BG)).border_1().border_color(rgb(BORDER))
}

/// A Material Symbol from `assets/icons` (see `icons.rs`), painted in `color`.
pub fn icon(name: &str, size: f32, color: u32) -> Svg {
    svg().flex_none().path(format!("icons/{name}.svg")).size(px(size)).text_color(rgb(color))
}

/// The group name for rows with a [`copy_button`]: it shows while the row is hovered.
pub const COPY_ROW: &str = "copy-row";

/// A small button that puts `text` on the clipboard; hidden until its [`COPY_ROW`] row is hovered.
pub fn copy_button(id: impl Into<ElementId>, text: String) -> Stateful<Div> {
    let tip = format!("Copy {text}");
    div()
        .id(id)
        .flex_none()
        .p(px(3.))
        .rounded(px(4.))
        .cursor_pointer()
        .opacity(0.)
        .group_hover(COPY_ROW, |s| s.opacity(1.))
        .hover(|s| s.bg(rgb(RAISED)))
        .tooltip(tooltip(tip))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
        })
        .child(icon("copy", 11., MUTED))
}

/// A tab in a row of tabs, with an icon before its label.
pub fn icon_tab(id: impl Into<ElementId>, icon_name: &str, label: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
    div()
        .id(id.into())
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .text_size(px(12.))
        .cursor_pointer()
        .whitespace_nowrap()
        .when(selected, |d| d.bg(rgb(RAISED)).text_color(rgb(TEXT)))
        .when(!selected, |d| d.text_color(rgb(MUTED)).hover(|s| s.bg(rgb(PANEL)).text_color(rgb(TEXT))))
        .child(icon(icon_name, 14., if selected { ACCENT } else { MUTED }))
        .child(label.into())
}

/// A button with an icon before its label.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon_name: &str,
    label: impl Into<SharedString>,
    color: u32,
    filled: bool,
) -> Stateful<Div> {
    let text = if filled { 0x101010 } else { color };
    div()
        .id(id.into())
        .flex_none()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(14.))
        .py(px(7.))
        .rounded(px(7.))
        .text_size(px(13.))
        .cursor_pointer()
        .border_1()
        .border_color(rgb(color))
        .text_color(rgb(text))
        .when(filled, |d| d.bg(rgb(color)).hover(|s| s.opacity(0.9)))
        .when(!filled, |d| d.hover(|s| s.bg(rgb(HOVER))))
        .child(icon(icon_name, 15., text))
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
            // Wraps rather than running off narrow windows (the prompt).
            .max_w(px(300.))
            .child(self.0.clone())
    }
}

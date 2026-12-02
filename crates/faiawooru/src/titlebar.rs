//! A custom title bar in place of the system one (the same approach as shashin's):
//! - Windows: the empty part of the bar is a caption (`WindowControlArea::Drag`) and the close button is drawn
//!   here but hit-tested by Windows (`WindowControlArea::Close`), so the window keeps its native behavior.
//! - macOS: the traffic lights stay, over the bar's left end; the system's title bar strip moves the window.
//! - Linux: the window asks for client-side decorations; the bar starts a window move on drag and draws its own
//!   close button.

use crate::theme::*;
use gpui::prelude::FluentBuilder;
use gpui::*;

pub const HEIGHT: f32 = 40.;

const TRAFFIC_LIGHTS_WIDTH: f32 = 78.;

pub fn options(title: &str) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(SharedString::from(title.to_string())),
        appears_transparent: true,
        traffic_light_position: Some(point(px(14.), px((HEIGHT - 14.) / 2.))),
    }
}

/// Client-side decorations where the platform would draw its own frame otherwise.
pub fn decorations() -> Option<WindowDecorations> {
    if cfg!(target_os = "linux") { Some(WindowDecorations::Client) } else { None }
}

pub fn bar(left: impl IntoElement, right: impl IntoElement) -> Div {
    div()
        .flex_none()
        .h(px(HEIGHT))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(rgb(BORDER))
        .bg(rgb(PANEL))
        .child(
            div()
                .id("titlebar-drag")
                .flex_1()
                .min_w(px(80.))
                .h_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .flex()
                .items_center()
                .gap_2()
                .pl(px(if cfg!(target_os = "macos") { TRAFFIC_LIGHTS_WIDTH } else { 14. }))
                .window_control_area(WindowControlArea::Drag)
                .when(cfg!(target_os = "linux"), |d| {
                    d.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
                })
                .child(left),
        )
        .child(div().flex_none().flex().items_center().gap_2().pr(px(8.)).child(right))
        .when(!cfg!(target_os = "macos"), |d| d.child(close_button()))
}

fn close_button() -> impl IntoElement {
    div()
        .id("window-close")
        .flex_none()
        .w(px(46.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(0xcccccc))
        .hover(|s| s.bg(rgb(0xc42b1c)).text_color(white()))
        .window_control_area(WindowControlArea::Close)
        .when(cfg!(target_os = "linux"), |d| d.on_click(|_, window, _| window.remove_window()))
        .child(svg().path("icons/close.svg").size(px(12.)).text_color(rgb(0xcccccc)))
}

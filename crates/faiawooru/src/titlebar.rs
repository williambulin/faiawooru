//! A custom title bar in place of the system one (the same approach as shashin's):
//! - Windows: the empty part of the bar is a caption (`WindowControlArea::Drag`) and the buttons are drawn here
//!   but hit-tested by Windows (`WindowControlArea::Min / Max / Close`), so the window keeps its native behavior
//!   (snap layouts on the maximize button, double-click to maximize…).
//! - macOS: the traffic lights stay, over the bar's left end; the system's title bar strip moves the window.
//! - Linux: the window asks for client-side decorations; the bar starts a window move on drag, maximizes on
//!   double click, and its buttons act themselves. `resize_edges` lets the window be resized from its borders.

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

fn base(left: impl IntoElement, right: impl IntoElement, maximize_on_double_click: bool) -> Div {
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
                    d.on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 1 {
                            window.start_window_move()
                        }
                    })
                    .when(maximize_on_double_click, |d| {
                        d.on_click(|event, window, _| {
                            if event.click_count() == 2 {
                                window.zoom_window()
                            }
                        })
                    })
                })
                .child(left),
        )
        .child(div().flex_none().flex().items_center().gap_2().pr(px(8.)).child(right))
}

/// A bar with a close button only (dialogs).
pub fn bar(left: impl IntoElement, right: impl IntoElement) -> Div {
    base(left, right, false).when(!cfg!(target_os = "macos"), |d| {
        d.child(control("window-close", "icons/close.svg", WindowControlArea::Close, true, |w| w.remove_window()))
    })
}

/// A bar with minimize, maximize / restore and close.
pub fn window_bar(left: impl IntoElement, right: impl IntoElement, maximized: bool) -> Div {
    base(left, right, true).when(!cfg!(target_os = "macos"), |d| {
        d.child(control("window-min", "icons/minimize.svg", WindowControlArea::Min, false, |w| w.minimize_window()))
            .child(control(
                "window-max",
                if maximized { "icons/restore.svg" } else { "icons/maximize.svg" },
                WindowControlArea::Max,
                false,
                |w| w.zoom_window(),
            ))
            .child(control("window-close", "icons/close.svg", WindowControlArea::Close, true, |w| w.remove_window()))
    })
}

fn control(
    id: &'static str,
    icon: &'static str,
    area: WindowControlArea,
    close: bool,
    act: fn(&mut Window),
) -> impl IntoElement {
    div()
        .id(id)
        .flex_none()
        .w(px(46.))
        .h_full()
        .flex()
        .items_center()
        .justify_center()
        .when(close, |d| d.hover(|s| s.bg(rgb(0xc42b1c))))
        .when(!close, |d| d.hover(|s| s.bg(rgb(HOVER))))
        .window_control_area(area)
        // Windows handles the click itself (hit test); elsewhere the button does.
        .when(cfg!(target_os = "linux"), |d| d.on_click(move |_, window, _| act(window)))
        .child(svg().path(icon).size(px(if close { 12. } else { 11. })).text_color(rgb(0xcccccc)))
}

/// Linux with client-side decorations: pressing near a border resizes the window from there.
pub fn resize_edges(window: &mut Window, position: Point<Pixels>) -> bool {
    if !cfg!(target_os = "linux") || window.is_maximized() {
        return false;
    }
    let size = window.viewport_size();
    let edge = px(6.);
    let (left, right) = (position.x < edge, position.x > size.width - edge);
    let (top, bottom) = (position.y < edge, position.y > size.height - edge);
    let which = match (left, right, top, bottom) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (_, true, true, _) => ResizeEdge::TopRight,
        (true, _, _, true) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (true, ..) => ResizeEdge::Left,
        (_, true, ..) => ResizeEdge::Right,
        (_, _, true, _) => ResizeEdge::Top,
        (_, _, _, true) => ResizeEdge::Bottom,
        _ => return false,
    };
    window.start_window_resize(which);
    true
}

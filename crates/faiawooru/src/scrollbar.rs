//! A thin scrollbar for a list that scrolls with a `ScrollHandle`, drawn over the list's right edge: the thumb
//! shows where the list is and can be dragged; pressing the track jumps there.

use gpui::*;
use std::cell::Cell;
use std::rc::Rc;

const WIDTH: f32 = 10.;
const MIN_THUMB: f32 = 24.;

/// Where the thumb was grabbed (from its top) while dragging. Keep one per list in the view.
pub type Drag = Rc<Cell<Option<Pixels>>>;

/// To put in a `relative()` container next to (after) the list.
pub fn scrollbar(handle: ScrollHandle, drag: Drag) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |track: Bounds<Pixels>, _, window, _| {
            let max = handle.max_offset().height;
            if max <= px(0.5) {
                drag.set(None);
                return;
            }
            let view = track.size.height;
            let thumb_height = (view * (view / (view + max))).max(px(MIN_THUMB)).min(view);
            let travel = (view - thumb_height).max(px(1.));
            let progress = (-handle.offset().y / max).clamp(0., 1.);
            let thumb = Bounds::new(
                point(track.right() - px(WIDTH - 2.), track.top() + travel * progress),
                size(px(WIDTH - 4.), thumb_height),
            );
            let active = drag.get().is_some() || track.contains(&window.mouse_position());
            window.paint_quad(fill(thumb, rgba(if active { 0xffffff55 } else { 0xffffff26 })).corner_radii(px(3.)));

            // Moves the list so the thumb's top is at `top` (relative to the track).
            let scroll_to = {
                let handle = handle.clone();
                move |top: Pixels| {
                    let progress = (top / travel).clamp(0., 1.);
                    let offset = handle.offset();
                    handle.set_offset(point(offset.x, -(max * progress)));
                }
            };
            {
                let (drag, scroll_to) = (drag.clone(), scroll_to.clone());
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture || event.button != MouseButton::Left || !track.contains(&event.position)
                    {
                        return;
                    }
                    let grab =
                        if thumb.contains(&event.position) { event.position.y - thumb.top() } else { thumb_height / 2. };
                    drag.set(Some(grab));
                    scroll_to(event.position.y - track.top() - grab);
                    cx.stop_propagation();
                    window.refresh();
                });
            }
            {
                let drag = drag.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    match drag.get() {
                        Some(grab) if event.pressed_button == Some(MouseButton::Left) => {
                            scroll_to(event.position.y - track.top() - grab);
                            cx.stop_propagation();
                            window.refresh();
                        }
                        Some(_) => drag.set(None),
                        // Hovering the track brightens the thumb.
                        None if track.contains(&event.position) => window.refresh(),
                        None => {}
                    }
                });
            }
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left && drag.take().is_some() {
                    window.refresh();
                }
            });
        },
    )
    .absolute()
    .top_0()
    .bottom_0()
    .right_0()
    .w(px(WIDTH))
}

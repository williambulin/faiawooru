//! Download / upload graphs, painted with `canvas`: download as a filled area above the middle line, upload as
//! a filled area below it, on a shared scale so the two can be compared.

use crate::theme::*;
use faiawooru_api::Series;
use gpui::*;

/// A mirrored area chart of `series`. `peak` sets the scale (0: the series' own peak).
pub fn graph(series: &Series, peak: u64, grid: bool) -> impl IntoElement {
    let rx = series.rx.clone();
    let tx = series.tx.clone();
    let peak = if peak == 0 { series.peak() } else { peak }.max(1) as f32;
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mid = bounds.origin.y + bounds.size.height / 2.;
            let half = bounds.size.height / 2. - px(1.);
            if grid {
                for fraction in [0.5f32, 1.0] {
                    for sign in [-1.0f32, 1.0] {
                        let y = mid + half * (fraction * sign);
                        let line = Bounds::new(point(bounds.origin.x, y), size(bounds.size.width, px(1.)));
                        window.paint_quad(fill(line, rgb(0x232323)));
                    }
                }
            }
            let axis = Bounds::new(point(bounds.origin.x, mid), size(bounds.size.width, px(1.)));
            window.paint_quad(fill(axis, rgb(0x2c2c2c)));
            area(window, bounds, &rx, peak, mid, -half, RX);
            area(window, bounds, &tx, peak, mid, half, TX);
        },
    )
    .size_full()
}

/// Fills the area between `mid` and the values (`extent` is negative to go up).
fn area(window: &mut Window, bounds: Bounds<Pixels>, values: &[u64], peak: f32, mid: Pixels, extent: Pixels, color: u32) {
    if values.len() < 2 || values.iter().all(|&v| v == 0) {
        return;
    }
    let step = bounds.size.width / (values.len() - 1) as f32;
    let y = |v: u64| mid + extent * (v as f32 / peak).min(1.0);
    let x = |i: usize| bounds.origin.x + step * i as f32;

    let mut fill_path = PathBuilder::fill();
    fill_path.move_to(point(x(0), mid));
    for (i, &v) in values.iter().enumerate() {
        fill_path.line_to(point(x(i), y(v)));
    }
    fill_path.line_to(point(x(values.len() - 1), mid));
    fill_path.close();
    if let Ok(path) = fill_path.build() {
        window.paint_path(path, rgba((color << 8) | 0x55));
    }

    let mut line = PathBuilder::stroke(px(1.25));
    line.move_to(point(x(0), y(values[0])));
    for (i, &v) in values.iter().enumerate().skip(1) {
        line.line_to(point(x(i), y(v)));
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, rgb(color));
    }
}

/// Bars of `values` (oldest first) on their own scale, from the bottom up: blocked attempts over time.
pub fn bars(values: Vec<u64>, color: u32) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let base = Bounds::new(point(bounds.origin.x, bounds.bottom() - px(1.)), size(bounds.size.width, px(1.)));
            window.paint_quad(fill(base, rgb(0x2c2c2c)));
            let peak = values.iter().copied().max().unwrap_or(0).max(1) as f32;
            let width = bounds.size.width / values.len().max(1) as f32;
            for (i, &value) in values.iter().enumerate() {
                if value == 0 {
                    continue;
                }
                let height = (bounds.size.height * (value as f32 / peak)).max(px(2.));
                let bar = Bounds::new(
                    point(bounds.origin.x + width * i as f32, bounds.bottom() - height),
                    size((width - px(1.)).max(px(1.)), height),
                );
                window.paint_quad(fill(bar, rgb(color)));
            }
        },
    )
    .size_full()
}

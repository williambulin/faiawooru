// The app icon, drawn in code: an orange-to-red rounded square with a white brick wall. Included both by the
// platform code (tray icon) and by build.rs (the .ico embedded in faiawooru.exe), so the two always match.

/// RGBA, straight alpha, top-down rows, anti-aliased by 4×4 supersampling. `bgra` swaps red and blue.
#[allow(dead_code)]
pub fn draw_icon(size: usize, bgra: bool) -> Vec<u8> {
    let n = size as f32;
    let mut out = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        for x in 0..size {
            let (mut square, mut wall) = (0.0f32, 0.0f32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let u = (x as f32 + (sx as f32 + 0.5) / 4.0) / n;
                    let v = (y as f32 + (sy as f32 + 0.5) / 4.0) / n;
                    let (dx, dy) = ((u - 0.5).abs() - 0.28, (v - 0.5).abs() - 0.28);
                    if (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() <= 0.22 {
                        square += 1.0 / 16.0;
                    }
                    // Three rows of bricks between 0.24 and 0.76, mortar lines 0.045 wide.
                    let inside = (0.2..=0.8).contains(&u) && (0.24..=0.76).contains(&v);
                    if inside {
                        let row = ((v - 0.24) / (0.52 / 3.0)).floor().min(2.0);
                        let row_v = (v - 0.24) - row * (0.52 / 3.0);
                        let offset = if row as i32 % 2 == 1 { 0.15 } else { 0.0 };
                        let brick_u = ((u - 0.2 + offset) % 0.3 + 0.3) % 0.3;
                        let mortar = row_v < 0.045 || brick_u < 0.045;
                        if !mortar {
                            wall += 1.0 / 16.0;
                        }
                    }
                }
            }
            let t = (x + y) as f32 / (2.0 * n);
            let rgb = [255.0, 120.0 - 60.0 * t, 50.0 - 10.0 * t];
            let color = rgb.map(|c: f32| c + (255.0 - c) * wall);
            let (r, g, b) = (color[0] as u8, color[1] as u8, color[2] as u8);
            let a = (square * 255.0).round() as u8;
            if bgra {
                out.extend_from_slice(&[b, g, r, a]);
            } else {
                out.extend_from_slice(&[r, g, b, a]);
            }
        }
    }
    out
}

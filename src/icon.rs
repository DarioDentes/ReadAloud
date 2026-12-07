// The program icon: a blue square with round corners and a white triangle.
// `build.rs` also includes this file, to make the icon of the EXE.

/// RGBA pixels, top row first, `n` x `n`.
pub fn icon_rgba(n: usize) -> Vec<u8> {
    let mut pixels = vec![0u8; n * n * 4];
    let s = n as f32;
    let r = s * 0.19;
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.min(s - fx);
            let cy = fy.min(s - fy);
            let inside = cx >= r || cy >= r || (r - cx).powi(2) + (r - cy).powi(2) <= r * r;
            if !inside {
                continue;
            }
            // Triangle with the point to the right.
            let t = (fx - 0.36 * s) / (0.38 * s);
            let white = (0.0..=1.0).contains(&t) && (fy - s / 2.0).abs() <= 0.24 * s * (1.0 - t);
            let color = if white {
                [255, 255, 255, 255]
            } else {
                [0x2B, 0x6C, 0xB0, 255]
            };
            let i = (y * n + x) * 4;
            pixels[i..i + 4].copy_from_slice(&color);
        }
    }
    pixels
}

//! The window background: warm taupe with soft, blurred radial light.
//!
//! Slint has no CSS-style elliptical radial gradients or `filter: blur()`, so
//! the design's background is rendered once, at a tiny resolution (the result
//! is a blur anyway), and stretched with smooth filtering. ~70 KB of RAM.

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

const W: usize = 192;
const H: usize = 128;

struct Glow {
    /// centre, in fractions of the (inset -10%) gradient box
    cx: f32,
    cy: f32,
    /// radii, in fractions of the box
    rx: f32,
    ry: f32,
    color: [f32; 3],
}

fn hex(c: u32) -> [f32; 3] {
    [((c >> 16) & 255) as f32, ((c >> 8) & 255) as f32, (c & 255) as f32]
}

/// Render the background (aspect of the 1440x960 design; stretched to the window).
pub fn render() -> Image {
    // CSS: inset:-10%; radial-gradient(38% 42% at 42% 30%, #f3ece2, transparent 70%),
    //      radial-gradient(30% 30% at 12% 90%, #8f8380, transparent 70%),
    //      radial-gradient(35% 35% at 92% 70%, #a6948f, transparent 70%); blur(70px)
    // Painted bottom-most first.
    let glows = [
        Glow { cx: 0.92, cy: 0.70, rx: 0.35, ry: 0.35, color: hex(0xa6948f) },
        Glow { cx: 0.12, cy: 0.90, rx: 0.30, ry: 0.30, color: hex(0x8f8380) },
        Glow { cx: 0.42, cy: 0.30, rx: 0.38, ry: 0.42, color: hex(0xf3ece2) },
    ];
    // Glows only, on transparent: the window paints the (cover-tinted) base colour.
    let mut px = vec![[0f32; 4]; W * H];
    for y in 0..H {
        for x in 0..W {
            // window coords -> gradient box coords (box is 120% and offset by -10%)
            let u = (x as f32 / W as f32 + 0.1) / 1.2;
            let v = (y as f32 / H as f32 + 0.1) / 1.2;
            let mut c = [0f32; 4];
            for g in &glows {
                let d = (((u - g.cx) / g.rx).powi(2) + ((v - g.cy) / g.ry).powi(2)).sqrt();
                let a = (1.0 - d / 0.7).clamp(0.0, 1.0);
                // premultiplied "over"
                for (ck, gk) in c.iter_mut().zip(g.color) {
                    *ck = *ck * (1.0 - a) + gk * a;
                }
                c[3] = c[3] * (1.0 - a) + a;
            }
            px[y * W + x] = c;
        }
    }
    // blur(70px) at 1440 wide ~ 9 px here: three box-blur passes.
    for _ in 0..3 {
        box_blur(&mut px, 5);
    }
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(W as u32, H as u32);
    for (dst, src) in buf.make_mut_slice().iter_mut().zip(px.iter()) {
        // glows at 70% so the tint stays visible
        let a = (src[3] * 0.7).clamp(0.0, 1.0);
        let un = |v: f32| if src[3] > 0.0 { (v / src[3]).round().clamp(0.0, 255.0) as u8 } else { 0 };
        *dst = Rgba8Pixel { r: un(src[0]), g: un(src[1]), b: un(src[2]), a: (a * 255.0).round() as u8 };
    }
    Image::from_rgba8(buf)
}

fn box_blur(px: &mut [[f32; 4]], r: i32) {
    let mut tmp = px.to_vec();
    let n = (2 * r + 1) as f32;
    for y in 0..H as i32 {
        for x in 0..W as i32 {
            let mut acc = [0f32; 4];
            for dx in -r..=r {
                let sx = (x + dx).clamp(0, W as i32 - 1);
                let p = px[(y as usize) * W + sx as usize];
                for k in 0..4 {
                    acc[k] += p[k];
                }
            }
            tmp[(y as usize) * W + x as usize] = acc.map(|a| a / n);
        }
    }
    for y in 0..H as i32 {
        for x in 0..W as i32 {
            let mut acc = [0f32; 4];
            for dy in -r..=r {
                let sy = (y + dy).clamp(0, H as i32 - 1);
                let p = tmp[(sy as usize) * W + x as usize];
                for k in 0..4 {
                    acc[k] += p[k];
                }
            }
            px[(y as usize) * W + x as usize] = acc.map(|a| a / n);
        }
    }
}

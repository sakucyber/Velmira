//! Synthetic 150% DPI animation benchmark. Runs the ordinary egui tessellator
//! and rasterizer, independent of display timing, OS input or network access.
use super::*;
use egui::{pos2, vec2, Rect, TextureOptions};
use std::time::Instant;

fn page(size: [usize; 2], seed: usize) -> ColorImage {
    let [w, h] = size;
    let mut pixels = vec![Color32::TRANSPARENT; w * h];
    for (index, pixel) in pixels.iter_mut().enumerate() {
        let x = index % w + seed;
        let y = index / w;
        if y % 46 < 28 && x % 32 < 27 {
            let a = ((x * 7 + y * 17) % 27).saturating_sub(19) * 35;
            *pixel = Color32::from_rgba_unmultiplied(35, 29, 20, a as u8);
        }
    }
    ColorImage::new(size, pixels)
}

#[test]
#[ignore = "run in Release mode to compare Windows raster frame costs"]
fn animation_frame_times() {
    let ctx = egui::Context::default();
    ctx.set_pixels_per_point(1.5);
    let load = |name: &str, image| ctx.load_texture(name.to_owned(), image, TextureOptions::LINEAR);
    let first = load("previous", page([1400, 1000], 0));
    let next = load("next", page([1400, 1000], 9));
    let art = load(
        "art",
        ColorImage::new(
            [480, 720],
            (0..480 * 720)
                .map(|i| Color32::from_rgb(i as u8, (i >> 8) as u8, (i >> 16) as u8))
                .collect(),
        ),
    );
    let mut surface = Surface::default();
    let screen = Rect::from_min_size(pos2(0., 0.), vec2(1280., 860.));
    let paper = Color32::from_rgb(244, 241, 235);
    let uv = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));
    let page = Rect::from_center_size(screen.center(), first.size_vec2() / 1.5);
    for kind in ["turn", "scroll", "zoom", "open", "idle"] {
        let mut costs = Vec::new();
        for i in 0..50 {
            let t = (i % 12) as f32 / 12.;
            let t = 1. - (1. - t).powi(3);
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                let paint = ctx.layer_painter(egui::LayerId::background());
                paint.rect_filled(screen, 0, paper);
                let white = Color32::WHITE;
                match kind {
                    "turn" => {
                        let dx = vec2(0.22 * screen.width(), 0.);
                        paint.image(
                            first.id(),
                            page.translate(-t * dx),
                            uv,
                            white.gamma_multiply(1. - t),
                        );
                        paint.rect_filled(
                            screen.translate((1. - t) * dx),
                            0,
                            paper.gamma_multiply(0.8 + 0.2 * t),
                        );
                        paint.image(next.id(), page.translate((1. - t) * dx), uv, white);
                    }
                    "scroll" => {
                        let dy = vec2(0., page.height());
                        let body = paint.with_clip_rect(page);
                        body.image(first.id(), page.translate(-t * dy), uv, white);
                        body.image(next.id(), page.translate((1. - t) * dy), uv, white);
                    }
                    "zoom" => {
                        paint.image(first.id(), page, uv, white);
                        let right = Rect::from_min_size(pos2(740., 0.), vec2(540., 860.));
                        paint.rect_filled(right, 0, paper);
                        let frame = Rect::from_center_size(right.center(), vec2(320., 480.));
                        paint.image(art.id(), frame, uv.shrink(0.035 * t), white);
                    }
                    "open" => {
                        for j in 0..6 {
                            let cover = Rect::from_min_size(
                                pos2(80. + j as f32 * 188., 200.),
                                vec2(160., 240.),
                            );
                            paint.image(art.id(), cover, uv, white);
                        }
                        paint.rect_filled(
                            screen,
                            0,
                            Color32::from_black_alpha((78. * (1. - t)) as u8),
                        );
                        let scale = 0.15 + 0.85 * t;
                        let rect = Rect::from_center_size(screen.center(), screen.size() * scale);
                        paint.rect_filled(rect, 6, paper.gamma_multiply((t * 2.).min(1.)));
                        let frame = Rect::from_center_size(screen.center(), page.size() * scale);
                        paint.image(
                            first.id(),
                            frame,
                            uv,
                            white.gamma_multiply((t * 1.75).min(1.)),
                        );
                    }
                    _ => {
                        paint.image(first.id(), page, uv, white);
                    }
                }
            });
            assert_eq!(output.pixels_per_point, 1.5);
            let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
            let now = Instant::now();
            surface.paint(
                [1920, 1290],
                output.pixels_per_point,
                jobs,
                output.textures_delta,
            );
            if i >= 2 {
                costs.push(now.elapsed().as_micros());
            }
            std::hint::black_box(&surface.pixels);
        }
        costs.sort_unstable();
        eprintln!("{kind}: median={}µs p95={}µs", costs[24], costs[45]);
    }
}

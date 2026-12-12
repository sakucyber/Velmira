use eframe::egui::{self, Color32};

/// One linear icon set for the whole application.
///
/// Every icon is drawn inside a 20×20 box centred on `center` and scaled by
/// `size`, so callers only pick the glyph and the colour. Views must not draw
/// their own glyphs any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)] // The set is shared; not every glyph has a caller yet.
pub enum Icon {
    Library,
    Sparkle,
    Film,
    Nodes,
    Sliders,
    Sync,
    Blocks,
    Info,
    Search,
    Import,
    More,
    Sun,
    Moon,
    Check,
    Close,
    Clock,
    Contents,
    Bookmark,
    ChevronLeft,
    ChevronRight,
    Minus,
    Plus,
}

pub fn paint(painter: &egui::Painter, icon: Icon, color: Color32, center: egui::Pos2, size: f32) {
    let scale = size / 20.0;
    let stroke = egui::Stroke::new((1.6 * scale).max(1.1), color);
    let point = |x: f32, y: f32| center + egui::vec2(x, y) * scale;
    let line = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            points.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    let arc = |center: (f32, f32), radius: f32, from: f32, to: f32| {
        let steps = 18;
        (0..=steps)
            .map(|step| {
                let t = from + (to - from) * step as f32 / steps as f32;
                (
                    center.0 + radius * t.to_radians().cos(),
                    center.1 + radius * t.to_radians().sin(),
                )
            })
            .collect::<Vec<_>>()
    };
    let rect = |x: f32, y: f32, width: f32, height: f32, radius: f32| {
        painter.rect_stroke(
            egui::Rect::from_min_size(point(x, y), egui::vec2(width, height) * scale),
            radius * scale,
            stroke,
            egui::StrokeKind::Inside,
        );
    };
    let dot =
        |x: f32, y: f32, radius: f32| painter.circle_filled(point(x, y), radius * scale, color);

    match icon {
        Icon::Library => {
            for offset in [-8.0, -2.2] {
                rect(offset, -7.5, 4.6, 15.0, 1.0);
            }
            line(&[(5.2, -7.0), (8.4, 7.4)]);
        }
        Icon::Sparkle => {
            line(&[
                (0.0, -8.5),
                (2.4, -2.4),
                (8.5, 0.0),
                (2.4, 2.4),
                (0.0, 8.5),
                (-2.4, 2.4),
                (-8.5, 0.0),
                (-2.4, -2.4),
                (0.0, -8.5),
            ]);
        }
        Icon::Film => {
            rect(-9.0, -7.5, 18.0, 15.0, 3.0);
            line(&[(-2.2, -3.6), (4.2, 0.0), (-2.2, 3.6), (-2.2, -3.6)]);
        }
        Icon::Nodes => {
            line(&[(-6.0, 4.0), (0.0, -5.0), (6.0, 4.0)]);
            dot(0.0, -5.0, 2.3);
            dot(-6.0, 4.0, 2.3);
            dot(6.0, 4.0, 2.3);
        }
        Icon::Sliders => {
            for (y, x) in [(-6.0, -3.0), (0.0, 4.0), (6.0, -1.0)] {
                line(&[(-8.5, y), (8.5, y)]);
                dot(x, y, 2.4);
            }
        }
        Icon::Sync => {
            line(&arc((0.0, 0.0), 7.0, -165.0, -25.0));
            line(&arc((0.0, 0.0), 7.0, 15.0, 155.0));
            line(&[(3.0, -7.6), (6.4, -3.2), (2.2, -2.2)]);
            line(&[(-3.0, 7.6), (-6.4, 3.2), (-2.2, 2.2)]);
        }
        Icon::Blocks => {
            for (x, y) in [(-5.2, -5.2), (5.2, -5.2), (-5.2, 5.2), (5.2, 5.2)] {
                rect(x - 3.6, y - 3.6, 7.2, 7.2, 1.0);
            }
        }
        Icon::Info => {
            painter.circle_stroke(point(0.0, 0.0), 8.0 * scale, stroke);
            dot(0.0, -3.6, 1.1);
            line(&[(0.0, -0.6), (0.0, 4.2)]);
        }
        Icon::Search => {
            painter.circle_stroke(point(-1.6, -1.6), 5.4 * scale, stroke);
            line(&[(2.4, 2.4), (7.4, 7.4)]);
        }
        Icon::Import => {
            line(&[(0.0, -8.0), (0.0, 2.4)]);
            line(&[(-4.2, -1.8), (0.0, 2.4), (4.2, -1.8)]);
            line(&[(-8.0, 7.4), (8.0, 7.4)]);
        }
        Icon::More => {
            for x in [-6.0, 0.0, 6.0] {
                dot(x, 0.0, 1.5);
            }
        }
        Icon::Sun => {
            painter.circle_stroke(point(0.0, 0.0), 3.6 * scale, stroke);
            for step in 0..8 {
                let angle = step as f32 * std::f32::consts::FRAC_PI_4;
                let (sin, cos) = angle.sin_cos();
                line(&[(cos * 6.0, sin * 6.0), (cos * 8.4, sin * 8.4)]);
            }
        }
        Icon::Moon => {
            let mut points = arc((0.0, 0.0), 6.6, 52.0, 308.0);
            points.extend(arc((3.1, 0.0), 5.2, -76.0, 76.0));
            points.push(points[0]);
            painter.add(egui::Shape::line(
                points.iter().map(|&(x, y)| point(x, y)).collect(),
                stroke,
            ));
        }
        Icon::Check => {
            line(&[(-5.2, 0.4), (-1.6, 4.2), (5.6, -4.2)]);
        }
        Icon::Close => {
            line(&[(-5.0, -5.0), (5.0, 5.0)]);
            line(&[(5.0, -5.0), (-5.0, 5.0)]);
        }
        Icon::Clock => {
            painter.circle_stroke(point(0.0, 0.0), 7.4 * scale, stroke);
            line(&[(0.0, -4.2), (0.0, 0.0), (3.2, 2.0)]);
        }
        Icon::Contents => {
            for y in [-5.4, 0.0, 5.4] {
                line(&[(-7.5, y), (7.5, y)]);
            }
        }
        Icon::Bookmark => {
            line(&[
                (-5.6, -7.6),
                (5.6, -7.6),
                (5.6, 7.6),
                (0.0, 3.4),
                (-5.6, 7.6),
                (-5.6, -7.6),
            ]);
        }
        Icon::ChevronLeft => {
            line(&[(3.2, -6.2), (-3.2, 0.0), (3.2, 6.2)]);
        }
        Icon::ChevronRight => {
            line(&[(-3.2, -6.2), (3.2, 0.0), (-3.2, 6.2)]);
        }
        Icon::Minus => {
            line(&[(-6.0, 0.0), (6.0, 0.0)]);
        }
        Icon::Plus => {
            line(&[(-6.0, 0.0), (6.0, 0.0)]);
            line(&[(0.0, -6.0), (0.0, 6.0)]);
        }
    }
}

/// A button of the caller's size that draws a shared icon in its centre, so a
/// stepper keeps its own touch target instead of the square `button` size.
/// Callers gate the click themselves when `enabled` is false.
pub fn button_sized(
    ui: &mut egui::Ui,
    icon: Icon,
    color: Color32,
    size: f32,
    min_size: egui::Vec2,
    enabled: bool,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(min_size, egui::Sense::click());
    let color = if !enabled {
        ui.visuals().weak_text_color()
    } else if response.hovered() {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    paint(ui.painter(), icon, color, rect.center(), size);
    response.on_hover_text(tooltip)
}

/// A square icon button that keeps the shared control height.
#[cfg(not(target_os = "android"))]
pub fn button(
    ui: &mut egui::Ui,
    icon: Icon,
    color: Color32,
    size: f32,
    tooltip: &str,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(size + 12.0, size + 12.0), egui::Sense::click());
    let hovered = response.hovered();
    let color = if hovered {
        ui.visuals().strong_text_color()
    } else {
        color
    };
    paint(ui.painter(), icon, color, rect.center(), size);
    response.on_hover_text(tooltip)
}

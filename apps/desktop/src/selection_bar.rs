use eframe::egui::{self, Color32, RichText, Sense, Stroke};
use vm_store::AnnotationColor;

pub enum Action {
    Highlight(AnnotationColor),
    Note,
    Copy,
    Translate,
    Explain,
}

pub fn show(ui: &mut egui::Ui, chinese: bool) -> Option<Action> {
    let p = crate::theme::palette(ui.visuals().dark_mode);
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.line))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(7, 4))
        .show(ui, |ui| {
            let mut selected = None;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (color, fill, zh, en) in [
                    (
                        AnnotationColor::Yellow,
                        Color32::from_rgb(250, 207, 99),
                        "黄色高亮",
                        "Yellow highlight",
                    ),
                    (
                        AnnotationColor::Green,
                        Color32::from_rgb(146, 206, 139),
                        "绿色高亮",
                        "Green highlight",
                    ),
                    (
                        AnnotationColor::Blue,
                        Color32::from_rgb(136, 196, 239),
                        "蓝色高亮",
                        "Blue highlight",
                    ),
                    (
                        AnnotationColor::Pink,
                        Color32::from_rgb(239, 149, 184),
                        "粉色高亮",
                        "Pink highlight",
                    ),
                ] {
                    let (chip, response) =
                        ui.allocate_exact_size(egui::vec2(23.0, 27.0), Sense::click());
                    let response = response.on_hover_text(if chinese { zh } else { en });
                    if response.hovered() {
                        ui.painter().circle_stroke(
                            chip.center(),
                            10.0,
                            Stroke::new(1.0_f32, p.muted),
                        );
                    }
                    ui.painter().circle_filled(chip.center(), 6.8, fill);
                    if response.clicked() {
                        selected = Some(Action::Highlight(color));
                    }
                }
                ui.separator();
                for (action, zh, en, accent) in [
                    (Action::Note, "笔记", "Note", false),
                    (Action::Copy, "复制", "Copy", false),
                    (Action::Translate, "翻译", "Translate", true),
                    (Action::Explain, "AI 解释", "AI Explain", true),
                ] {
                    let label = RichText::new(if chinese { zh } else { en })
                        .size(13.0)
                        .color(if accent { p.accent } else { p.ink });
                    if ui
                        .add_sized(
                            [if chinese { 45.0 } else { 57.0 }, 27.0],
                            egui::Button::new(label).frame(false),
                        )
                        .clicked()
                    {
                        selected = Some(action);
                    }
                }
            });
            selected
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Rect;

    #[test]
    fn docked_actions_wrap_on_small_screens() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(225., 340.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let width = ui.available_width();
                    show(ui, true);
                    assert!(ui.min_rect().width() <= width + 1.);
                    assert!(ui.min_rect().height() > 45.);
                });
            },
        );
    }

    #[test]
    fn highlight_stays_clickable_from_press_through_release() {
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));

        let frame = |events| {
            let mut action = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| action = show(ui, true));
                },
            );
            action
        };
        frame(vec![]);
        frame(vec![]);
        let pos = egui::pos2(27., 26.);
        for pressed in [true, false] {
            let action = frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
            if !pressed {
                assert!(matches!(
                    action,
                    Some(Action::Highlight(AnnotationColor::Yellow))
                ));
            }
        }
    }
}

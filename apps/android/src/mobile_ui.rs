use eframe::egui::{self, Color32, Rect, RichText, Ui, UiBuilder};

pub const TOP_BAR_HEIGHT: f32 = 54.0;
pub const BOTTOM_BAR_HEIGHT: f32 = 58.0;

pub fn content_rect(screen: Rect, insets: [u16; 4], pixels_per_point: f32) -> Rect {
    let [left, top, right, bottom] = insets.map(|size| f32::from(size) / pixels_per_point);
    let min = (screen.min + egui::vec2(left, top)).min(screen.max);
    let max = (screen.max - egui::vec2(right, bottom)).max(min);
    Rect::from_min_max(min, max)
}

pub fn tap_rect(bounds: Rect, controls: bool) -> Rect {
    if !controls {
        return bounds;
    }
    let top = (bounds.top() + TOP_BAR_HEIGHT).min(bounds.bottom());
    let bottom = (bounds.bottom() - BOTTOM_BAR_HEIGHT).max(top);
    Rect::from_x_y_ranges(bounds.x_range(), top..=bottom)
}

/// The status strip and the bottom margin together leave at least 47 points
/// clear of text. Keep the same layout during a selection so its anchor stays put.
pub fn selection_bar(bounds: Rect) -> Rect {
    Rect::from_x_y_ranges(
        bounds.x_range(),
        (bounds.bottom() - 44.0).max(bounds.top())..=bounds.bottom(),
    )
}

fn page_rect(safe: Rect) -> Rect {
    let margin = (safe.width() * 0.045).min(20.0);
    let width = (safe.width() - margin * 2.0).min(680.0);
    Rect::from_center_size(
        safe.center(),
        egui::vec2(width, (safe.height() - 20.0).max(0.0)),
    )
}

/// Render one tools page in the safe content area. No reader widgets are
/// submitted beneath this page, so a tap can never also turn the page.
pub fn tools_page(
    ctx: &egui::Context,
    safe: Rect,
    visuals: egui::Visuals,
    content: impl FnOnce(&mut Ui),
) {
    let rect = page_rect(safe);
    let mut ui = egui::Ui::new(
        ctx.clone(),
        egui::Id::new("android-tools-page"),
        UiBuilder::new().max_rect(rect),
    );
    ui.set_clip_rect(rect);
    *ui.visuals_mut() = visuals;
    content(&mut ui);
}

#[cfg(target_os = "android")]
pub fn choice_row<T: PartialEq + Copy>(
    ui: &mut Ui,
    palette: crate::theme::Palette,
    tokens: crate::theme::Tokens,
    label: &str,
    choices: &[(T, &str)],
    selected: &mut T,
) -> bool {
    ui.horizontal(|ui| {
        ui.add_sized(
            [44.0, tokens.touch_min],
            egui::Label::new(RichText::new(label).size(15.0).color(palette.ink)),
        );
        crate::ui::segmented(ui, palette, tokens, choices, selected)
    })
    .inner
}

#[cfg(test)]
fn resume_card(
    ui: &mut Ui,
    palette: crate::theme::Palette,
    title: &str,
    detail: &str,
) -> egui::Response {
    crate::ui::resume_card(ui, palette, title, detail, 0.4, true)
}

pub fn list_row(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    title: &str,
    ink: Color32,
    fill: Color32,
) -> egui::Response {
    let mut button = egui::Button::new(RichText::new(title).size(15.0).color(ink))
        .truncate()
        .min_size(egui::vec2(ui.available_width(), 48.0))
        .corner_radius(10);
    if fill == Color32::TRANSPARENT {
        button = button.frame(false);
    } else {
        button = button.fill(fill).stroke(egui::Stroke::NONE);
    }
    ui.push_id(id, |ui| ui.add(button)).inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_card_fits_on_a_narrow_shelf_with_a_long_title() {
        let ctx = egui::Context::default();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(320.0, 600.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let width = ui.available_width();
                    let card = resume_card(
                        ui,
                        crate::theme::palette(false),
                        &"Novel".repeat(90),
                        "Chapter 3",
                    );
                    assert_eq!(card.rect.width(), width);
                    assert!(card.rect.height() >= 44.0);
                    assert!(ui.min_rect().width() <= width);
                });
            },
        );
    }

    #[test]
    fn tapping_the_book_title_activates_the_whole_resume_card() {
        let ctx = egui::Context::default();
        let mut card = Rect::NOTHING;
        let mut clicked = false;
        let mut draw = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.style_mut().interaction.selectable_labels = true;
                        let result = resume_card(
                            ui,
                            crate::theme::palette(false),
                            "Book title",
                            "Chapter 3",
                        );
                        card = result.rect;
                        clicked |= result.clicked();
                    });
                },
            );
            card
        };
        let pos = draw(Vec::new()).min + egui::vec2(24.0, 24.0);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![egui::Event::PointerMoved(pos), button(true)]);
        draw(vec![button(false)]);
        assert!(clicked);
    }

    #[test]
    fn selection_actions_always_fit_the_reserved_footer() {
        let bounds = Rect::from_min_size(egui::pos2(0.0, 25.0), egui::vec2(320.0, 740.0));
        let menu = selection_bar(bounds);
        assert!(bounds.contains_rect(menu));
        assert_eq!(menu.bottom(), bounds.bottom());
        assert_eq!(menu.width(), bounds.width());
        assert_eq!(menu.height(), 44.0);
    }

    #[test]
    fn mobile_page_has_room_for_multiple_rows_inside_system_insets() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 800.0));
        let safe = content_rect(screen, [0, 114, 0, 72], 3.0);
        assert_eq!(safe.min.y, 38.0);
        assert_eq!(safe.max.y, 776.0);
        let taps = tap_rect(safe, true);
        assert_eq!(taps.top(), safe.top() + TOP_BAR_HEIGHT);
        assert_eq!(taps.bottom(), safe.bottom() - BOTTOM_BAR_HEIGHT);
        assert!(safe.contains_rect(page_rect(safe)));
        let ctx = egui::Context::default();
        let mut viewport = Rect::NOTHING;
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    tools_page(ctx, safe, egui::Visuals::dark(), |ui| {
                        assert!(ui.visuals().dark_mode);
                        ui.add_sized([ui.available_width(), 48.0], egui::Label::new("Contents"));
                        ui.separator();
                        let scroller = egui::ScrollArea::vertical()
                            .max_height(ui.available_height())
                            .auto_shrink([false, false]);
                        let scroll = scroller.show_rows(ui, 48.0, 5000, |ui, rows| {
                            for row in rows {
                                list_row(ui, row, "Chapter", Color32::BLACK, Color32::TRANSPARENT);
                            }
                        });
                        viewport = scroll.inner_rect;
                    });
                },
            );
        }
        assert!(
            safe.contains_rect(viewport),
            "{viewport:?} outside {safe:?}"
        );
        assert!(viewport.height() >= 7.0 * 48.0, "{viewport:?}");
    }

    #[test]
    fn landscape_page_and_toolbar_respect_side_navigation_and_cutout() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(840.0, 330.0));
        let safe = content_rect(screen, [75, 0, 126, 0], 3.0);
        assert_eq!(safe.left(), 25.0);
        assert_eq!(safe.right(), 798.0);
        let page = page_rect(safe);
        assert!(safe.contains_rect(page));
        assert_eq!(page.width(), 680.0);
        assert!(safe.contains_rect(selection_bar(safe)));
    }

    #[test]
    fn tapping_a_scrollable_page_row_activates_the_row() {
        let ctx = egui::Context::default();
        let bounds = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 800.0));
        let mut row = Rect::NOTHING;
        let mut clicked = false;
        let mut draw = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    tools_page(ctx, bounds, egui::Visuals::light(), |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            let response = list_row(
                                ui,
                                "model-pool",
                                "Models",
                                Color32::BLACK,
                                Color32::LIGHT_GRAY,
                            );
                            row = response.rect;
                            clicked |= response.clicked();
                        });
                    });
                },
            );
            row.center()
        };
        draw(vec![]);
        let pos = draw(vec![]);
        for pressed in [true, false] {
            draw(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        assert!(clicked);
    }
}

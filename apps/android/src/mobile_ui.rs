use eframe::egui::{self, Color32, Id, Rect, RichText, Sense, Ui, UiBuilder};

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

pub fn selection_menu_rect(bounds: Rect, anchor: Rect) -> Option<Rect> {
    let width = (bounds.width() - 16.0).min(280.0);
    if width <= 0.0 || bounds.height() < 70.0 {
        return None;
    }
    let left =
        (anchor.center().x - width / 2.0).clamp(bounds.left() + 8.0, bounds.right() - width - 8.0);
    let top = if anchor.bottom() + 61.0 <= bounds.bottom() {
        anchor.bottom() + 7.0
    } else {
        (anchor.top() - 61.0).max(bounds.top() + 4.0)
    };
    Some(Rect::from_min_size(
        egui::pos2(left, top),
        egui::vec2(width, 54.0),
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detent {
    Peek,
    Half,
    Full,
}

impl Detent {
    fn height(self, safe: Rect) -> f32 {
        let available = (safe.height() - 12.0).max(0.0);
        match self {
            Self::Peek => (safe.height() * 0.38).min(300.0).min(available),
            Self::Half => (safe.height() * 0.62).clamp(462.0, 520.0).min(available),
            Self::Full => available,
        }
    }

    fn raised(self) -> Self {
        match self {
            Self::Peek => Self::Half,
            Self::Half | Self::Full => Self::Full,
        }
    }

    fn lowered(self) -> Self {
        match self {
            Self::Peek => Self::Peek,
            Self::Half => Self::Peek,
            Self::Full => Self::Half,
        }
    }
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
#[derive(Clone, Copy, Debug)]
pub struct SheetResponse {
    pub close: bool,
    pub detent: Detent,
}

fn sheet_rect(safe: Rect, progress: f32, height: f32) -> Rect {
    let height = height.min((safe.height() - 12.0).max(0.0));
    let width = safe.width().min(600.0);
    let top = safe.bottom() - height * progress;
    Rect::from_min_size(
        egui::pos2(safe.center().x - width / 2.0, top),
        egui::vec2(width, height),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn sheet(
    ctx: &egui::Context,
    safe: Rect,
    progress: f32,
    interactive: bool,
    visuals: egui::Visuals,
    tokens: crate::theme::Tokens,
    detent: Detent,
    content: impl FnOnce(&mut Ui) -> bool,
) -> SheetResponse {
    let area = egui::Area::new(Id::new("reader-tools-sheet"))
        .kind(egui::UiKind::Modal)
        .order(egui::Order::Foreground)
        .sense(Sense::hover())
        .fixed_pos(safe.min)
        .default_size(safe.size())
        .constrain_to(safe)
        .fade_in(false);
    ctx.memory_mut(|memory| memory.set_modal_layer(area.layer()));
    area.show(ctx, |ui| {
        ui.expand_to_include_rect(safe);
        let backdrop = ui.interact(safe, ui.id().with("backdrop"), Sense::click());
        let dark = visuals.dark_mode;
        let scrim = if dark { 112.0 } else { 90.0 };
        ui.painter()
            .rect_filled(safe, 0, Color32::from_black_alpha((scrim * progress) as u8));
        let target_height = detent.height(safe);
        let height = ctx.animate_value_with_time(
            Id::new("reader-sheet-height"),
            target_height,
            tokens.motion_panel as f32,
        );
        let bounds = sheet_rect(safe, progress, height);
        let corner = egui::CornerRadius {
            nw: 22,
            ne: 22,
            sw: 0,
            se: 0,
        };
        ui.painter_at(safe).add(
            egui::epaint::Shadow {
                offset: [0, -4],
                blur: 24,
                spread: 0,
                color: Color32::from_black_alpha(tokens.shadow_alpha),
            }
            .as_shape(bounds, corner),
        );
        ui.painter().rect(
            bounds,
            corner,
            visuals.window_fill,
            visuals.window_stroke,
            egui::StrokeKind::Inside,
        );

        let handle_height = tokens.touch_min.max(30.0);
        let handle_rect =
            Rect::from_min_size(bounds.min, egui::vec2(bounds.width(), handle_height));
        let handle = ui.interact(
            handle_rect,
            ui.id().with("sheet-handle"),
            Sense::click_and_drag(),
        );
        let grab = Rect::from_center_size(
            handle_rect.center() - egui::vec2(0.0, 3.0),
            egui::vec2(34.0, 4.0),
        );
        ui.painter()
            .rect_filled(grab, 2.0, visuals.weak_text_color());

        let inset = Rect::from_min_size(
            bounds.min + egui::vec2(16.0, handle_height + 4.0),
            bounds.size() - egui::vec2(32.0, handle_height + 16.0),
        );
        let mut body = ui.new_child(UiBuilder::new().id_salt("sheet-content").max_rect(inset));
        body.set_clip_rect(inset.intersect(bounds));
        *body.visuals_mut() = visuals;
        if !interactive {
            body.visuals_mut().disabled_alpha = 1.0;
            body.disable();
        }
        let requested_close = content(&mut body);

        let mut next = detent;
        let mut dragged_close = false;
        // Response::drag_delta is frame-local and already zero on release.
        // Track the full gesture, including the part before crossing drag slop.
        let drag_id = handle.id.with("distance");
        if handle.dragged() {
            let distance = ui.input(|i| {
                i.pointer
                    .interact_pos()
                    .zip(i.pointer.press_origin())
                    .map_or(0.0, |(pos, origin)| pos.y - origin.y)
            });
            ui.data_mut(|data| data.insert_temp(drag_id, distance));
        }
        if handle.drag_stopped() {
            let delta = ui
                .data_mut(|data| data.remove_temp::<f32>(drag_id))
                .unwrap_or_default();
            if interactive {
                if delta > 48.0 && detent == Detent::Peek {
                    dragged_close = true;
                } else if delta < -36.0 {
                    next = detent.raised();
                } else if delta > 36.0 {
                    next = detent.lowered();
                }
            }
        } else if interactive && handle.clicked() {
            next = if detent == Detent::Full {
                Detent::Half
            } else {
                detent.raised()
            };
        }
        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        SheetResponse {
            close: interactive
                && (requested_close || dragged_close || backdrop.clicked() || escape),
            detent: next,
        }
    })
    .inner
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

pub fn resume_card(
    ui: &mut Ui,
    palette: crate::theme::Palette,
    title: &str,
    detail: &str,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 82.0), Sense::click());
    let painter = ui.painter_at(rect);
    let fill = if response.is_pointer_button_down_on() {
        crate::theme::mix(palette.accent_weak, palette.accent, 0.12)
    } else {
        palette.accent_weak
    };
    painter.rect_filled(rect, 16, fill);
    let action = Rect::from_center_size(
        rect.right_center() - egui::vec2(60.0, 0.0),
        egui::vec2(96.0, 44.0),
    );
    painter.rect_filled(action, 22, palette.accent);
    painter.text(
        action.center(),
        egui::Align2::CENTER_CENTER,
        "继续阅读",
        egui::FontId::proportional(15.0),
        palette.on_accent,
    );
    let mut content = rect.shrink2(egui::vec2(16.0, 12.0));
    content.max.x = (action.left() - 10.0).max(content.left());
    let mut body = ui.new_child(
        UiBuilder::new()
            .max_rect(content)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    body.set_clip_rect(content.intersect(ui.clip_rect()));
    body.spacing_mut().item_spacing.y = 5.0;
    body.add_space(4.0);
    body.add(
        egui::Label::new(RichText::new(title).size(17.0).strong().color(palette.ink))
            .truncate()
            .selectable(false),
    );
    body.add(
        egui::Label::new(RichText::new(detail).size(13.0).color(palette.accent))
            .truncate()
            .selectable(false),
    );
    response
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
    fn sheet_drag_uses_total_travel_even_when_the_finger_pauses() {
        let ctx = egui::Context::default();
        let safe = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 780.0));
        let top = sheet_rect(safe, 1.0, Detent::Half.height(safe)).top();
        let start = egui::pos2(180.0, top + 20.0);
        let end = start - egui::vec2(0.0, 95.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let draw = |events| {
            let mut result = Detent::Half;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(safe),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    result = sheet(
                        ctx,
                        safe,
                        1.0,
                        true,
                        egui::Visuals::light(),
                        crate::theme::Tokens::android(1.0),
                        Detent::Half,
                        |_| false,
                    )
                    .detent;
                },
            );
            result
        };
        draw(Vec::new());
        draw(Vec::new());
        draw(vec![egui::Event::PointerMoved(start), button(start, true)]);
        draw(vec![egui::Event::PointerMoved(end)]);
        draw(Vec::new());
        assert_eq!(draw(vec![button(end, false)]), Detent::Full);
    }

    #[test]
    fn selection_actions_fit_above_text_near_the_bottom_edge() {
        let safe = Rect::from_min_size(egui::pos2(0.0, 25.0), egui::vec2(360.0, 740.0));
        let selected = Rect::from_min_size(egui::pos2(5.0, 710.0), egui::vec2(50.0, 25.0));
        let menu = selection_menu_rect(safe, selected).unwrap();
        assert!(safe.contains_rect(menu));
        assert!(menu.bottom() < selected.top());
    }

    #[test]
    fn mobile_sheet_has_room_for_multiple_rows_inside_system_insets() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 800.0));
        let safe = content_rect(screen, [0, 114, 0, 72], 3.0);
        assert_eq!(safe.min.y, 38.0);
        assert_eq!(safe.max.y, 776.0);
        let taps = tap_rect(safe, true);
        assert_eq!(taps.top(), safe.top() + TOP_BAR_HEIGHT);
        assert_eq!(taps.bottom(), safe.bottom() - BOTTOM_BAR_HEIGHT);
        assert_eq!(
            sheet_rect(safe, 0.0, Detent::Full.height(safe)).top(),
            safe.bottom()
        );
        assert!(safe.contains_rect(sheet_rect(safe, 1.0, Detent::Full.height(safe))));
        assert_eq!(sheet_rect(safe, 1.0, 420.0).height(), 420.0);
        assert!(Detent::Peek.height(safe) < Detent::Half.height(safe));
        assert!(Detent::Half.height(safe) < Detent::Full.height(safe));

        let ctx = egui::Context::default();
        let mut viewport = Rect::NOTHING;
        for _ in 0..3 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    sheet(
                        ctx,
                        safe,
                        1.0,
                        true,
                        egui::Visuals::dark(),
                        crate::theme::Tokens::android(1.0),
                        Detent::Full,
                        |ui| {
                            assert!(ui.visuals().dark_mode);
                            ui.add_sized(
                                [ui.available_width(), 48.0],
                                egui::Label::new("Contents"),
                            );
                            ui.separator();
                            let scroller = egui::ScrollArea::vertical()
                                .max_height(ui.available_height())
                                .auto_shrink([false, false]);
                            let scroll = scroller.show_rows(ui, 48.0, 5000, |ui, rows| {
                                for row in rows {
                                    list_row(
                                        ui,
                                        row,
                                        "Chapter",
                                        Color32::BLACK,
                                        Color32::TRANSPARENT,
                                    );
                                }
                            });
                            viewport = scroll.inner_rect;
                            false
                        },
                    );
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
    fn landscape_sheet_and_toolbar_respect_side_navigation_and_cutout() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(840.0, 330.0));
        let safe = content_rect(screen, [75, 0, 126, 0], 3.0);
        assert_eq!(safe.left(), 25.0);
        assert_eq!(safe.right(), 798.0);
        let sheet = sheet_rect(safe, 1.0, Detent::Full.height(safe));
        assert!(safe.contains_rect(sheet));
        assert_eq!(sheet.width(), 600.0);
    }

    #[test]
    fn tapping_a_scrollable_sheet_row_activates_the_row() {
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
                    sheet(
                        ctx,
                        bounds,
                        1.0,
                        true,
                        egui::Visuals::light(),
                        crate::theme::Tokens::android(1.0),
                        Detent::Full,
                        |ui| {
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
                            false
                        },
                    );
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

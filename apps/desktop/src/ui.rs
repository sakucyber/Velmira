use eframe::egui::{self, Color32, Response, RichText, Ui};

use crate::theme::{mix, Palette, Tokens};

pub fn continue_reading(
    ui: &mut Ui,
    p: Palette,
    book: &vm_core::BookSummary,
    loc: vm_core::Loc,
    chinese: bool,
) -> Response {
    let (unit, name) = match book.format {
        vm_core::BookFormat::Cbz => ("页", "Page"),
        vm_core::BookFormat::Txt => ("节", "Part"),
        _ => ("章", "Chapter"),
    };
    let at = loc.chapter.saturating_add(1);
    let position = if chinese {
        format!("第 {at} {unit} / 共 {} {unit}", book.chapter_count)
    } else {
        format!("{name} {at} / {}", book.chapter_count)
    };
    let ratio = (at as f32 / book.chapter_count.max(1) as f32).clamp(0.01, 1.0);
    resume_card(ui, p, &book.title, &position, ratio, chinese)
}

pub fn resume_card(
    ui: &mut Ui,
    p: Palette,
    title: &str,
    position: &str,
    ratio: f32,
    chinese: bool,
) -> Response {
    use egui::{pos2, vec2, Align2, FontId, Rect, Stroke};
    let width = ui.available_width();
    let narrow = width < 400.0;
    let (rect, response) = ui.allocate_exact_size(
        vec2(width, if narrow { 84.0 } else { 98.0 }),
        egui::Sense::click(),
    );
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    let paint = ui.painter_at(rect);
    let active = response.hovered() || response.has_focus() || response.is_pointer_button_down_on();
    paint.rect_filled(
        rect,
        16,
        mix(p.accent_weak, p.accent, if active { 0.09 } else { 0.0 }),
    );
    let action = Rect::from_center_size(
        rect.right_center() - vec2(if narrow { 58.0 } else { 78.0 }, 0.0),
        vec2(if narrow { 92.0 } else { 112.0 }, 44.0),
    );
    paint.rect_filled(action, 22, p.accent);
    paint.text(
        action.center(),
        Align2::CENTER_CENTER,
        if chinese { "继续阅读" } else { "Resume" },
        FontId::proportional(15.0),
        p.on_accent,
    );
    let show_book = width > 480.0;
    if show_book {
        let spine = rect.left_center() + vec2(57.0, 5.0);
        for side in [-1.0f32, 1.0] {
            let top = spine + vec2(side * 29.0, -25.0);
            let bottom = top + vec2(0.0, 40.0);
            let page = [
                spine - vec2(0.0, 17.0),
                top,
                bottom,
                spine + vec2(0.0, 23.0),
            ];
            paint.add(egui::Shape::convex_polygon(
                page.to_vec(),
                p.surface,
                Stroke::new(1.4_f32, p.accent),
            ));
            for y in [-5.0, 2.0, 9.0] {
                paint.line_segment(
                    [
                        spine + vec2(side * 6.0, y),
                        spine + vec2(side * 22.0, y - 4.0),
                    ],
                    Stroke::new(1.4_f32, mix(p.surface, p.accent, 0.45)),
                );
            }
        }
        paint.line_segment(
            [spine + vec2(17.0, -23.0), spine + vec2(17.0, -9.0)],
            Stroke::new(4.0_f32, p.danger),
        );
    }
    let left = rect.left() + if show_book { 110.0 } else { 16.0 };
    let width = (action.left() - left - if narrow { 12.0 } else { 24.0 }).max(1.0);
    for (offset, text, color, size) in [
        (0.14, title, p.ink, if narrow { 17.0 } else { 20.0 }),
        (0.46, position, p.accent, 13.0),
    ] {
        let mut job = egui::text::LayoutJob::simple(
            text.to_owned(),
            FontId::proportional(size),
            color,
            width,
        );
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        paint.galley(
            pos2(left, rect.top() + offset * rect.height()),
            paint.layout_job(job),
            color,
        );
    }
    let bar = Rect::from_min_size(pos2(left, rect.bottom() - 18.0), vec2(width, 4.0));
    paint.rect_filled(bar, 2.0, mix(p.accent_weak, p.accent, 0.18));
    paint.rect_filled(
        Rect::from_min_size(bar.min, vec2(ratio * width, bar.height())),
        2.0,
        p.accent,
    );
    response
}

/// A thin progress track. `fraction` is clamped to `0..=1`.
#[cfg(not(target_os = "android"))]
pub fn progress_bar(ui: &mut Ui, palette: Palette, width: f32, fraction: f32) -> Response {
    let (track, response) = ui.allocate_exact_size(egui::vec2(width, 4.0), egui::Sense::hover());
    ui.painter().rect_filled(track, 2.0, palette.line);
    let filled = track.width() * fraction.clamp(0.0, 1.0);
    if filled > 0.5 {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(track.min, egui::vec2(filled, track.height())),
            2.0,
            palette.accent,
        );
    }
    response
}

/// A single-choice segmented control. Returns `true` when the selection moved.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    palette: Palette,
    tokens: Tokens,
    options: &[(T, &str)],
    selected: &mut T,
) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let visuals = &mut ui.visuals_mut().widgets;
        visuals.inactive.weak_bg_fill = palette.surface;
        visuals.inactive.bg_stroke = egui::Stroke::new(1.0_f32, palette.line);
        visuals.hovered.weak_bg_fill = palette.surface2;
        visuals.hovered.bg_stroke = egui::Stroke::new(1.0_f32, palette.line);
        visuals.active.weak_bg_fill = palette.accent_weak;
        visuals.active.bg_stroke = egui::Stroke::new(1.0_f32, palette.accent);
        #[cfg(target_os = "android")]
        let width = (ui.available_width() / options.len().max(1) as f32).max(tokens.touch_min);
        #[cfg(target_os = "android")]
        {
            ui.spacing_mut().button_padding.x = 4.0;
        }
        #[cfg(not(target_os = "android"))]
        let width = 0.0;
        for (value, label) in options {
            let is_selected = *value == *selected;
            let color = if is_selected {
                palette.accent
            } else {
                palette.ink
            };
            let button = egui::Button::selectable(is_selected, RichText::new(*label).color(color))
                .corner_radius(tokens.radius_sm)
                .min_size(egui::vec2(width, tokens.control_height));
            #[cfg(target_os = "android")]
            let button = button
                .fill(if is_selected {
                    palette.accent_weak
                } else {
                    palette.surface2
                })
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    if is_selected {
                        palette.accent
                    } else {
                        palette.surface
                    },
                ));
            let response = ui.add(button);
            if response.clicked() && !is_selected {
                *selected = *value;
                changed = true;
            }
        }
    });
    changed
}

pub fn card<R>(
    ui: &mut Ui,
    palette: Palette,
    tokens: Tokens,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<R> {
    egui::Frame::new()
        .fill(palette.surface)
        .stroke(egui::Stroke::new(1.0_f32, palette.line))
        .corner_radius(tokens.radius_md)
        .shadow(egui::epaint::Shadow {
            offset: [0, 4],
            blur: 14,
            spread: 0,
            color: Color32::from_black_alpha(tokens.card_shadow_alpha),
        })
        .inner_margin(egui::Margin::symmetric(16, 14))
        .show(ui, add_contents)
}

pub fn primary_button(ui: &mut Ui, palette: Palette, tokens: Tokens, label: &str) -> Response {
    ui.scope(|ui| {
        let foreground = if ui.is_enabled() {
            palette.on_accent
        } else {
            palette.muted
        };
        let visuals = &mut ui.visuals_mut().widgets;
        visuals.noninteractive.weak_bg_fill = palette.surface2;
        for (state, fill) in [
            (&mut visuals.inactive, palette.accent),
            (&mut visuals.hovered, mix(palette.accent, palette.ink, 0.09)),
            (&mut visuals.active, mix(palette.accent, palette.ink, 0.16)),
        ] {
            state.weak_bg_fill = fill;
            state.bg_stroke = egui::Stroke::new(1.0_f32, fill);
        }
        let response = ui.add_sized(
            [ui.available_width(), tokens.control_height],
            egui::Button::new(RichText::new(label).strong().color(foreground))
                .corner_radius(tokens.radius_sm),
        );
        if response.has_focus() {
            ui.painter().rect_stroke(
                response.rect.shrink(3.0),
                5,
                egui::Stroke::new(1.0_f32, palette.on_accent),
                egui::StrokeKind::Inside,
            );
        }
        response
    })
    .inner
}

#[cfg(not(target_os = "android"))]
pub fn secondary_button(ui: &mut Ui, palette: Palette, tokens: Tokens, label: &str) -> Response {
    ui.add_sized(
        [ui.available_width(), tokens.control_height],
        egui::Button::new(RichText::new(label).color(palette.ink)).corner_radius(tokens.radius_sm),
    )
}

pub fn disclosure<R>(
    ui: &mut Ui,
    title: &str,
    default_open: bool,
    add_contents: impl FnOnce(&mut Ui) -> R,
) {
    egui::CollapsingHeader::new(RichText::new(title).strong())
        .default_open(default_open)
        .show(ui, add_contents);
}

pub fn section_header(ui: &mut Ui, palette: Palette, title: &str, caption: Option<&str>) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(RichText::new(title).size(19.0).strong().color(palette.ink));
        if let Some(caption) = caption {
            ui.label(RichText::new(caption).size(13.0).color(palette.muted));
        }
    });
}

pub fn status_chip(ui: &mut Ui, palette: Palette, label: &str, healthy: bool) -> Response {
    let color = if healthy {
        palette.success
    } else {
        palette.danger
    };
    let fill = if healthy {
        palette.accent_weak
    } else {
        mix(palette.surface, palette.danger, 0.12)
    };
    chip(ui, label, color, fill)
}

#[cfg(not(target_os = "android"))]
pub fn neutral_chip(ui: &mut Ui, palette: Palette, label: &str) {
    chip(ui, label, palette.muted, palette.surface2);
}

fn chip(ui: &mut Ui, label: &str, foreground: Color32, background: Color32) -> Response {
    egui::Frame::new()
        .fill(background)
        .corner_radius(12)
        .inner_margin(egui::Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.add(egui::Label::new(RichText::new(label).size(12.0).color(foreground)).extend());
        })
        .response
}

#[cfg(not(target_os = "android"))]
pub fn metric_card(
    ui: &mut Ui,
    palette: Palette,
    tokens: Tokens,
    title: &str,
    value: &str,
    detail: &str,
    healthy: bool,
) -> Response {
    card(ui, palette, tokens, |ui| {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(title).size(12.0).color(palette.muted));
                ui.label(RichText::new(value).size(22.0).strong().color(palette.ink));
                ui.label(RichText::new(detail).size(11.0).color(palette.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                status_chip(ui, palette, if healthy { "可用" } else { "异常" }, healthy);
            });
        });
    })
    .response
}

pub fn empty_state(ui: &mut Ui, palette: Palette, title: &str, message: &str) {
    const HORIZONTAL_MARGIN: i8 = 24;
    let width = (ui.available_width().min(440.0) - f32::from(HORIZONTAL_MARGIN) * 2.0).max(0.0);
    egui::Frame::new()
        .fill(palette.surface)
        .stroke(egui::Stroke::new(1.0_f32, palette.line))
        .corner_radius(14)
        .inner_margin(egui::Margin::symmetric(HORIZONTAL_MARGIN, 32))
        .show(ui, |ui| {
            ui.set_width(width);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(title).size(18.0).strong().color(palette.ink));
                ui.add(
                    egui::Label::new(RichText::new(message).size(13.0).color(palette.muted)).wrap(),
                );
            });
        });
}

#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug)]
pub struct BookCardMetrics {
    pub width: f32,
    pub height: f32,
    pub cover: egui::Vec2,
}

#[cfg(not(target_os = "android"))]
impl BookCardMetrics {
    pub fn new(width: f32) -> Self {
        let cover = egui::vec2(width, width * 1.5);
        Self {
            width,
            height: cover.y + 64.0,
            cover,
        }
    }
}

#[cfg(not(target_os = "android"))]
pub fn book_card(
    ui: &mut Ui,
    palette: Palette,
    tokens: Tokens,
    title: &str,
    meta: &str,
    progress: Option<f32>,
    cover: impl FnOnce(&mut Ui),
) -> Response {
    let metrics = BookCardMetrics::new(ui.available_width().clamp(88.0, 176.0));
    let _ = metrics.cover;
    ui.allocate_ui_with_layout(
        egui::vec2(metrics.width, metrics.height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_min_size(egui::vec2(metrics.width, metrics.height));
            cover(ui);
            let response = ui.add_sized(
                [metrics.width, 24.0],
                egui::Button::new(RichText::new(title).size(14.0).color(palette.ink))
                    .truncate()
                    .frame(false),
            );
            ui.add_sized(
                [metrics.width, 18.0],
                egui::Label::new(RichText::new(meta).size(11.0).color(palette.muted)).truncate(),
            );
            let (track, _) =
                ui.allocate_exact_size(egui::vec2(metrics.width, 4.0), egui::Sense::hover());
            ui.painter().rect_filled(track, 2.0, palette.line);
            if let Some(progress) = progress {
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        track.min,
                        egui::vec2(track.width() * progress.clamp(0.0, 1.0), track.height()),
                    ),
                    2.0,
                    palette.accent,
                );
            }
            let _ = tokens;
            response
        },
    )
    .inner
}

#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavAction {
    Library,
    Preferences,
    ReadingAi,
    Drama,
    Models,
    Settings,
    Plugins,
    About,
}

#[cfg(not(target_os = "android"))]
fn nav_icon(painter: &egui::Painter, action: NavAction, color: Color32, center: egui::Pos2) {
    let stroke = egui::Stroke::new(1.6_f32, color);
    let point = |x, y| center + egui::vec2(x, y);
    let line = |points: &[(f32, f32)]| {
        painter.add(egui::Shape::line(
            points.iter().map(|&(x, y)| point(x, y)).collect(),
            stroke,
        ));
    };
    match action {
        NavAction::Library => {
            for offset in [-7.0, -1.5] {
                painter.rect_stroke(
                    egui::Rect::from_min_size(point(offset, -7.5), egui::vec2(4.5, 15.0)),
                    1,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
            line(&[(5.0, -7.0), (8.5, 7.0)]);
        }
        NavAction::ReadingAi => {
            line(&[
                (0.0, -8.0),
                (2.4, -2.4),
                (8.0, 0.0),
                (2.4, 2.4),
                (0.0, 8.0),
                (-2.4, 2.4),
                (-8.0, 0.0),
                (-2.4, -2.4),
                (0.0, -8.0),
            ]);
        }
        NavAction::Drama => {
            painter.rect_stroke(
                egui::Rect::from_center_size(center, egui::vec2(18.0, 15.0)),
                3,
                stroke,
                egui::StrokeKind::Inside,
            );
            line(&[(-2.0, -3.5), (4.0, 0.0), (-2.0, 3.5), (-2.0, -3.5)]);
        }
        NavAction::Models => {
            line(&[(-6.0, 3.5), (0.0, -5.0), (6.0, 3.5)]);
            painter.circle_filled(point(0.0, -5.0), 2.4, color);
            painter.circle_filled(point(-6.0, 3.5), 2.4, color);
            painter.circle_filled(point(6.0, 3.5), 2.4, color);
        }
        NavAction::Preferences => {
            for (y, x) in [(-6.0, -3.0), (0.0, 4.0), (6.0, -1.0)] {
                line(&[(-8.0, y), (8.0, y)]);
                painter.circle_filled(point(x, y), 2.5, color);
            }
        }
        NavAction::Plugins => {
            for (x, y) in [(-5.0, -5.0), (5.0, -5.0), (-5.0, 5.0), (5.0, 5.0)] {
                painter.rect_stroke(
                    egui::Rect::from_center_size(center + egui::vec2(x, y), egui::vec2(7.0, 7.0)),
                    1,
                    stroke,
                    egui::StrokeKind::Inside,
                );
            }
        }
        NavAction::Settings => {
            line(&[(-7.0, -3.5), (7.0, -3.5), (3.5, -7.0)]);
            line(&[(7.0, 3.5), (-7.0, 3.5), (-3.5, 7.0)]);
        }
        NavAction::About => {
            painter.circle_stroke(center, 8.0, stroke);
            painter.circle_filled(point(0.0, -3.5), 1.1, color);
            line(&[(0.0, -0.5), (0.0, 4.0)]);
        }
    }
}

#[cfg(not(target_os = "android"))]
const NAV_ITEM_HEIGHT: f32 = 38.0;
#[cfg(not(target_os = "android"))]
const NAV_INDICATOR_HEIGHT: f32 = 20.0;

#[cfg(not(target_os = "android"))]
fn nav_item_width(expansion: f32) -> f32 {
    52.0 + (168.0 - 52.0) * expansion
}

#[cfg(not(target_os = "android"))]
fn nav_indicator_rect(x: f32, y: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(x + 3.0, y + (NAV_ITEM_HEIGHT - NAV_INDICATOR_HEIGHT) * 0.5),
        egui::vec2(3.0, NAV_INDICATOR_HEIGHT),
    )
}

#[cfg(not(target_os = "android"))]
pub fn nav_rail(
    ui: &mut Ui,
    palette: Palette,
    tokens: Tokens,
    active: NavAction,
    expansion: f32,
    chinese: bool,
    toggle: &mut bool,
) -> Option<NavAction> {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        nav_rows(ui, palette, tokens, active, expansion, chinese, toggle)
    })
    .inner
}

#[cfg(not(target_os = "android"))]
fn nav_rows(
    ui: &mut Ui,
    palette: Palette,
    tokens: Tokens,
    active: NavAction,
    expansion: f32,
    chinese: bool,
    toggle: &mut bool,
) -> Option<NavAction> {
    let items = [
        (NavAction::Library, "书架", "Library"),
        (NavAction::ReadingAi, "阅读 AI", "Reading AI"),
        (NavAction::Drama, "小说转漫剧", "Novel to video"),
        (NavAction::Settings, "设置", "Settings"),
    ];
    let mut selected = None;
    let item_width = nav_item_width(expansion).min(ui.available_width());
    let (control_row, _) = ui.allocate_exact_size(
        egui::vec2(item_width, NAV_ITEM_HEIGHT),
        egui::Sense::hover(),
    );
    let toggle_x = egui::lerp(
        control_row.center().x..=control_row.right() - 18.0,
        expansion,
    );
    let toggle_rect = egui::Rect::from_center_size(
        egui::pos2(toggle_x, control_row.center().y),
        egui::vec2(30.0, 30.0),
    );
    let expanded = expansion > 0.5;
    let name = match (chinese, expanded) {
        (true, true) => "收起导航栏",
        (true, false) => "展开导航栏",
        (false, true) => "Collapse navigation",
        (false, false) => "Expand navigation",
    };
    let response = ui.interact(
        toggle_rect,
        ui.id().with("nav-toggle"),
        egui::Sense::click(),
    );
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), name));
    let response = response.on_hover_text(name);
    if response.clicked() {
        *toggle = true;
    }
    if response.is_pointer_button_down_on() || response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(toggle_rect, tokens.radius_sm, palette.surface2);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            toggle_rect,
            tokens.radius_sm,
            egui::Stroke::new(1.0_f32, palette.accent),
            egui::StrokeKind::Inside,
        );
    }
    let center = toggle_rect.center();
    let stroke = egui::Stroke::new(1.4_f32, palette.muted);
    ui.painter().rect_stroke(
        egui::Rect::from_center_size(center, egui::vec2(16.0, 14.0)),
        2,
        stroke,
        egui::StrokeKind::Inside,
    );
    ui.painter().line_segment(
        [
            center + egui::vec2(-2.0, -6.0),
            center + egui::vec2(-2.0, 6.0),
        ],
        stroke,
    );
    let (edge, point) = if expanded { (5.0, 1.0) } else { (1.0, 5.0) };
    ui.painter().add(egui::Shape::line(
        vec![
            center + egui::vec2(edge, -3.0),
            center + egui::vec2(point, 0.0),
            center + egui::vec2(edge, 3.0),
        ],
        stroke,
    ));
    ui.add_space(tokens.space_xs);
    let top = ui.cursor().min.y;
    let left = ui.cursor().min.x;
    let active_index = items
        .iter()
        .position(|(action, _, _)| *action == active)
        .unwrap_or(0) as f32;
    let indicator_y = ui.ctx().animate_value_with_time(
        ui.id().with("nav-indicator"),
        active_index * (NAV_ITEM_HEIGHT + ui.spacing().item_spacing.y),
        tokens.motion_panel as f32,
    );
    for (action, zh, en) in items {
        let is_active = action == active;
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(item_width, NAV_ITEM_HEIGHT),
            egui::Sense::click(),
        );
        let label = if chinese { zh } else { en };
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                is_active,
                label,
            )
        });
        let hit_rect = rect.shrink2(egui::vec2(1.0, 0.0));
        let hovered = response.hovered();
        if hovered || response.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(hit_rect, tokens.radius_sm, palette.surface2);
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                hit_rect,
                tokens.radius_sm,
                egui::Stroke::new(1.0_f32, palette.accent),
                egui::StrokeKind::Inside,
            );
        }
        let color = if is_active {
            palette.accent
        } else if hovered {
            palette.ink
        } else {
            palette.muted
        };
        let icon_center = egui::pos2(rect.left() + 26.0, rect.center().y);
        nav_icon(ui.painter(), action, color, icon_center);
        if expansion > 0.2 {
            let painter = ui.painter().with_clip_rect(rect.shrink(2.0));
            let opacity = ((expansion - 0.2) / 0.55).clamp(0.0, 1.0);
            painter.text(
                egui::pos2(rect.left() + 46.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                label,
                egui::FontId::proportional(13.0),
                color.gamma_multiply(opacity),
            );
        }
        if response.clicked() {
            selected = Some(action);
        }
        if expansion < 0.85 {
            response.on_hover_text(label);
        }
    }
    ui.painter().rect_filled(
        nav_indicator_rect(left, top + indicator_y),
        2,
        palette.accent,
    );
    selected
}

#[cfg(not(target_os = "android"))]
pub fn validation_page(ui: &mut Ui, night: bool) {
    let palette = crate::theme::palette(night);
    let tokens = Tokens::desktop();
    section_header(
        ui,
        palette,
        "Velmira UI 验证",
        Some("Token · 固定卡片 · 状态组件"),
    );
    ui.add_space(tokens.space_xs);
    ui.horizontal_wrapped(|ui| {
        let _ = primary_button(ui, palette, tokens, "主要操作").clicked();
        let _ = secondary_button(ui, palette, tokens, "次要操作").clicked();
        status_chip(ui, palette, "模型可用", true);
    });
    ui.add_space(tokens.space_md);
    ui.horizontal_top(|ui| {
        metric_card(
            ui,
            palette,
            tokens,
            "Gemini",
            "99.2%",
            "平均 1.8 秒 · 并发 0",
            true,
        );
        metric_card(
            ui,
            palette,
            tokens,
            "MOSS",
            "冷却中",
            "最近失败：工作流节点",
            false,
        );
    });
    ui.add_space(tokens.space_lg);
    ui.horizontal_top(|ui| {
        book_card(
            ui,
            palette,
            tokens,
            "固定行高书籍",
            "EPUB · 12 章",
            Some(0.42),
            |ui| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(120.0, 180.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 10, palette.accent_weak);
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "封面",
                    egui::FontId::proportional(16.0),
                    palette.accent,
                );
            },
        );
        empty_state(
            ui,
            palette,
            "还没有书籍",
            "导入 TXT、EPUB、FB2 或 CBZ 开始阅读。",
        );
    });
    ui.add_space(tokens.space_xl);
}

pub struct Guide {
    step: usize,
    finished: bool,
}

impl Guide {
    pub fn new(finished: bool) -> Self {
        Self { step: 0, finished }
    }
    pub fn done(&self) -> bool {
        self.finished
    }
    pub fn restart(&mut self) {
        self.step = 0;
        self.finished = false;
    }

    pub fn show(&mut self, root: &mut egui::Ui, chinese: bool) {
        let ctx = root.ctx().clone();
        if self.finished {
            return;
        }
        let p = crate::theme::palette(ctx.style().visuals.dark_mode);
        let text = |zh: &'static str, en: &'static str| if chinese { zh } else { en };
        let pages=[
            (text("让书架从一本书开始","Start with a book"),
             text("点「导入书籍」选择 TXT、EPUB、FB2 或 CBZ。大文本会先征得确认，再分段存入本机，离线也能接着读。",
             "Import a TXT, EPUB, FB2 or CBZ. Confirm large text imports once, then read offline from your local library.")),
            (text("读到哪里，记到哪里","Keep your place"),
             if cfg!(target_os="android"){
                 "轻点左右两侧翻页，点中间打开工具栏。长按选择文字，添加笔记或书签。"
             }else{
                 text("点击页面两侧翻页，按 T 打开目录、F 搜索、B 加书签。拖选文字就能做批注。可在设置开启交互式终端。","Click page edges to turn. T opens contents, F searches, B bookmarks. Drag to annotate. Enable the interactive CLI in Settings.")
             }),
            (text("边读边看故事","Bring the story to life"),
             text("在设置中配置云端服务。授权后点按人物或地点即可查看卡片。打开自动漫画、短剧或漫剧，左边读原文，右边看生成进度。",
             "Set up your cloud service and opt in to reading cards. Open automatic comics or a short episode to see the story and preview side by side.")),
        ];
        let height = root.available_height();
        egui::ScrollArea::vertical()
            .id_salt("first-run")
            .show(root, |ui| {
                ui.add_space(((height - 400.0) * 0.36).max(0.0));
                ui.vertical_centered(|ui| {
                    let width = ui.available_width().min(502.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(width);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new("Velmira").size(18.0).strong().color(p.accent),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button(text("跳过", "Skip")).clicked() {
                                            self.finished = true;
                                        }
                                    },
                                );
                            });
                            ui.add_space(10.0);
                            let height = (ctx.screen_rect().height() * 0.20).clamp(54.0, 118.0);
                            let (r, _) = ui.allocate_exact_size(
                                egui::vec2(width, height),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter_at(r);
                            painter.rect_filled(r, 12, p.accent_weak);
                            let center = r.center();
                            let unit = (height / 100.0).min(width / 260.0);
                            let point = |x, y| center + egui::vec2(x, y) * unit;
                            let box_at = |x, y, w, h| {
                                egui::Rect::from_center_size(point(x, y), egui::vec2(w, h) * unit)
                            };
                            for i in 0..3 {
                                painter.circle_filled(
                                    point(-118.0 + i as f32 * 104.0, 57.0),
                                    unit * (56.0 + i as f32 * 10.0),
                                    mix(p.accent, p.accent_weak, 0.70 + i as f32 * 0.08),
                                );
                            }
                            painter.circle_filled(
                                point(79.0, -23.0),
                                unit * 12.0,
                                Color32::from_rgb(224, 145, 99),
                            );
                            for side in [-1.0, 1.0] {
                                painter.rect_filled(
                                    box_at(side * 33.0, 3.0, 66.0, 67.0),
                                    4,
                                    p.accent,
                                );
                                painter.rect_filled(
                                    box_at(side * 31.0, 0.0, 61.0, 64.0),
                                    4,
                                    p.surface,
                                );
                                for n in 0..6 {
                                    if self.step == 2 && side > 0.0 {
                                        continue;
                                    }
                                    let y = -20.0 + n as f32 * 8.0;
                                    let length = if n == 5 { 38.0 } else { 53.0 };
                                    painter.line_segment(
                                        [point(side * 10.0, y), point(side * length, y)],
                                        egui::Stroke::new(
                                            1.8_f32 * unit,
                                            if self.step == 1 && n == 2 {
                                                p.accent
                                            } else {
                                                p.line
                                            },
                                        ),
                                    );
                                }
                            }
                            if self.step == 2 {
                                painter.rect_filled(box_at(30.0, 0.0, 46.0, 50.0), 3, p.accent);
                                painter.add(egui::Shape::convex_polygon(
                                    vec![point(25.0, -9.0), point(39.0, 0.0), point(25.0, 9.0)],
                                    p.on_accent,
                                    egui::Stroke::NONE,
                                ));
                            }
                            painter.rect_filled(
                                box_at(-41.0, -24.0, 9.0, 24.0),
                                1,
                                Color32::from_rgb(204, 107, 83),
                            );
                            ui.add_space(13.0);
                            ui.label(
                                RichText::new(pages[self.step].0)
                                    .size(22.0)
                                    .strong()
                                    .color(p.ink),
                            );
                            ui.add_space(5.0);
                            ui.label(RichText::new(pages[self.step].1).size(15.0).color(p.muted));
                            ui.add_space(16.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!("0{} / 03", self.step + 1))
                                        .color(p.muted),
                                );
                                ui.add_space(
                                    (ui.available_width()
                                        - if self.step > 0 { 202.0 } else { 116.0 })
                                    .max(0.0),
                                );
                                if self.step > 0 && ui.button(text("上一步", "Back")).clicked() {
                                    self.step -= 1;
                                }
                                let last = self.step + 1 == pages.len();
                                let label = if last {
                                    text("开始阅读", "Start reading")
                                } else {
                                    text("下一步", "Next")
                                };
                                if ui
                                    .add_sized(
                                        [104.0, 40.0],
                                        egui::Button::new(RichText::new(label).color(p.on_accent))
                                            .fill(p.accent),
                                    )
                                    .clicked()
                                {
                                    if last {
                                        self.finished = true;
                                    } else {
                                        self.step += 1;
                                    }
                                }
                            });
                        },
                    );
                });
            });
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.finished = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapsed_nav_fits_its_inner_width() {
        assert_eq!(nav_item_width(0.0), 52.0);
        assert_eq!(nav_item_width(1.0), 168.0);
    }

    #[test]
    fn nav_indicator_stays_inside_its_row() {
        let row = egui::Rect::from_min_size(
            egui::pos2(10.0, 20.0),
            egui::vec2(nav_item_width(1.0), NAV_ITEM_HEIGHT),
        );
        let indicator = nav_indicator_rect(row.min.x, row.min.y);
        assert_eq!(indicator.height(), NAV_INDICATOR_HEIGHT);
        assert!(indicator.left() > row.left());
        assert!(indicator.right() < row.right());
        assert!(indicator.top() > row.top());
        assert!(indicator.bottom() < row.bottom());
    }

    #[test]
    fn collapsed_rail_ai_and_video_use_the_same_icon_column() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(72.0, 460.0));
        let render = |events| {
            let mut selected = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        selected = nav_rail(
                            ui,
                            crate::theme::palette(false),
                            Tokens::desktop(),
                            NavAction::Library,
                            0.0,
                            false,
                            &mut false,
                        );
                    });
                },
            );
            selected
        };
        render(vec![]);
        for (y, expected) in [(114.0, NavAction::ReadingAi), (156.0, NavAction::Drama)] {
            let position = egui::pos2(34.0, y);
            let button = |pressed| egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![egui::Event::PointerMoved(position), button(true)]);
            assert_eq!(render(vec![button(false)]), Some(expected));
        }
    }

    #[test]
    fn book_cards_have_stable_virtual_scroll_metrics() {
        let metrics = BookCardMetrics::new(120.0);
        assert_eq!(metrics.cover, egui::vec2(120.0, 180.0));
        assert_eq!(metrics.height, 244.0);
    }

    #[test]
    fn touch_tokens_scale_with_device_density() {
        let normal = Tokens::android(1.0);
        let dense = Tokens::android(2.0);
        assert_eq!(normal.touch_min, 44.0);
        assert_eq!(dense.touch_min, 88.0);
        assert!(dense.motion_panel > Tokens::desktop().motion_panel);
        assert!(dense.card_shadow_alpha < Tokens::desktop().card_shadow_alpha);
    }

    #[test]
    fn validation_page_uses_the_shared_visual_language() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 720.0));
        let mut shapes = 0;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| validation_page(ui, false));
                shapes = ctx.graphics(|graphics| {
                    graphics
                        .get(egui::LayerId::background())
                        .map_or(0, |paint| paint.next_idx().0)
                });
            },
        );
        assert!(
            shapes > 20,
            "expected composed validation UI, got {shapes} shapes"
        );
    }
}

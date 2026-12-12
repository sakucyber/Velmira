use eframe::egui::{self, Color32, Response, RichText, Ui};

use crate::theme::{mix, Palette, Tokens};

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
        (NavAction::Preferences, "阅读设置", "Reading"),
        (NavAction::Models, "模型与连接", "Models"),
        (NavAction::Settings, "界面与同步", "Interface & sync"),
        (NavAction::Plugins, "插件", "Plugins"),
        (NavAction::About, "关于", "About"),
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

use eframe::egui::{self, Color32, RichText};
use serde::{Deserialize, Serialize};

use crate::theme;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageStyle {
    Scroll,
    #[default]
    Page,
    Continuous,
}

/// Line spacing of the reader page. Persisted by name so old preference files
/// keep working and future variants can be added without a migration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LineSpacing {
    Compact,
    #[default]
    Normal,
    Loose,
}

impl LineSpacing {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Compact, "紧凑"),
        (Self::Normal, "标准"),
        (Self::Loose, "宽松"),
    ];

    /// Multiplier applied to the font size to get the line height.
    pub fn factor(self) -> f32 {
        match self {
            Self::Compact => 1.38,
            Self::Normal => 1.55,
            Self::Loose => 1.85,
        }
    }
}

/// Column width of the reader page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageWidth {
    Narrow,
    #[default]
    Medium,
    Wide,
}

impl PageWidth {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Narrow, "窄"),
        (Self::Medium, "中"),
        (Self::Wide, "宽"),
    ];

    /// Characters per column, before clamping to the readable pixel range.
    pub fn em(self) -> f32 {
        match self {
            Self::Narrow => 30.0,
            Self::Medium => 39.0,
            Self::Wide => 48.0,
        }
    }

    /// Readable column width range in points.
    pub fn clamp(self) -> (f32, f32) {
        match self {
            Self::Narrow => (480.0, 720.0),
            Self::Medium => (610.0, 950.0),
            Self::Wide => (720.0, 1180.0),
        }
    }
}

pub enum Action {
    Font(f32),
    Paper(String),
    PageStyle(PageStyle),
    #[cfg(not(target_os = "android"))]
    FitWidth(bool),
    LineSpacing(LineSpacing),
    PageWidth(PageWidth),
}

pub const MIN_FONT: f32 = 12.0;
pub const MAX_FONT: f32 = 48.0;
pub const DEFAULT_FONT: f32 = 19.0;

/// Snap a font size to the 0.1 px grid the stepper and slider both use.
pub fn snap_font(size: f32) -> f32 {
    if size.is_finite() {
        (size.clamp(MIN_FONT, MAX_FONT) * 10.0).round() / 10.0
    } else {
        DEFAULT_FONT
    }
}

pub fn font_label(size: f32) -> String {
    if (size - size.round()).abs() < 0.05 {
        format!("{:.0} px", size.round())
    } else {
        format!("{:.1} px", size)
    }
}

#[cfg(not(target_os = "android"))]
fn theme_card(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    label: &str,
    value: &str,
    swatch: Color32,
    text: Color32,
    selected: bool,
) -> Option<String> {
    let mut chosen = None;
    let card_width = 92.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(card_width, 78.0), egui::Sense::click());
    ui.painter().rect_filled(rect, 10, palette.surface);
    ui.painter().rect_stroke(
        rect,
        10,
        egui::Stroke::new(
            if selected { 2.0_f32 } else { 1.0_f32 },
            if selected {
                palette.accent
            } else {
                palette.line
            },
        ),
        egui::StrokeKind::Inside,
    );
    let preview = egui::Rect::from_min_size(
        rect.min + egui::vec2(8.0, 8.0),
        egui::vec2(card_width - 16.0, 42.0),
    );
    ui.painter().rect_filled(preview, 7, swatch);
    for (y, width) in [(17.0, 30.0_f32), (27.0, 46.0)] {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                preview.min + egui::vec2(10.0, y),
                egui::vec2(width.min(preview.width() - 20.0), 3.0),
            ),
            2,
            text,
        );
    }
    ui.painter().text(
        rect.center() + egui::vec2(0.0, 29.0),
        egui::Align2::CENTER_CENTER,
        label,
        egui::FontId::proportional(11.0),
        palette.muted,
    );
    if response.clicked() {
        chosen = Some(value.to_owned());
    }
    chosen
}

fn theme_cards(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    night: bool,
    paper: &Option<String>,
) -> Option<String> {
    let mut action = None;
    ui.horizontal(|ui| {
        for (label, value, swatch, text) in [
            (
                "浅色",
                "light",
                Color32::from_rgb(248, 246, 239),
                Color32::from_rgb(108, 102, 93),
            ),
            (
                "棕褐",
                "paper",
                Color32::from_rgb(216, 194, 164),
                Color32::from_rgb(106, 81, 55),
            ),
            (
                "深色",
                "dark",
                Color32::from_rgb(16, 21, 19),
                Color32::from_rgb(216, 213, 207),
            ),
        ] {
            #[cfg(target_os = "android")]
            {
                let current = paper
                    .as_deref()
                    .unwrap_or(if night { "dark" } else { "paper" });
                let width = (ui.max_rect().width() - 2.0 * ui.spacing().item_spacing.x) / 3.0;
                let selected = current == value;
                let border = if selected {
                    palette.accent
                } else {
                    palette.line
                };
                let button =
                    egui::Button::new(RichText::new(label).size(15.0).strong().color(text))
                        .fill(swatch)
                        .stroke(egui::Stroke::new(
                            if selected { 2.5 } else { 1.0_f32 },
                            border,
                        ))
                        .corner_radius(12);
                if ui.add_sized([width, 52.0], button).clicked() {
                    action = Some(value.to_owned());
                }
            }
            #[cfg(not(target_os = "android"))]
            if let Some(chosen) = theme_card(
                ui,
                palette,
                label,
                value,
                swatch,
                text,
                paper
                    .as_deref()
                    .unwrap_or(if night { "dark" } else { "light" })
                    == value,
            ) {
                action = Some(chosen);
            }
        }
    });
    action
}

#[cfg(not(target_os = "android"))]
fn caption(ui: &mut egui::Ui, palette: theme::Palette, label: &str) {
    ui.label(RichText::new(label).size(12.0).color(palette.muted));
}

#[cfg(not(target_os = "android"))]
fn shortcut_hint(ui: &mut egui::Ui, palette: theme::Palette, chinese: bool) {
    // The bundled CJK font has no arrow glyphs, so the hint spells the keys out.
    let hint = if chinese {
        "左右方向键 翻页 · 空格 下一页 · T 目录 · F 搜索 · B 书签\n浮层打开时暂停快捷键。"
    } else {
        "Left/Right turn · Space next · T contents · F search · B bookmark\nShortcuts pause while this panel is open."
    };
    ui.add(egui::Label::new(RichText::new(hint).size(12.0).color(palette.muted)).wrap());
}

/// `ui::segmented` lays its buttons out along the parent's layout direction, so
/// it always needs a horizontal wrapper.
#[cfg(not(target_os = "android"))]
fn choice_row<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    tokens: theme::Tokens,
    options: &[(T, &str)],
    selected: &mut T,
) -> bool {
    ui.horizontal(|ui| crate::ui::segmented(ui, palette, tokens, options, selected))
        .inner
}

#[cfg(target_os = "android")]
fn font_controls(ui: &mut egui::Ui, palette: theme::Palette, size: &mut f32) -> bool {
    let old = *size;
    ui.horizontal(|ui| {
        ui.spacing_mut().button_padding.x = 6.0;
        ui.label(RichText::new("字号").size(15.0).color(palette.ink));
        ui.label(
            RichText::new(font_label(*size))
                .size(15.0)
                .strong()
                .color(palette.accent),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(
                    *size != DEFAULT_FONT,
                    egui::Button::new(RichText::new("恢复默认").color(palette.accent)).frame(false),
                )
                .clicked()
            {
                *size = DEFAULT_FONT;
            }
        });
    });
    ui.horizontal(|ui| {
        let button = |ui: &mut egui::Ui, label, enabled| {
            ui.add_enabled(
                enabled,
                egui::Button::new(RichText::new(label).size(19.0).color(palette.ink))
                    .fill(palette.surface2)
                    .corner_radius(12)
                    .min_size(egui::vec2(48.0, 44.0)),
            )
            .clicked()
        };
        if button(ui, "A-", *size > MIN_FONT) {
            *size = snap_font(*size - 1.0);
        }
        ui.spacing_mut().slider_width =
            (ui.available_width() - 48.0 - 2.0 * ui.spacing().item_spacing.x).max(44.0);
        ui.visuals_mut().widgets.inactive.bg_fill = palette.line;
        ui.visuals_mut().selection.bg_fill = palette.accent;
        let mut tenths = (*size * 10.0).round() as i32;
        if ui
            .add(
                egui::Slider::new(&mut tenths, 120..=480)
                    .show_value(false)
                    .trailing_fill(true),
            )
            .changed()
        {
            *size = tenths as f32 / 10.0;
        }
        if button(ui, "A+", *size < MAX_FONT) {
            *size = snap_font(*size + 1.0);
        }
    });
    *size != old
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut egui::Ui,
    night: bool,
    #[cfg(not(target_os = "android"))] chinese: bool,
    font_size: &mut f32,
    paper: &mut Option<String>,
    page_style: &mut PageStyle,
    #[cfg(not(target_os = "android"))] fit_width: &mut bool,
    line_spacing: &mut LineSpacing,
    page_width: &mut PageWidth,
) -> Option<Action> {
    let palette = theme::palette(night);
    #[cfg(not(target_os = "android"))]
    let tokens = theme::Tokens::desktop();
    #[cfg(target_os = "android")]
    let tokens = theme::Tokens::android(1.0);
    let mut action = theme_cards(ui, palette, night, paper).map(Action::Paper);
    #[cfg(target_os = "android")]
    if font_controls(ui, palette, font_size) {
        action = Some(Action::Font(*font_size));
    }
    #[cfg(not(target_os = "android"))]
    {
        ui.horizontal(|ui| {
            ui.label(RichText::new("12 – 48 px").color(palette.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(font_label(*font_size)).color(palette.accent));
            });
        });
        ui.horizontal(|ui| {
            let mut step = ((*font_size - MIN_FONT) * 10.0).round().clamp(0.0, 360.0) as i32;
            let width = (ui.available_width() - 104.0).max(80.0);
            ui.spacing_mut().slider_width = width;
            ui.visuals_mut().widgets.inactive.bg_fill = palette.line;
            ui.visuals_mut().selection.bg_fill = palette.accent;
            let changed = ui
                .add_sized(
                    [width, tokens.control_height],
                    egui::Slider::new(&mut step, 0..=360)
                        .step_by(1.0)
                        .trailing_fill(true)
                        .show_value(false),
                )
                .changed();
            if changed {
                *font_size = MIN_FONT + step as f32 / 10.0;
                action = Some(Action::Font(*font_size));
            }
            if ui.button("恢复默认").clicked() {
                *font_size = DEFAULT_FONT;
                action = Some(Action::Font(DEFAULT_FONT));
            }
        });
    }
    #[cfg(not(target_os = "android"))]
    caption(ui, palette, "翻页方式");
    #[cfg(target_os = "android")]
    let modes = [
        (PageStyle::Page, "左右"),
        (PageStyle::Scroll, "上下"),
        (PageStyle::Continuous, "连续"),
    ];
    #[cfg(not(target_os = "android"))]
    let modes = [
        (PageStyle::Page, "左右翻页"),
        (PageStyle::Scroll, "上下翻页"),
        (PageStyle::Continuous, "连续滚动"),
    ];
    #[cfg(target_os = "android")]
    let changed = crate::mobile_ui::choice_row(ui, palette, tokens, "翻页", &modes, page_style);
    #[cfg(not(target_os = "android"))]
    let changed = choice_row(ui, palette, tokens, &modes, page_style);
    if changed {
        action = Some(Action::PageStyle(*page_style));
    }
    #[cfg(not(target_os = "android"))]
    ui.horizontal(|ui| {
        if ui.selectable_value(fit_width, false, "适页").changed() {
            action = Some(Action::FitWidth(false));
        }
        if ui.selectable_value(fit_width, true, "适宽").changed() {
            action = Some(Action::FitWidth(true));
        }
    });
    #[cfg(target_os = "android")]
    {
        if crate::mobile_ui::choice_row(
            ui,
            palette,
            tokens,
            "行距",
            &LineSpacing::ALL,
            line_spacing,
        ) {
            action = Some(Action::LineSpacing(*line_spacing));
        }
        if crate::mobile_ui::choice_row(ui, palette, tokens, "页宽", &PageWidth::ALL, page_width)
        {
            action = Some(Action::PageWidth(*page_width));
        }
        let hint = match page_style {
            PageStyle::Page => "左右滑动翻页，轻点中央打开工具栏",
            PageStyle::Scroll => "上下滑动翻页，轻点中央打开工具栏",
            PageStyle::Continuous => "上下滑动阅读，到章末再上滑进入下一章",
        };
        ui.add_space(4.0);
        ui.label(RichText::new(hint).size(13.0).color(palette.muted));
    }
    #[cfg(not(target_os = "android"))]
    {
        caption(ui, palette, "行距");
        if choice_row(ui, palette, tokens, &LineSpacing::ALL, line_spacing) {
            action = Some(Action::LineSpacing(*line_spacing));
        }
        caption(ui, palette, "页宽");
        if choice_row(ui, palette, tokens, &PageWidth::ALL, page_width) {
            action = Some(Action::PageWidth(*page_width));
        }
    }
    #[cfg(not(target_os = "android"))]
    if chinese {
        shortcut_hint(ui, palette, chinese);
    }
    action
}

/// The reader's floating settings panel: theme cards, a font stepper, and the
/// two layout choices. It shares every value with the Settings page, so the two
/// surfaces never drift apart.
#[cfg(not(target_os = "android"))]
pub fn popover(
    ui: &mut egui::Ui,
    night: bool,
    chinese: bool,
    font_size: &mut f32,
    paper: &mut Option<String>,
    line_spacing: &mut LineSpacing,
    page_width: &mut PageWidth,
) -> Option<Action> {
    let palette = theme::palette(night);
    let tokens = theme::Tokens::desktop();
    ui.set_width(300.0);
    ui.label(
        RichText::new("阅读设置")
            .size(15.0)
            .strong()
            .color(palette.ink),
    );
    ui.add_space(tokens.space_xs);
    caption(ui, palette, "主题");
    let mut action = theme_cards(ui, palette, night, paper).map(Action::Paper);
    ui.add_space(tokens.space_xs);
    caption(ui, palette, "字号");
    ui.horizontal(|ui| {
        let stepper = egui::vec2(34.0, tokens.control_height);
        let down = crate::icons::button_sized(
            ui,
            crate::icons::Icon::Minus,
            palette.ink,
            14.0,
            stepper,
            true,
            "减小字号",
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let up = crate::icons::button_sized(
                ui,
                crate::icons::Icon::Plus,
                palette.ink,
                14.0,
                stepper,
                true,
                "增大字号",
            );
            ui.centered_and_justified(|ui| {
                ui.label(
                    RichText::new(font_label(*font_size))
                        .size(14.0)
                        .color(palette.ink),
                );
            });
            if up.clicked() {
                *font_size = snap_font(*font_size + 1.0);
                action = Some(Action::Font(*font_size));
            }
        });
        if down.clicked() {
            *font_size = snap_font(*font_size - 1.0);
            action = Some(Action::Font(*font_size));
        }
    });
    ui.add_space(tokens.space_xs);
    caption(ui, palette, "行距");
    if choice_row(ui, palette, tokens, &LineSpacing::ALL, line_spacing) {
        action = Some(Action::LineSpacing(*line_spacing));
    }
    caption(ui, palette, "页宽");
    if choice_row(ui, palette, tokens, &PageWidth::ALL, page_width) {
        action = Some(Action::PageWidth(*page_width));
    }
    ui.add_space(tokens.space_xs);
    shortcut_hint(ui, palette, chinese);
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_choices_use_stable_names_and_ordered_ranges() {
        assert_eq!(
            serde_json::to_string(&LineSpacing::Normal).unwrap(),
            "\"normal\""
        );
        assert_eq!(serde_json::to_string(&PageWidth::Wide).unwrap(), "\"wide\"");
        assert!(LineSpacing::Compact.factor() < LineSpacing::Normal.factor());
        assert!(LineSpacing::Normal.factor() < LineSpacing::Loose.factor());
        assert!(PageWidth::Narrow.em() < PageWidth::Medium.em());
        assert!(PageWidth::Medium.em() < PageWidth::Wide.em());
        assert!(PageWidth::Narrow.clamp().0 <= PageWidth::Medium.clamp().0);
        assert!(PageWidth::Medium.clamp().0 <= PageWidth::Wide.clamp().0);
        assert!(PageWidth::Narrow.clamp().1 <= PageWidth::Medium.clamp().1);
        assert!(PageWidth::Medium.clamp().1 <= PageWidth::Wide.clamp().1);
        assert_eq!(LineSpacing::default(), LineSpacing::Normal);
        assert_eq!(PageWidth::default(), PageWidth::Medium);
    }

    #[test]
    fn font_snapping_stays_inside_the_stepper_range() {
        assert_eq!(snap_font(99.0), MAX_FONT);
        assert_eq!(snap_font(1.0), MIN_FONT);
        assert_eq!(snap_font(18.26), 18.3);
        assert_eq!(snap_font(f32::NAN), DEFAULT_FONT);
        assert_eq!(font_label(19.0), "19 px");
        assert_eq!(font_label(18.3), "18.3 px");
    }

    #[test]
    fn legacy_preference_files_still_deserialize() {
        let spacing: LineSpacing = serde_json::from_str("\"compact\"").unwrap();
        assert_eq!(spacing, LineSpacing::Compact);
        assert!(serde_json::from_str::<LineSpacing>("\"unknown\"").is_err());
    }
}

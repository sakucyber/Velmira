use std::path::Path;
use std::time::{Duration, Instant};

use crate::{reading_preferences, theme, ui};
use eframe::egui::{self, RichText};

#[derive(Clone, Debug)]
struct Device {
    name: String,
    id: Option<String>,
}

pub struct PairingCode {
    width: usize,
    modules: Vec<bool>,
    expires: Instant,
}

#[derive(Default)]
pub struct SettingsState {
    pub font_size: f32,
    pub paper: Option<String>,
    pub fit_width: bool,
    pub line_spacing: reading_preferences::LineSpacing,
    pub page_width: reading_preferences::PageWidth,
    pub nav_expanded: bool,
    pub compact_shelf: bool,
    pub reader_sidebar_open: bool,
    pub cli_enabled: bool,
    devices: Vec<Device>,
    invite: Option<PairingCode>,
}

impl SettingsState {
    pub fn new(
        font_size: f32,
        paper: Option<&str>,
        nav_expanded: bool,
        compact_shelf: bool,
        reader_sidebar_open: bool,
        line_spacing: reading_preferences::LineSpacing,
        page_width: reading_preferences::PageWidth,
    ) -> Self {
        Self {
            font_size,
            paper: paper.map(str::to_owned),
            fit_width: false,
            line_spacing,
            page_width,
            nav_expanded,
            compact_shelf,
            reader_sidebar_open,
            cli_enabled: false,
            invite: None,
            devices: vec![local_device()],
        }
    }

    pub fn set_invitation(&mut self, payload: &str, expires: Instant) -> Result<(), String> {
        let code = qrcode::QrCode::new(payload.as_bytes()).map_err(|error| error.to_string())?;
        self.invite = Some(PairingCode {
            width: code.width(),
            modules: code
                .to_colors()
                .into_iter()
                .map(|color| color == qrcode::Color::Dark)
                .collect(),
            expires,
        });
        Ok(())
    }

    pub fn clear_invitation(&mut self) {
        self.invite = None;
    }

    pub fn refresh_devices(&mut self, data_dir: &Path) {
        if let Ok(paired) = crate::pairing_cli::devices(data_dir) {
            self.devices = std::iter::once(local_device())
                .chain(paired.into_iter().map(|id| Device {
                    name: format!("已配对设备 · {}", id.chars().take(8).collect::<String>()),
                    id: Some(id),
                }))
                .collect();
        }
    }
}

fn local_device() -> Device {
    Device {
        name: "此设备".into(),
        id: None,
    }
}

pub enum Action {
    ReadingCloud,
    Terminal,
    Guide,
    Pair,
    Revoke(String),
}

fn device_row(ui: &mut egui::Ui, palette: theme::Palette, device: &Device) -> Option<String> {
    let mut revoke = None;
    ui.horizontal(|ui| {
        let (icon, _) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(icon, 8, palette.surface2);
        let center = icon.center();
        let stroke = egui::Stroke::new(1.5_f32, palette.muted);
        painter.rect_stroke(
            egui::Rect::from_center_size(center - egui::vec2(0.0, 2.0), egui::vec2(16.0, 11.0)),
            2,
            stroke,
            egui::StrokeKind::Inside,
        );
        painter.line_segment(
            [
                center + egui::vec2(-5.0, 6.0),
                center + egui::vec2(5.0, 6.0),
            ],
            stroke,
        );
        ui.label(RichText::new(&device.name).strong().color(palette.ink));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(id) = &device.id {
                if ui.button("解除配对").clicked() {
                    revoke = Some(id.clone());
                }
            } else {
                ui::neutral_chip(ui, palette, "本机");
            }
        });
    });
    revoke
}

pub fn show(ui: &mut egui::Ui, state: &mut SettingsState, night: bool) -> Option<Action> {
    let palette = theme::palette(night);
    let tokens = theme::Tokens::desktop();
    if state
        .invite
        .as_ref()
        .is_some_and(|invite| invite.expires <= Instant::now())
    {
        state.clear_invitation();
    }
    egui::ScrollArea::vertical()
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(820.0));
            ui.add_space(tokens.space_sm);
            let mut utility = None;
            ui::section_header(ui, palette, "界面与导航", None);
            ui::card(ui, palette, tokens, |ui| {
                ui.set_min_width(ui.available_width());
                ui.checkbox(&mut state.nav_expanded, "启动时展开侧边栏");
                ui.checkbox(&mut state.compact_shelf, "使用紧凑书架");
                ui.checkbox(&mut state.reader_sidebar_open, "阅读时默认显示目录");
                ui.checkbox(&mut state.cli_enabled, "启用交互式命令行（CLI）");
                if state.cli_enabled {
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("打开阅读终端").clicked() {
                            utility = Some(Action::Terminal);
                        }
                        ui.weak("方向键导航 · Esc 菜单 · 支持鼠标");
                    });
                }
                if ui.button("重新查看操作提示").clicked() {
                    utility = Some(Action::Guide);
                }
            });

            ui.add_space(tokens.space_lg);
            ui::section_header(ui, palette, "离线与同步", None);
            let mut action = if ui.available_width() >= 660.0 {
                ui.columns(2, |columns| {
                    let revoke = device_list(&mut columns[0], palette, tokens, &state.devices);
                    let pair =
                        pairing_card(&mut columns[1], palette, tokens, state.invite.as_ref());
                    revoke.or(pair)
                })
            } else {
                let revoke = device_list(ui, palette, tokens, &state.devices);
                ui.add_space(tokens.space_sm);
                let pair = pairing_card(ui, palette, tokens, state.invite.as_ref());
                revoke.or(pair)
            };

            ui.add_space(tokens.space_lg);
            ui::section_header(ui, palette, "隐私与数据", None);
            ui::card(ui, palette, tokens, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label("书籍、阅读记录、模型配置和配对信息默认保存在本机。");
                ui.label("使用 AI 功能时，相关内容会发送给所选模型服务。");
                if ui.button("人物、地点与朗读").clicked() {
                    action = Some(Action::ReadingCloud);
                }
            });
            ui.add_space(tokens.space_sm);
            utility.or(action)
        })
        .inner
}

fn device_list(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    tokens: theme::Tokens,
    devices: &[Device],
) -> Option<Action> {
    ui::card(ui, palette, tokens, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new("设备").strong());
        let mut action = None;
        for (index, device) in devices.iter().enumerate() {
            if index > 0 {
                ui.separator();
            }
            if let Some(id) = device_row(ui, palette, device) {
                action = Some(Action::Revoke(id));
            }
        }
        if devices.len() <= 1 {
            ui.separator();
            ui.label(
                RichText::new("暂无其他已配对设备")
                    .size(13.0)
                    .color(palette.muted),
            );
        }
        action
    })
    .inner
}

fn pairing_card(
    ui: &mut egui::Ui,
    palette: theme::Palette,
    tokens: theme::Tokens,
    invitation: Option<&PairingCode>,
) -> Option<Action> {
    ui::card(ui, palette, tokens, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new("连接新设备").strong());
        ui.label(
            RichText::new("在同一局域网内使用 Velmira 扫码。配对码在 5 分钟内有效。")
                .size(13.0)
                .color(palette.muted),
        );
        if let Some(code) = invitation {
            ui.vertical_centered(|ui| {
                draw_qr(ui, code);
                let remaining = code
                    .expires
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                ui.label(
                    RichText::new(format!("剩余 {}:{:02}", remaining / 60, remaining % 60))
                        .size(13.0)
                        .color(palette.muted),
                );
                ui.ctx().request_repaint_after(Duration::from_secs(1));
            });
            None
        } else {
            ui::primary_button(ui, palette, tokens, "生成配对二维码")
                .clicked()
                .then_some(Action::Pair)
        }
    })
    .inner
}

fn draw_qr(ui: &mut egui::Ui, code: &PairingCode) {
    const QUIET: usize = 4;
    let pixels_per_point = ui.ctx().pixels_per_point();
    let modules_per_side = code.width + 2 * QUIET;
    let max_size = ui.available_width().min(184.0);
    let module_size =
        (max_size * pixels_per_point / modules_per_side as f32).floor() / pixels_per_point;
    let size = module_size * modules_per_side as f32;
    let (qr, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    let min = egui::pos2(
        (qr.min.x * pixels_per_point).round() / pixels_per_point,
        (qr.min.y * pixels_per_point).round() / pixels_per_point,
    );
    ui.painter().rect_filled(
        egui::Rect::from_min_size(min, qr.size()),
        0,
        egui::Color32::WHITE,
    );
    let origin = min + egui::Vec2::splat(module_size * QUIET as f32);
    for (index, dark) in code.modules.iter().enumerate() {
        if *dark {
            let position = origin
                + egui::vec2((index % code.width) as f32, (index / code.width) as f32)
                    * module_size;
            ui.painter().rect_filled(
                egui::Rect::from_min_size(position, egui::Vec2::splat(module_size)),
                0,
                egui::Color32::BLACK,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_payload_produces_a_real_qr_matrix() {
        let mut state = SettingsState::new(
            19.0,
            Some("paper"),
            true,
            false,
            true,
            reading_preferences::LineSpacing::Normal,
            reading_preferences::PageWidth::Medium,
        );
        state
            .set_invitation(
                "velmira-pair:v1:192.168.1.20:7878:123456",
                Instant::now() + Duration::from_secs(300),
            )
            .unwrap();
        let code = state.invite.as_ref().unwrap();
        assert!(code.width >= 21);
        assert_eq!(code.modules.len(), code.width * code.width);
        assert!(code.modules.iter().any(|dark| *dark));
        state.clear_invitation();
        assert!(state.invite.is_none());
    }

    #[test]
    fn settings_fit_wide_and_narrow_windows_with_an_active_invite() {
        for (width, night) in [(460.0, true), (1060.0, false)] {
            let ctx = egui::Context::default();
            theme::apply(&ctx, night);
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "settings-cjk".to_owned(),
                egui::FontData::from_static(include_bytes!("../assets/VelmiraCJK-Regular.ttf"))
                    .into(),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("settings-cjk".into());
            ctx.set_fonts(fonts);
            let mut state = SettingsState::new(
                19.0,
                None,
                true,
                false,
                true,
                reading_preferences::LineSpacing::Normal,
                reading_preferences::PageWidth::Medium,
            );
            state.devices.push(Device {
                name: "已配对设备 · 01234567".into(),
                id: Some("0123456789abcdef0123456789abcdef".into()),
            });
            state
                .set_invitation(
                    "velmira-pair:v1:192.168.1.20:7878:123456",
                    Instant::now() + Duration::from_secs(300),
                )
                .unwrap();
            let screen_rect =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 1000.0));
            for _ in 0..2 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen_rect),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let right = ui.max_rect().right();
                            assert!(show(ui, &mut state, night).is_none());
                            let occupied = ui.min_rect().right();
                            assert!(
                                occupied <= right + 1.0,
                                "width {width}: content ends at {occupied}, parent ends at {right}"
                            );
                        });
                    },
                );
            }
        }
    }
}

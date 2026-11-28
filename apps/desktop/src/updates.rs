use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

use crossbeam_channel::{bounded, Receiver, TryRecvError};
use eframe::egui;
use vm_update::{
    Asset, Channel, CheckOutcome, GitHubClient, Release, Target, Version, RELEASES_URL,
};

struct Download {
    total: u64,
    received: Arc<AtomicU64>,
    result: Receiver<Result<Option<PathBuf>, String>>,
}

pub struct Updates {
    pub open: bool,
    channel: Channel,
    automatic: bool,
    due: Instant,
    etag: Option<String>,
    release: Option<Release>,
    last_status: String,
    pending: Option<Receiver<Result<CheckOutcome, String>>>,
    pending_channel: Option<Channel>,
    download: Option<Download>,
    download_status: String,
}

impl Updates {
    pub fn channel(&self) -> Channel {
        self.channel
    }

    pub fn set_channel(&mut self, channel: Channel) {
        self.channel = channel;
        self.pending = None;
        self.pending_channel = None;
        self.etag = None;
        self.release = None;
        self.last_status.clear();
        self.due = Instant::now();
    }

    pub fn automatic(&self) -> bool {
        self.automatic
    }

    pub fn set_automatic(&mut self, automatic: bool) {
        self.automatic = automatic;
    }

    pub fn new(start: Instant, automatic: bool) -> Self {
        Self {
            open: false,
            channel: Channel::Stable,
            automatic,
            due: start + Duration::from_secs(30),
            etag: None,
            release: None,
            last_status: String::new(),
            pending: None,
            pending_channel: None,
            download: None,
            download_status: String::new(),
        }
    }

    pub fn panel_rect(&self, ctx: &egui::Context) -> Option<egui::Rect> {
        if !self.open {
            return None;
        }
        let screen = ctx.screen_rect();
        let width = egui::panel::PanelState::load(ctx, egui::Id::new("velmira-updates-dock"))
            .map_or(440.0, |state| state.rect.width())
            .clamp(360.0, 520.0)
            .min(screen.width());
        Some(egui::Rect::from_min_size(
            egui::pos2(screen.right() - width, screen.top()),
            egui::vec2(width, screen.height()),
        ))
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<egui::Rect> {
        if let Some(download) = &self.download {
            match download.result.try_recv() {
                Ok(result) => {
                    self.download = None;
                    self.download_status = match result {
                        Ok(Some(path)) => format!("SHA-256 校验通过，已保存到 {}", path.display()),
                        Ok(None) => "已取消下载。".into(),
                        Err(error) => error,
                    };
                }
                Err(TryRecvError::Disconnected) => {
                    self.download = None;
                    self.download_status = "下载任务意外结束。".into();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(pending) = &self.pending {
            let current = self.pending_channel == Some(self.channel);
            match pending.try_recv() {
                Ok(outcome) => {
                    self.pending = None;
                    self.pending_channel = None;
                    if current {
                        match outcome {
                            Ok(CheckOutcome::NotModified) => {}
                            Ok(CheckOutcome::Checked { release, etag }) => {
                                self.last_status = if release.is_some() {
                                    "发现新版本。".into()
                                } else {
                                    "当前渠道没有更新。".into()
                                };
                                self.release = release;
                                self.etag = etag;
                            }
                            Err(message) => self.last_status = message,
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.pending_channel = None;
                    if current {
                        self.last_status = "更新检查意外结束。".into();
                    }
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        let mut open = self.open;
        let mut close = false;
        let mut manual = false;
        let mut download_asset = None;
        let selected_channel = self.channel;
        let mut panel_rect = None;
        if open {
            let fill = ctx.style().visuals.panel_fill;
            let response = egui::SidePanel::right("velmira-updates-dock")
                .width_range(360.0..=520.0)
                .default_width(440.0)
                .resizable(false)
                .frame(
                    egui::Frame::new()
                        .fill(fill)
                        .inner_margin(egui::Margin::symmetric(16, 12)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Velmira 更新").strong().size(18.0));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("关闭").clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.separator();
                    ui.label(concat!("当前版本 ", env!("CARGO_PKG_VERSION")));
                    ui.checkbox(&mut self.automatic, "本次运行自动检查更新");
                    ui.add_enabled_ui(self.pending.is_none(), |ui| {
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.channel, Channel::Stable, "稳定版");
                            ui.selectable_value(&mut self.channel, Channel::Beta, "测试版");
                        });
                        manual = ui.button("检查更新").clicked();
                    });
                    if self.pending.is_some() {
                        ui.spinner();
                    }
                    if self.channel == selected_channel {
                        ui.label(&self.last_status);
                        if let Some(release) = &self.release {
                            ui.hyperlink_to(&release.tag, &release.url);
                            if let Some(asset) =
                                Target::current().and_then(|target| release.asset_for(target))
                            {
                                ui.label(&asset.name);
                                if ui
                                    .add_enabled(
                                        self.download.is_none() && asset.can_download(),
                                        egui::Button::new("下载并校验"),
                                    )
                                    .clicked()
                                {
                                    download_asset = Some(asset.clone());
                                }
                                if let Some(hash) = asset.sha256() {
                                    ui.add(egui::Label::new(format!("SHA-256 {hash}")).wrap());
                                }
                            }
                        }
                    }
                    if let Some(download) = &self.download {
                        let received = download.received.load(Ordering::Relaxed);
                        let progress = (received as f64 / download.total.max(1) as f64) as f32;
                        ui.add(egui::ProgressBar::new(progress.clamp(0.0, 1.0)).show_percentage());
                        ctx.request_repaint_after(Duration::from_millis(100));
                    }
                    if !self.download_status.is_empty() {
                        ui.label(&self.download_status);
                    }
                    ui.hyperlink_to("查看发行页", RELEASES_URL);
                });
            panel_rect = Some(response.response.rect);
        }
        if close {
            open = false;
        }
        self.open = open;
        if let Some(asset) = download_asset {
            self.start_download(ctx, asset);
        }
        if self.channel != selected_channel {
            self.pending = None;
            self.pending_channel = None;
            self.etag = None;
            self.release = None;
            self.last_status.clear();
            self.due = Instant::now();
        }
        if manual || (self.pending.is_none() && self.automatic && Instant::now() >= self.due) {
            self.start(ctx);
        }
        if self.pending.is_none() && self.automatic {
            ctx.request_repaint_after(self.due.saturating_duration_since(Instant::now()));
        }
        panel_rect
    }

    fn start_download(&mut self, ctx: &egui::Context, asset: Asset) {
        let (send, result) = bounded(1);
        let total = asset.size;
        let received = Arc::new(AtomicU64::new(0));
        let progress = Arc::clone(&received);
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("velmira-update-download".into())
            .spawn(move || {
                let outcome = (|| {
                    let Some(destination) = rfd::FileDialog::new()
                        .set_file_name(&asset.name)
                        .save_file()
                    else {
                        return Ok(None);
                    };
                    asset
                        .download(&destination, |count, _| {
                            progress.store(count, Ordering::Relaxed);
                        })
                        .map_err(|error| error.to_string())?;
                    Ok(Some(destination))
                })();
                let _ = send.send(outcome);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.download = Some(Download {
                    total,
                    received,
                    result,
                });
                self.download_status = "请选择保存位置。".into();
            }
            Err(error) => self.download_status = error.to_string(),
        }
    }

    fn start(&mut self, ctx: &egui::Context) {
        self.due = Instant::now() + Duration::from_secs(24 * 60 * 60);
        let ctx = ctx.clone();
        let etag = self.etag.clone();
        let channel = self.channel;
        let (send, receive) = bounded(1);
        match thread::Builder::new()
            .name("velmira-update-check".into())
            .spawn(move || {
                let current = Version::parse(env!("CARGO_PKG_VERSION"));
                let outcome = current
                    .map_err(|error| error.to_string())
                    .and_then(|current| {
                        GitHubClient::new()
                            .and_then(|client| client.check(&current, channel, etag.as_deref()))
                            .map_err(|error| error.to_string())
                    });
                let _ = send.send(outcome);
                ctx.request_repaint();
            }) {
            Ok(_) => {
                self.pending = Some(receive);
                self.pending_channel = Some(channel);
            }
            Err(error) => {
                self.pending_channel = None;
                self.last_status = error.to_string();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_channel_cancels_pending_and_resets_cached_state() {
        let now = Instant::now();
        let mut updates = Updates::new(now, false);
        updates.due = now + Duration::from_secs(3600);
        updates.etag = Some("old-etag".into());
        updates.release = Some(Release {
            version: Version::parse("0.1.1").unwrap(),
            tag: "v0.1.1".into(),
            notes: String::new(),
            assets: Vec::new(),
            published_at: None,
            url: "https://example.invalid/release".into(),
        });
        updates.last_status = "old status".into();
        let (send, receive) = bounded(1);
        updates.pending = Some(receive);
        updates.pending_channel = Some(Channel::Stable);
        updates.set_channel(Channel::Beta);
        assert_eq!(updates.channel, Channel::Beta);
        assert!(updates.pending.is_none());
        assert!(updates.pending_channel.is_none());
        assert!(updates.etag.is_none());
        assert!(updates.release.is_none());
        assert!(updates.last_status.is_empty());
        assert!(updates.due <= Instant::now());
        drop(send);
    }

    #[test]
    fn stale_channel_success_is_ignored() {
        let ctx = egui::Context::default();
        let mut updates = Updates::new(Instant::now(), false);
        let (send, receive) = bounded(1);
        updates.pending = Some(receive);
        updates.pending_channel = Some(Channel::Stable);
        updates.channel = Channel::Beta;
        send.send(Ok(CheckOutcome::Checked {
            release: Some(Release {
                version: Version::parse("0.1.1").unwrap(),
                tag: "v0.1.1".into(),
                notes: String::new(),
                assets: Vec::new(),
                published_at: None,
                url: "https://example.invalid/release".into(),
            }),
            etag: Some("stale-etag".into()),
        }))
        .unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let _ = updates.show(ctx);
        });
        assert!(updates.release.is_none());
        assert!(updates.etag.is_none());
        assert!(updates.last_status.is_empty());
    }

    #[test]
    fn stale_channel_results_are_ignored() {
        let ctx = egui::Context::default();
        let mut updates = Updates::new(Instant::now(), false);
        let (send, receive) = bounded(1);
        updates.pending = Some(receive);
        updates.pending_channel = Some(Channel::Stable);
        updates.channel = Channel::Beta;
        updates.last_status = "old channel".into();
        send.send(Err("stale error".into())).unwrap();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let _ = updates.show(ctx);
        });
        assert!(updates.pending.is_none());
        assert!(updates.pending_channel.is_none());
        assert_eq!(updates.last_status, "old channel");
    }

    #[test]
    fn update_status_renders_in_a_docked_panel() {
        let ctx = egui::Context::default();
        let mut updates = Updates::new(Instant::now(), false);
        updates.open = true;
        let mut shapes = 0;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| ui.label("Main content"));
                let panel = updates.show(ctx);
                let rect = panel.expect("update dock should be visible");
                assert_eq!(rect.right(), 1280.0);
                assert!(rect.width() >= 360.0);
                shapes = ctx.graphics(|graphics| {
                    graphics
                        .get(egui::LayerId::background())
                        .map_or(0, |paint| paint.next_idx().0)
                });
            },
        );
        assert!(updates.open);
        assert!(
            shapes >= 20,
            "expected update dock content, got {shapes} shapes"
        );
    }
}

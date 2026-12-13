//! Opt-in test of the native graphics and storage paths with process-tree
//! measurements taken by the external test runner. No OS input injection.
use super::*;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

struct NativeTrial {
    app: App,
    started: Instant,
    imported: bool,
    phase: usize,
    rendering: Option<std::thread::JoinHandle<()>>,
    done: Arc<AtomicBool>,
}

impl NativeTrial {
    fn draw(&mut self, ctx: &egui::Context) {
        self.app.draw(ctx);
        ctx.request_repaint_after(Duration::from_millis(16));
        if self.started.elapsed() > Duration::from_secs(300) {
            panic!("timed out in phase {}", self.phase);
        }
        if let Some((error, true)) = &self.app.notice {
            panic!("{error}");
        }
        if self.app.confirm_txt.is_some() {
            assert!(!self.imported);
            self.imported = true;
            self.app.continue_txt();
        }
        if self.app.opening.is_some()
            || !self.app.reader.ready()
            || self.app.reader.page_position().1 == 0
        {
            return;
        }
        let count = self.app.reader.chapter_count() as u32;
        if self.phase < 4 {
            let chapter = [0, count / 2, count - 1, 0][self.phase];
            if self.app.reader.chapter_index() != chapter {
                self.app.jump(Loc {
                    chapter,
                    ..Default::default()
                });
                return;
            }
            assert!(self.app.reader.current_paragraph().is_some());
            eprintln!(
                "chapter={chapter} count={count} elapsed_ms={} memory={:?}",
                self.started.elapsed().as_millis(),
                memory::read()
            );
            self.phase += 1;
            if self.phase == 4 {
                self.app
                    .adaptation
                    .open(adaptation::Mode::Motion, self.app.reader.book_id().unwrap());
                self.rendering = Some(std::thread::spawn(adaptation::tests::exercise_encoder));
            }
        } else if self
            .rendering
            .as_ref()
            .is_some_and(|worker| worker.is_finished())
        {
            self.rendering.take().unwrap().join().unwrap();
            self.done.store(true, Ordering::Release);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

#[test]
#[ignore = "measure a fresh Windows import through presentation of the first readable frame"]
fn confirm_to_first_frame() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let done = Arc::new(AtomicBool::new(false));
    let completed = done.clone();
    let path = PathBuf::from(std::env::var_os("VELMIRA_LARGE_TXT").unwrap());
    let options = Options {
        data_dir: dir.path().to_owned(),
        import: Some(path),
        legacy: None,
        bench: None,
        pairing: None,
        agent: None,
        cli: false,
    };
    software::run(move |ctx| {
        let mut app = App::new(ctx, started, options)?;
        app.guide = ui::Guide::new(true);
        let mut confirmed: Option<Instant> = None;
        let mut drawn = None;
        Ok(Box::new(move |ctx| {
            // Multiple egui passes can belong to one frame. Wait until the
            // native host has presented the ready frame before stopping.
            if drawn.is_some_and(|frame| frame != ctx.cumulative_frame_nr()) {
                eprintln!("presented_ms={}", confirmed.unwrap().elapsed().as_millis());
                completed.store(true, Ordering::Release);
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                return;
            }
            app.draw(ctx);
            assert!(started.elapsed() < Duration::from_secs(300));
            if let Some((error, true)) = &app.notice {
                panic!("{error}");
            }
            if app.confirm_txt.is_some() {
                assert!(confirmed.is_none());
                confirmed = Some(Instant::now());
                app.continue_txt();
            }
            if drawn.is_none() && app.opening.is_none() && app.reader.ready() {
                assert!(app.reader.current_paragraph().is_some());
                eprintln!("ready_ms={}", confirmed.unwrap().elapsed().as_millis());
                drawn = Some(ctx.cumulative_frame_nr());
            }
            ctx.request_repaint_after(Duration::from_millis(16));
        }))
    })
    .unwrap();
    assert!(done.load(Ordering::Acquire));
}

#[test]
#[ignore = "Windows native graphics with synthetic TXT, artwork and VELMIRA_FFMPEG"]
fn native_reader_and_encoder() {
    let dir = tempfile::tempdir().unwrap();
    let started = Instant::now();
    let done = Arc::new(AtomicBool::new(false));
    let completed = done.clone();
    let path = PathBuf::from(std::env::var_os("VELMIRA_BENCH_FIXTURE").unwrap());
    let options = Options {
        data_dir: dir.path().to_owned(),
        import: Some(path),
        legacy: None,
        bench: None,
        pairing: None,
        agent: None,
        cli: false,
    };
    software::run(move |ctx| {
        let mut app = App::new(ctx, started, options)?;
        app.guide = ui::Guide::new(true);
        let mut trial = NativeTrial {
            app,
            started,
            phase: 0,
            imported: false,
            rendering: None,
            done: completed,
        };
        Ok(Box::new(move |ctx| trial.draw(ctx)))
    })
    .unwrap();
    assert!(done.load(Ordering::Acquire));
}

#[test]
#[ignore = "render deterministic frames from synthetic books to VELMIRA_FRAME_DIR"]
fn preview_shelf_frames() {
    let frame_dir = PathBuf::from(std::env::var_os("VELMIRA_FRAME_DIR").unwrap());
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = App::new(
        ctx.clone(),
        Instant::now(),
        Options {
            data_dir: dir.path().to_owned(),
            import: None,
            legacy: None,
            bench: None,
            pairing: None,
            agent: None,
            cli: false,
        },
    )
    .unwrap();
    let mut surface = software::raster::Surface::default();
    let mut time = 0.0;
    let start = Instant::now();
    while !app.storage_ready || app.list_pending {
        app.events(&ctx);
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(8));
    }
    app.book_list = [
        "渡口来信",
        "白鹭飞过群山",
        "山海行记",
        "风的十二种颜色",
        "长明巷的小小书铺",
        "Rivers of the North",
        "静夜与远山",
    ]
    .iter()
    .enumerate()
    .map(|(i, title)| BookSummary {
        id: format!("{:064x}", 0xa183a1937680u64 + i as u64 * 0x13275b69284),
        title: (*title).into(),
        chapter_count: 48 + i as u32 * 9,
        progress: (i % 2 == 0).then_some(Loc {
            chapter: 13 + i as u32,
            ..Default::default()
        }),
        format: BookFormat::Txt,
    })
    .collect();
    app.recent = Some(app.book_list[0].clone());
    app.localized = true;
    for (name, w, h, night, done) in [
        ("guide", 1140, 760, false, false),
        ("shelf", 1280, 840, false, true),
        ("shelf-night", 1024, 720, true, true),
        ("narrow", 580, 560, false, true),
        ("settings", 1140, 760, false, true),
        ("import", 640, 480, false, true),
        ("split", 1280, 850, false, true),
        ("split-compact", 600, 600, false, true),
    ] {
        app.guide = ui::Guide::new(done);
        app.set_global_theme(
            &ctx,
            if night {
                theme::AppTheme::Dark
            } else {
                theme::AppTheme::Paper
            },
        );
        app.settings_open = name == "settings";
        app.confirm_txt = (name == "import").then(|| (PathBuf::from("渡口来信.txt"), 100_683_627));
        if name == "split" {
            let chapter = vm_core::Chapter {
                title: "清晨的云港".into(),
                paragraphs: [
                    "小舟望着云港的潮水，轻声说：“开船吧。”",
                    "林叔提着灯，从码头走来：“等等我！”",
                    "晨雾在渡口散开，斜斜的光落在水面上。",
                    "她回头看去，那艘小木船正从芦苇深处驶出来。",
                    "船头的老人把灯递到她手上。",
                    "“等到日落，再来这里找我。”",
                    "汽笛在远处响了一声，岸边的白鹭掠过浅滩。",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            };
            let path = dir.path().join("渡口来信.txt");
            std::fs::write(&path, chapter.paragraphs.join("\n")).unwrap();
            app.store.send(Command::ImportTxt { path }).unwrap();
            let book = loop {
                match app
                    .store
                    .events()
                    .recv_timeout(Duration::from_secs(4))
                    .unwrap()
                {
                    Event::BookInserted { book, .. } => break book,
                    Event::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            };
            let id = book.id.clone();
            let chapter = vm_store::read_chapter(&dir.path().join("velmira.db"), &id, 0).unwrap();
            app.reader
                .open(book, vec![chapter.title.clone()], 0, chapter);
            app.adaptation.open(adaptation::Mode::Motion, &id);
            app.adaptation.preview_frame(&ctx);
        }
        for _ in 0..if name.starts_with("split") { 9 } else { 4 } {
            if name.starts_with("split") {
                if let Some(page) = app.reader.visible_page() {
                    let cast = vm_ai::cast::Cast {
                        cards: [
                            ("小舟", vm_ai::cast::Kind::Person),
                            ("林叔", vm_ai::cast::Kind::Person),
                            ("云港", vm_ai::cast::Kind::Place),
                        ]
                        .iter()
                        .map(|(name, kind)| vm_ai::cast::Card {
                            name: name.to_string(),
                            kind: *kind,
                            quote: name.to_string(),
                            description: String::new(),
                            tone: Default::default(),
                            aliases: vec![],
                        })
                        .collect(),
                        dialogue: vec![],
                    };
                    app.reader.set_cards(&page, &cast);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            time += 0.4;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(w as f32, h as f32),
                )),
                time: Some(time),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| app.draw(ctx));
            let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
            let started = Instant::now();
            surface.paint([w, h], output.pixels_per_point, jobs, output.textures_delta);
            eprintln!("{name} {} μs", started.elapsed().as_micros());
        }
        assert!(!matches!(app.notice, Some((_, true))), "{:?}", app.notice);
        let file = frame_dir.join(format!("{name}-{w}-{h}.bgra"));
        let bytes: Vec<_> = surface
            .pixels
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        std::fs::write(file, bytes).unwrap();
    }
}

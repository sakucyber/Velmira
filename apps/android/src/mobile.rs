use std::{
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use android_activity::AndroidApp;
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use eframe::egui::{self, FontData, FontDefinitions, FontFamily, RichText};
use vm_core::{BookFormat, BookSummary, Loc};
use vm_store::{
    Annotation, AnnotationColor, Bookmark, Command, CoverSize, Event, ReadingStatus, SearchHit,
    ShelfFilter, ShelfSort, ShelfStatus, Store,
};

use crate::{
    automatic_manga::AutomaticManga,
    chapter_analysis::Analysis,
    comic::Comic,
    covers::ShelfCovers,
    mobile_ui::{self, BOTTOM_BAR_HEIGHT, TOP_BAR_HEIGHT},
    models::Models,
    opening::{self, Opening, Returning},
    peer_sync::PeerSync,
    preferences::{Preferences, SavedPreferences},
    reader::Reader,
    saf::{self, ImportOutcome},
    theme,
    workers::{self, ImportBook, LayoutWorker},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Drawer {
    Contents,
    Bookmarks,
    Search,
    Settings,
    Models,
    Assistant,
    Annotation,
    Marks,
    ShelfFilters,
    ManageBook,
    Prompt,
    Memory,
    Translation,
    WebSearch,
    Network,
    Manga,
    ChapterAnalysis,
    Plugins,
}

#[derive(Clone, Copy)]
enum Field {
    Contents,
    Search,
    Note,
    ShelfSearch,
    Rename,
}

struct MarkEditor {
    original: Option<Annotation>,
    ranges: Vec<(Loc, u32)>,
    note: String,
    color: AnnotationColor,
}

type ParsedBook = (PathBuf, Result<ImportBook, String>);

pub(crate) struct Library {
    android: AndroidApp,
    data_dir: PathBuf,
    store: Store,
    reader: Reader,
    insights: crate::insights::Insights,
    adaptation: crate::adaptation::Adaptation,
    comic: Comic,
    covers: ShelfCovers,
    preferences: SavedPreferences,
    guide: crate::ui::Guide,
    night: bool,
    ready: bool,
    books: Vec<BookSummary>,
    more: bool,
    listing: bool,
    shelf_filter: ShelfFilter,
    managed_book: Option<BookSummary>,
    recent: Option<BookSummary>,
    opening: Option<Opening>,
    returning: Option<Returning>,
    picking: bool,
    parsing: Option<Receiver<ParsedBook>>,
    importing: Option<PathBuf>,
    import_progress: Option<u8>,
    generated_comic: Option<tempfile::TempPath>,
    notice: Option<String>,
    drawer: Option<Drawer>,
    confirm_import: Option<String>,
    drawer_parent: Option<Drawer>,
    controls: bool,
    handles_back: bool,
    dark_bar_icons: Option<bool>,
    insets: Option<[u16; 4]>,
    text_field: Option<Field>,
    models: Models,
    automatic_manga: AutomaticManga,
    analysis: Analysis,
    plugins: crate::plugins::Registry,
    peers: PeerSync,
    bookmarks: Vec<Bookmark>,
    more_bookmarks: bool,
    filter: String,
    focus_chapter: bool,
    search: String,
    hits: Vec<SearchHit>,
    mark: Option<MarkEditor>,
    comic_progress: Option<(String, Loc)>,
    comic_fit_width: bool,
}

impl Library {
    pub(crate) fn new(
        ctx: egui::Context,
        android: AndroidApp,
        data_dir: &Path,
    ) -> std::io::Result<Self> {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            "velmira-cjk".into(),
            FontData::from_static(workers::CJK_FONT).into(),
        );
        fonts
            .families
            .entry(FontFamily::Proportional)
            .or_default()
            .insert(0, "velmira-cjk".into());
        ctx.set_fonts(fonts);
        let (preferences, prefs) = SavedPreferences::load(data_dir);
        theme::apply_with_tokens(&ctx, prefs.night, theme::Tokens::android(1.0));
        let wake = ctx.clone();
        let store = Store::spawn(data_dir.join("velmira.db"), move || wake.request_repaint())
            .map_err(std::io::Error::other)?;
        let mut reader = Reader::new(LayoutWorker::spawn(ctx.clone())?);
        reader.apply_preferences(prefs.font_size, prefs.paper.as_deref());
        reader.apply_layout(prefs.line_spacing, prefs.page_width);
        reader.set_page_style(prefs.page_style);
        Ok(Self {
            insights: crate::insights::Insights::new(data_dir, android.clone()),
            adaptation: crate::adaptation::Adaptation::new(data_dir),
            android,
            data_dir: data_dir.to_owned(),
            store,
            reader,
            comic: Comic::spawn(ctx.clone())?,
            covers: ShelfCovers::spawn(ctx)?,
            preferences,
            guide: crate::ui::Guide::new(prefs.guide_done),
            night: prefs.night,
            ready: false,
            books: Vec::new(),
            more: false,
            listing: false,
            shelf_filter: ShelfFilter::default(),
            managed_book: None,
            recent: None,
            opening: None,
            returning: None,
            picking: false,
            parsing: None,
            importing: None,
            import_progress: None,
            generated_comic: None,
            notice: None,
            drawer: None,
            confirm_import: None,
            drawer_parent: None,
            controls: false,
            handles_back: false,
            dark_bar_icons: None,
            insets: None,
            text_field: None,
            models: Models::new(data_dir),
            automatic_manga: AutomaticManga::new(data_dir),
            analysis: Analysis::new(data_dir),
            plugins: crate::plugins::Registry::load(data_dir).unwrap_or_default(),
            peers: PeerSync::new(data_dir),
            bookmarks: Vec::new(),
            more_bookmarks: false,
            filter: String::new(),
            focus_chapter: false,
            search: String::new(),
            hits: Vec::new(),
            mark: None,
            comic_progress: None,
            comic_fit_width: false,
        })
    }

    fn send(&mut self, command: Command) -> bool {
        match self.store.send(command) {
            Ok(()) => true,
            Err(error) => {
                self.notice = Some(error.to_string());
                false
            }
        }
    }

    fn recent_filter() -> ShelfFilter {
        ShelfFilter {
            sort: ShelfSort::LastRead,
            ..Default::default()
        }
    }

    fn list_shelf(&mut self, offset: u32) {
        if offset == 0 && self.shelf_filter == ShelfFilter::default() {
            self.send(Command::ListShelf {
                offset: 0,
                filter: Self::recent_filter(),
            });
        }
        if offset == 0 || !self.listing {
            self.listing = self.send(Command::ListShelf {
                offset,
                filter: self.shelf_filter.clone(),
            });
        }
    }

    fn reading(&self) -> bool {
        self.reader.is_open() || self.comic.book_id().is_some()
    }

    fn begin_import(&mut self) {
        match saf::begin(&self.android) {
            Ok(()) => {
                self.picking = true;
                self.notice = None;
            }
            Err(error) => self.notice = Some(error),
        }
    }

    fn parse_import(&mut self, ctx: &egui::Context, path: PathBuf) {
        let (send, receive) = bounded(1);
        let copy = path.clone();
        let ctx = ctx.clone();
        match thread::Builder::new()
            .name("velmira-import".into())
            .spawn(move || {
                let result = workers::import_book(copy.clone());
                if send.send((copy.clone(), result)).is_err() {
                    saf::remove_import(&copy);
                }
                ctx.request_repaint();
            }) {
            Ok(_) => self.parsing = Some(receive),
            Err(error) => {
                saf::remove_import(&path);
                self.notice = Some(error.to_string());
            }
        }
    }

    fn decide_import(&mut self, accept: bool) {
        match saf::decide_import(&self.android, accept) {
            Ok(()) => self.confirm_import = None,
            Err(error) => self.notice = Some(error),
        }
    }

    fn import_page(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.visuals().dark_mode);
        egui::ScrollArea::vertical().id_salt("import-confirmation").show(ui, |ui| {
            ui.add_space(8.0);
            ui.heading("导入大文本");
            ui.add_space(14.0);
            ui.label(RichText::new(self.confirm_import.as_deref().unwrap_or_default()).strong().color(p.ink));
            ui.separator();
            ui.label("继续后，应用会复制这本书，分段压缩并保存到本机。阅读时只加载当前部分，原文件会保留。");
            ui.add_space(8.0);
            ui.weak("导入需要一些时间，请为书库和临时文件留出存储空间。");
            if let Some(error) = &self.notice {
                ui.colored_label(p.danger, error);
            }
            ui.add_space(16.0);
            if mobile_ui::list_row(ui, "accept", "继续导入", p.on_accent, p.accent).clicked() {
                self.decide_import(true);
            } else if mobile_ui::list_row(ui, "cancel", "取消", p.ink, p.surface2).clicked() {
                self.decide_import(false);
            }
        });
    }

    fn poll_import(&mut self, ctx: &egui::Context) {
        if self.picking && self.confirm_import.is_none() {
            match saf::take(&self.android) {
                Ok(None) => ctx.request_repaint_after(Duration::from_millis(80)),
                Ok(Some(outcome)) => {
                    self.picking = matches!(&outcome, ImportOutcome::Confirm(_));
                    match outcome {
                        ImportOutcome::Confirm(prompt) => self.confirm_import = Some(prompt),
                        ImportOutcome::File(path) => self.parse_import(ctx, path),
                        ImportOutcome::Cancelled => {}
                        ImportOutcome::Error(error) => self.notice = Some(error),
                    }
                }
                Err(error) => {
                    self.picking = false;
                    self.notice = Some(error);
                }
            }
        }
        if let Some(receiver) = &self.parsing {
            match receiver.try_recv() {
                Ok((path, result)) => {
                    self.parsing = None;
                    let sent = match result {
                        Ok(ImportBook::Text { path, bytes }) => {
                            self.import_progress = (bytes > 0).then_some(0);
                            self.send(Command::ImportTxt { path })
                        }
                        Ok(ImportBook::Epub(path)) => self.send(Command::ImportEpub { path }),
                        Ok(ImportBook::Fb2(path)) => self.send(Command::ImportFb2 { path }),
                        Ok(ImportBook::Comic(path)) => self.send(Command::ImportCbz { path }),
                        Err(error) => {
                            self.notice = Some(error);
                            false
                        }
                    };
                    if sent {
                        self.importing = Some(path);
                    } else {
                        saf::remove_import(&path);
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.parsing = None;
                    self.notice = Some("导入任务已停止。".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn open(&mut self, book_id: String, origin: Option<egui::Rect>) {
        if self.returning.is_some() {
            self.close_reader();
        }
        if self.opening.is_none()
            && self.send(Command::OpenBook {
                book_id: book_id.clone(),
            })
        {
            self.opening = Some(Opening::new(book_id, origin));
            self.controls = false;
            self.notice = None;
        }
    }

    fn chapter_tools(&mut self, book_id: String, chapter: u32) {
        self.send(Command::ListAnnotations {
            book_id: book_id.clone(),
            chapter,
        });
        if self.reader.is_epub() && !self.send(Command::ListIllustrations { book_id, chapter }) {
            self.reader.inline_illustrations_failed();
        }
    }

    fn jump(&mut self, loc: Loc) {
        if let Some((book_id, chapter)) = self.reader.prepare_jump(loc) {
            if !self.send(Command::ReadChapter { book_id, chapter }) {
                self.reader.reset_load();
            }
        }
    }

    fn event(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Ready => {
                self.ready = true;
                self.list_shelf(0);
            }
            Event::Shelf {
                offset,
                filter,
                books,
                has_more,
            } if filter == self.shelf_filter => {
                self.listing = false;
                if offset == 0 {
                    self.books = books;
                } else if offset as usize == self.books.len() {
                    self.books.extend(books);
                }
                self.more = has_more;
            }
            Event::Shelf {
                offset: 0,
                filter,
                books,
                ..
            } if filter == Self::recent_filter() && self.shelf_filter == ShelfFilter::default() => {
                self.recent = books.into_iter().find(|book| book.progress.is_some());
            }
            Event::BookUpdated { .. } => self.list_shelf(0),
            Event::CoverRead {
                book_id,
                size: CoverSize::Shelf,
                bytes,
            } => self.covers.loaded(book_id, bytes),
            Event::ImportProgress(percent) => self.import_progress = Some(percent),
            Event::BookInserted { book, .. } => {
                self.import_progress = None;
                if let Some(path) = self.importing.take() {
                    if self.generated_comic.is_none() {
                        saf::remove_import(&path);
                    }
                }
                self.generated_comic = None;
                self.list_shelf(0);
                self.open(book.id, None);
                if book.format == BookFormat::Txt {
                    if let Some(opening) = &mut self.opening {
                        opening.immediate = true;
                    }
                }
            }
            Event::BookOpened {
                book,
                toc,
                chapter_index,
                chapter,
            } if self
                .opening
                .as_ref()
                .is_some_and(|opening| opening.book_id == book.id) =>
            {
                if let Some(opening) = &mut self.opening {
                    opening.loaded = true;
                }
                let id = book.id.clone();
                self.comic.close();
                self.recent = Some(book.clone());
                self.reader.open(book, toc, chapter_index, chapter);
                self.bookmarks.clear();
                self.more_bookmarks = false;
                self.filter.clear();
                self.search.clear();
                self.hits.clear();
                self.chapter_tools(id, chapter_index);
            }
            Event::ComicOpened { book, page }
                if self
                    .opening
                    .as_ref()
                    .is_some_and(|opening| opening.book_id == book.id) =>
            {
                if let Some(opening) = &mut self.opening {
                    opening.loaded = true;
                }
                self.adaptation.close(&mut self.insights);
                self.reader.close();
                self.recent = Some(book.clone());
                self.comic.open(book, page);
            }
            Event::ChapterRead {
                book_id,
                chapter_index,
                chapter,
            } => {
                if self.reader.chapter_read(&book_id, chapter_index, chapter) {
                    self.chapter_tools(book_id, chapter_index);
                }
            }
            Event::ComicPageRead { book_id, page } => self.comic.loaded(&book_id, page),
            Event::Illustrations {
                book_id,
                chapter,
                illustrations,
            } => {
                self.reader
                    .inline_illustrations(&book_id, chapter, &illustrations);
            }
            Event::IllustrationRead {
                book_id,
                chapter,
                ordinal,
                image,
            } => {
                self.reader
                    .receive_inline_image(ctx, &book_id, chapter, ordinal, &image);
            }
            Event::Annotations {
                book_id,
                chapter,
                annotations,
            } if self.reader.book_id() == Some(&book_id)
                && self.reader.chapter_index() == chapter =>
            {
                self.reader.annotations = annotations;
            }
            Event::AnnotationSaved {
                book_id,
                annotation,
            } => {
                self.send(Command::ListAnnotations {
                    book_id,
                    chapter: annotation.loc.chapter,
                });
            }
            Event::AnnotationsAdded { book_id, chapter }
            | Event::AnnotationDeleted {
                book_id, chapter, ..
            } => {
                self.send(Command::ListAnnotations { book_id, chapter });
            }
            Event::Bookmarks {
                book_id,
                offset,
                bookmarks,
                has_more,
            } if self.reader.book_id() == Some(&book_id) => {
                if offset == 0 {
                    self.bookmarks = bookmarks;
                } else if offset as usize == self.bookmarks.len() {
                    self.bookmarks.extend(bookmarks);
                }
                self.more_bookmarks = has_more;
            }
            Event::BookmarkAdded { book_id, .. } | Event::BookmarkDeleted { book_id, .. } => {
                self.send(Command::ListBookmarks { book_id, offset: 0 });
            }
            Event::SearchResults {
                book_id,
                query,
                hits,
            } if self.reader.book_id() == Some(&book_id) && self.search.trim() == query => {
                self.hits = hits;
            }
            Event::ProgressSaved { book_id, loc } => {
                if let Some(book) = self.recent.as_mut().filter(|book| book.id == book_id) {
                    book.progress = Some(loc);
                }
                if let Some(book) = self.books.iter_mut().find(|book| book.id == book_id) {
                    book.progress = Some(loc);
                }
            }
            Event::Error { operation, message } => {
                match operation {
                    "open_book" => self.close_reader(),
                    "insert_book" => {
                        self.import_progress = None;
                        if let Some(path) = self.importing.take() {
                            if self.generated_comic.is_none() {
                                saf::remove_import(&path);
                            }
                        }
                        self.generated_comic = None;
                    }
                    "read_chapter" => self.reader.reset_load(),
                    "read_comic_page" => self.comic.reset_load(),
                    "read_cover" => self.covers.read_failed(),
                    "list_books" => self.listing = false,
                    "list_illustrations" => self.reader.inline_illustrations_failed(),
                    "read_illustration" => self.reader.inline_image_failed(),
                    _ => {}
                }
                self.notice = Some(message);
            }
            _ => {}
        }
    }

    fn close_reader(&mut self) {
        self.opening = None;
        self.returning = None;
        self.adaptation.close(&mut self.insights);
        self.reader.close();
        self.models.book_context(None);
        self.comic.close();
        self.drawer = None;
        self.drawer_parent = None;
        self.controls = false;
        self.mark = None;
        self.notice = None;
    }

    fn return_to_shelf(&mut self, ctx: &egui::Context) {
        if self.returning.is_some() {
            return;
        }
        let book_id = if self.reader.ready() {
            self.reader.book_id()
        } else if self.comic.ready() {
            self.comic.book_id()
        } else {
            None
        };
        if let Some(book_id) = book_id {
            self.opening = None;
            self.returning = Some(Returning::new(book_id.to_owned()));
        } else {
            self.close_reader();
        }
        ctx.request_repaint();
    }

    fn shelf(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.night);
        let importing = self.picking || self.parsing.is_some() || self.importing.is_some();
        ui.horizontal(|ui| {
            ui.label(RichText::new("书架").size(29.0).strong().color(p.ink));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_sized([54.0, 48.0], egui::Button::new("设置").frame(false))
                    .clicked()
                {
                    self.set_drawer(Drawer::Settings);
                }
                if ui
                    .add_enabled(
                        self.ready && !importing,
                        egui::Button::new(RichText::new("＋ 导入").color(p.on_accent))
                            .fill(p.accent)
                            .min_size(egui::vec2(80.0, 48.0)),
                    )
                    .clicked()
                {
                    self.begin_import();
                }
            });
        });
        if let Some(notice) = &self.notice {
            ui.label(RichText::new(notice).color(p.danger));
        }
        ui.add_space(12.0);
        if importing {
            if let Some(percent) = self.import_progress {
                let state = if percent < 60 {
                    "正在分析文本"
                } else {
                    "正在保存到书库"
                };
                ui.add(
                    egui::ProgressBar::new(f32::from(percent) / 100.0)
                        .text(format!("{state}  {percent}%")),
                );
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("正在导入书籍…").color(p.success));
                });
            }
        }
        ui.horizontal_wrapped(|ui| {
            let search = if self.shelf_filter.query.is_empty() {
                "搜索书名"
            } else {
                self.shelf_filter.query.as_str()
            };
            if ui
                .add_sized([130.0, 44.0], egui::Button::new(search).truncate())
                .clicked()
            {
                self.edit_field(Field::ShelfSearch);
            }
            if ui
                .add_sized([100.0, 44.0], egui::Button::new("筛选与排序").frame(false))
                .clicked()
            {
                self.set_drawer(Drawer::ShelfFilters);
            }
            if !self.shelf_filter.query.is_empty() && ui.button("清空搜索").clicked() {
                self.shelf_filter.query.clear();
                self.list_shelf(0);
            }
        });
        if self.shelf_filter == ShelfFilter::default()
            && !self.books.is_empty()
            && ui.available_height() > 290.0
        {
            if let Some(book) = self.recent.as_ref() {
                if let Some(loc) = book.progress {
                    let response = crate::ui::continue_reading(ui, p, book, loc, true);
                    if response.clicked() {
                        self.open(book.id.clone(), Some(response.rect));
                    }
                }
            }
        }
        if self.books.is_empty() && !importing {
            let (title, message) = if self.listing || !self.ready {
                ("正在打开书库", "正在读取本地书籍…")
            } else if self.shelf_filter.status == ShelfStatus::Removed {
                ("没有移出的书籍", "从书架移出的书籍会保留在这里。")
            } else if self.shelf_filter != ShelfFilter::default() {
                ("没有匹配结果", "试试清除筛选或更换关键词。")
            } else {
                (
                    "书架还是空的",
                    "导入 TXT、EPUB、FB2 或 CBZ，在本机离线阅读。",
                )
            };
            ui.add_space(18.0);
            crate::ui::empty_state(ui, p, title, message);
            if self.ready && self.shelf_filter == ShelfFilter::default() {
                ui.add_space(12.0);
                if crate::ui::primary_button(ui, p, theme::Tokens::android(1.0), "导入书籍")
                    .clicked()
                {
                    self.begin_import();
                }
            }
        }

        ui.add_space(8.0);
        let width = ui.available_width();
        let columns = ((width + 14.0) / 126.0).floor().max(1.0) as usize;
        let card = ((width - 14.0 * (columns.saturating_sub(1) as f32)) / columns as f32)
            .clamp(88.0, 160.0);
        let cover = egui::vec2(card, card * 1.37);
        let mut open = None;
        let mut manage = None;
        egui::ScrollArea::vertical().show_rows(
            ui,
            cover.y + 104.0,
            self.books.len().div_ceil(columns),
            |ui, rows| {
                for row in rows {
                    ui.horizontal_top(|ui| {
                        for book in self.books.iter().skip(row * columns).take(columns) {
                            ui.allocate_ui_with_layout(
                                egui::vec2(card, cover.y + 104.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    let cover = self.covers.show_at(ui, &self.store, book, cover);
                                    if let Some(returning) = &mut self.returning {
                                        returning
                                            .cover(&book.id, cover.rect.intersect(ui.clip_rect()));
                                    }
                                    let title_clicked = ui
                                        .add_sized(
                                            [card, 30.0],
                                            egui::Button::new(&book.title).truncate().frame(false),
                                        )
                                        .clicked();
                                    if cover.secondary_clicked()
                                        || (self.shelf_filter.status == ShelfStatus::Removed
                                            && (cover.clicked() || title_clicked))
                                    {
                                        manage = Some(book.clone());
                                    } else if cover.clicked() || title_clicked {
                                        open = Some((
                                            book.id.clone(),
                                            cover.rect.intersect(ui.clip_rect()),
                                        ));
                                    }
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().button_padding.x = 4.0;
                                        ui.label(
                                            RichText::new(
                                                book.format.as_str().to_ascii_uppercase(),
                                            )
                                            .size(11.0)
                                            .color(p.muted),
                                        );
                                        if ui
                                            .add_sized(
                                                [56.0, 44.0],
                                                egui::Button::new("管理").frame(false),
                                            )
                                            .clicked()
                                        {
                                            manage = Some(book.clone());
                                        }
                                    });
                                },
                            );
                        }
                    });
                }
            },
        );
        if let Some(book) = manage {
            self.managed_book = Some(book);
            self.set_drawer(Drawer::ManageBook);
        } else if let Some((id, rect)) = open {
            self.open(id, Some(rect));
        }
    }

    fn shelf_filters(&mut self, ui: &mut egui::Ui) {
        let old = self.shelf_filter.clone();
        ui.label(RichText::new("书架").strong());
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.shelf_filter.status, ShelfStatus::Active, "在架");
            ui.selectable_value(
                &mut self.shelf_filter.status,
                ShelfStatus::Removed,
                "已移出",
            );
        });
        ui.add_space(8.0);
        ui.label(RichText::new("格式").strong());
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (None, "全部"),
                (Some(BookFormat::Txt), "TXT"),
                (Some(BookFormat::Epub), "EPUB"),
                (Some(BookFormat::Fb2), "FB2"),
                (Some(BookFormat::Cbz), "CBZ"),
            ] {
                ui.selectable_value(&mut self.shelf_filter.format, value, label);
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("阅读进度").strong());
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (ReadingStatus::All, "全部"),
                (ReadingStatus::Unread, "未读"),
                (ReadingStatus::Reading, "在读"),
                (ReadingStatus::LastChapter, "已到末章"),
            ] {
                ui.selectable_value(&mut self.shelf_filter.reading, value, label);
            }
        });
        ui.add_space(8.0);
        ui.label(RichText::new("排序").strong());
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (ShelfSort::Newest, "最近导入"),
                (ShelfSort::LastRead, "最近阅读"),
                (ShelfSort::Title, "书名"),
            ] {
                ui.selectable_value(&mut self.shelf_filter.sort, value, label);
            }
        });
        if old != self.shelf_filter {
            self.books.clear();
            self.more = false;
            self.list_shelf(0);
        }
    }

    fn manage_book(&mut self, ui: &mut egui::Ui) {
        let Some(book) = self.managed_book.as_ref() else {
            return;
        };
        let p = theme::palette(self.night);
        ui.label(RichText::new(&book.title).strong().size(17.0));
        let rename = mobile_ui::list_row(ui, "rename", "修改书名", p.ink, p.surface2).clicked();
        let removed = self.shelf_filter.status == ShelfStatus::Removed;
        let action = if removed {
            "恢复到书架"
        } else {
            "移出书架"
        };
        if mobile_ui::list_row(ui, "move", action, p.accent, p.accent_weak).clicked()
            && self.send(Command::SetBookStatus {
                book_id: book.id.clone(),
                status: if removed {
                    ShelfStatus::Active
                } else {
                    ShelfStatus::Removed
                },
            })
        {
            self.dismiss_drawer();
        } else if rename {
            self.edit_field(Field::Rename);
        }
    }

    fn set_drawer(&mut self, tab: Drawer) {
        self.models.book_context(self.reader.book_id());
        if tab == Drawer::Contents && self.drawer != Some(tab) {
            self.focus_chapter = true;
        }
        if tab == Drawer::Bookmarks && self.drawer != Some(Drawer::Bookmarks) {
            if let Some(book_id) = self.reader.book_id().map(str::to_owned) {
                self.send(Command::ListBookmarks { book_id, offset: 0 });
            }
        }
        if tab == Drawer::Assistant {
            self.models.prepare(
                self.reader
                    .selected_text()
                    .or_else(|| self.reader.current_paragraph()),
            );
        }
        self.drawer = Some(tab);
        self.drawer_parent = None;
    }

    fn dismiss_drawer(&mut self) {
        if self.drawer == Some(Drawer::Annotation) {
            self.mark = None;
        }
        self.drawer = self.drawer_parent.take();
    }

    fn edit_field(&mut self, field: Field) {
        let (title, value, mode, limit) = match field {
            Field::Contents => ("筛选目录", self.filter.as_str(), 0, 100),
            Field::Search => ("搜索正文", self.search.as_str(), 0, 120),
            Field::ShelfSearch => ("搜索书名", self.shelf_filter.query.as_str(), 0, 120),
            Field::Rename => (
                "修改书名",
                self.managed_book
                    .as_ref()
                    .map_or("", |book| book.title.as_str()),
                0,
                240,
            ),
            Field::Note => (
                "添加笔记",
                self.mark.as_ref().map_or("", |mark| mark.note.as_str()),
                3,
                3000,
            ),
        };
        match saf::edit_field(&self.android, title, value, mode, limit) {
            Ok(()) => self.text_field = Some(field),
            Err(error) => self.notice = Some(error),
        }
    }

    fn poll_field(&mut self, ctx: &egui::Context) {
        let Some(field) = self.text_field else {
            return;
        };
        match saf::take_field(&self.android) {
            Ok(None) => ctx.request_repaint_after(Duration::from_millis(80)),
            Ok(Some(value)) => {
                self.text_field = None;
                if let Some(value) = value {
                    match field {
                        Field::Contents => {
                            self.filter = value;
                            self.focus_chapter = true;
                        }
                        Field::Search => {
                            self.search = value;
                            self.search_book();
                        }
                        Field::ShelfSearch => {
                            self.shelf_filter.query = value.trim().to_owned();
                            self.list_shelf(0);
                        }
                        Field::Rename => {
                            let title = value.trim();
                            if let Some(book) =
                                self.managed_book.as_ref().filter(|_| !title.is_empty())
                            {
                                if self.send(Command::RenameBook {
                                    book_id: book.id.clone(),
                                    title: title.to_owned(),
                                }) {
                                    self.dismiss_drawer();
                                }
                            }
                        }
                        Field::Note => {
                            if let Some(mark) = &mut self.mark {
                                mark.note = value;
                            }
                        }
                    }
                }
            }
            Err(error) => {
                self.text_field = None;
                self.notice = Some(error);
            }
        }
    }

    fn search_book(&mut self) {
        let query = self.search.trim().to_owned();
        self.hits.clear();
        if !query.is_empty() {
            if let Some(book_id) = self.reader.book_id().map(str::to_owned) {
                let chapter = (query.chars().count() == 1).then(|| self.reader.chapter_index());
                self.send(Command::Search {
                    book_id,
                    query,
                    chapter,
                    limit: 50,
                });
            }
        }
    }

    fn reader_chrome_is_dark(&self) -> bool {
        if self.reader.is_open() {
            self.reader.uses_dark_paper(self.night)
        } else {
            self.night
        }
    }

    fn drawer(&mut self, ui: &mut egui::Ui, tab: Drawer) {
        let p = theme::palette(ui.visuals().dark_mode);
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
        let tabs = self.reader.is_open()
            && matches!(
                tab,
                Drawer::Contents | Drawer::Bookmarks | Drawer::Search | Drawer::Settings
            );
        let mut close = false;
        ui.horizontal(|ui| {
            if tabs {
                ui.spacing_mut().button_padding.x = 3.0;
                let width =
                    ((ui.available_width() - 4.0 * ui.spacing().item_spacing.x) / 5.0).max(1.0);
                for (candidate, title) in [
                    (Drawer::Contents, "目录"),
                    (Drawer::Bookmarks, "书签"),
                    (Drawer::Search, "搜索"),
                    (Drawer::Settings, "设置"),
                ] {
                    let active = candidate == tab;
                    let text = RichText::new(title).size(14.0).color(if active {
                        p.accent
                    } else {
                        p.ink
                    });
                    let button = if active {
                        egui::Button::new(text.strong())
                            .fill(p.accent_weak)
                            .stroke(egui::Stroke::NONE)
                    } else {
                        egui::Button::new(text).frame(false)
                    };
                    if ui.add_sized([width, 46.0], button).clicked() {
                        self.set_drawer(candidate);
                    }
                }
                close = ui
                    .add_sized(
                        [width, 46.0],
                        egui::Button::new(RichText::new("完成").size(14.0).color(p.accent))
                            .frame(false),
                    )
                    .clicked();
            } else {
                let title = match tab {
                    Drawer::Models => "模型与连接",
                    Drawer::Assistant => "阅读 AI",
                    Drawer::Annotation => "批注",
                    Drawer::Marks => "本章批注与高亮",
                    Drawer::ShelfFilters => "筛选与排序",
                    Drawer::ManageBook => "书籍管理",
                    Drawer::Prompt => "提示词",
                    Drawer::Memory => "长期记忆",
                    Drawer::Translation => "翻译服务",
                    Drawer::WebSearch => "联网搜索",
                    Drawer::Network => "局域网同步",
                    Drawer::Manga => "漫画与画风",
                    Drawer::ChapterAnalysis => "章节分析",
                    Drawer::Plugins => "插件",
                    _ => "设置",
                };
                ui.label(RichText::new(title).size(21.0).strong().color(p.ink));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if self.drawer_parent.is_some() {
                        "返回"
                    } else {
                        "完成"
                    };
                    close = ui
                        .add_sized(
                            [64.0, 46.0],
                            egui::Button::new(RichText::new(label).color(p.accent)).frame(false),
                        )
                        .clicked();
                });
            }
        });
        ui.separator();
        if let Some(message) = &self.notice {
            ui.colored_label(p.danger, message);
        }
        if tab == Drawer::Contents {
            self.contents(ui);
        } else if tab == Drawer::Marks {
            self.marks(ui);
        } else {
            egui::ScrollArea::vertical()
                .id_salt(("drawer-body", tab, self.reader.is_open()))
                .max_height(ui.available_height().max(0.0))
                .min_scrolled_height(0.0)
                .auto_shrink([false, false])
                .show(ui, |ui| self.drawer_content(ui, tab));
        }
        if close && self.drawer == Some(tab) {
            self.dismiss_drawer();
        }
    }

    fn contents(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.visuals().dark_mode);
        let label = if self.filter.trim().is_empty() {
            "筛选目录"
        } else {
            self.filter.as_str()
        };
        if mobile_ui::list_row(ui, "filter", label, p.muted, p.surface2).clicked() {
            self.edit_field(Field::Contents);
        }
        let current = self.reader.chapter_index() as usize;
        let filtered = self.reader.matching_chapters(&self.filter);
        let count = filtered
            .as_ref()
            .map_or(self.reader.chapter_count(), Vec::len);
        let mut jump = None;
        let mut list = egui::ScrollArea::vertical()
            .id_salt("chapter-list")
            .max_height(ui.available_height().max(0.0))
            .min_scrolled_height(0.0)
            .auto_shrink([false, false]);
        if ui.is_enabled() && std::mem::take(&mut self.focus_chapter) {
            let row = filtered.as_ref().map_or(current, |indices| {
                indices.partition_point(|index| *index < current)
            });
            list = list.vertical_scroll_offset(
                row.saturating_sub(2) as f32 * (48.0 + ui.spacing().item_spacing.y),
            );
        }
        if count == 0 {
            ui.label(RichText::new("没有匹配章节").color(p.muted));
        }
        list.show_rows(ui, 48.0, count, |ui, rows| {
            for row in rows {
                let index = filtered.as_ref().map_or(row, |indices| indices[row]);
                let selected = index == current;
                if mobile_ui::list_row(
                    ui,
                    ("chapter", index),
                    &self.reader.toc_title(index),
                    if selected { p.accent } else { p.ink },
                    if selected {
                        p.accent_weak
                    } else {
                        egui::Color32::TRANSPARENT
                    },
                )
                .clicked()
                {
                    jump = Some(Loc {
                        chapter: index as u32,
                        ..Loc::default()
                    });
                }
            }
        });
        if let Some(loc) = jump {
            self.jump(loc);
            self.dismiss_drawer();
            self.controls = false;
        }
    }

    fn drawer_content(&mut self, ui: &mut egui::Ui, tab: Drawer) {
        let p = theme::palette(ui.visuals().dark_mode);
        match tab {
            Drawer::Contents => self.contents(ui),
            Drawer::Bookmarks => {
                if mobile_ui::list_row(ui, "marks", "本章批注与高亮   ›", p.ink, p.surface2)
                    .clicked()
                {
                    self.drawer_parent = self.drawer;
                    self.drawer = Some(Drawer::Marks);
                }
                if mobile_ui::list_row(
                    ui,
                    "new-bookmark",
                    "＋ 收藏当前位置",
                    p.accent,
                    p.accent_weak,
                )
                .clicked()
                {
                    if let (Some(book_id), Some(loc)) =
                        (self.reader.book_id().map(str::to_owned), self.reader.loc())
                    {
                        self.send(Command::AddBookmark {
                            book_id,
                            loc,
                            label: None,
                        });
                    }
                }
                let mut jump = None;
                if self.bookmarks.is_empty() {
                    ui.label(RichText::new("还没有书签").color(p.muted));
                }
                for (index, bookmark) in self.bookmarks.iter().enumerate() {
                    let title = format!(
                        "第 {} 章 · 第 {} 段",
                        bookmark.loc.chapter + 1,
                        bookmark.loc.para + 1
                    );
                    if mobile_ui::list_row(
                        ui,
                        ("bookmark", index),
                        &title,
                        p.ink,
                        egui::Color32::TRANSPARENT,
                    )
                    .clicked()
                    {
                        jump = Some(bookmark.loc);
                    }
                }
                if self.more_bookmarks
                    && mobile_ui::list_row(
                        ui,
                        "more-bookmarks",
                        "加载更多书签",
                        p.accent,
                        p.surface2,
                    )
                    .clicked()
                {
                    if let Some(book_id) = self.reader.book_id().map(str::to_owned) {
                        self.send(Command::ListBookmarks {
                            book_id,
                            offset: self.bookmarks.len() as u32,
                        });
                    }
                }
                if let Some(loc) = jump {
                    self.jump(loc);
                    self.dismiss_drawer();
                    self.controls = false;
                }
            }
            Drawer::Search => {
                let label = if self.search.trim().is_empty() {
                    "输入要搜索的文字"
                } else {
                    self.search.as_str()
                };
                if mobile_ui::list_row(ui, "search", label, p.muted, p.surface2).clicked() {
                    self.edit_field(Field::Search);
                }
                if !self.search.is_empty() && self.hits.is_empty() {
                    ui.label(RichText::new("暂无匹配结果").color(p.muted));
                }
                let mut jump = None;
                for (index, hit) in self.hits.iter().enumerate() {
                    if mobile_ui::list_row(
                        ui,
                        ("search-hit", index),
                        &hit.excerpt,
                        p.ink,
                        egui::Color32::TRANSPARENT,
                    )
                    .clicked()
                    {
                        jump = Some(hit.loc);
                    }
                }
                if let Some(loc) = jump {
                    self.reader.highlight_search(loc, self.search.trim());
                    self.jump(loc);
                    self.dismiss_drawer();
                    self.controls = false;
                }
            }
            Drawer::Settings => self.reader_settings(ui),
            Drawer::Models => self.models.configure(ui, &self.android),
            Drawer::Translation => self.models.translation_settings(ui),
            Drawer::Prompt => self.models.prompt_settings(ui, &self.android, false),
            Drawer::Memory => self.models.prompt_settings(ui, &self.android, true),
            Drawer::WebSearch => self.models.web_search(ui, &self.android),
            Drawer::Manga => {
                if self.models.manga(ui, &self.android) {
                    self.drawer_parent = self.drawer;
                    self.drawer = Some(Drawer::Models);
                }
            }
            Drawer::ChapterAnalysis => {
                if let Some((book, loc)) = self.analysis.content(ui, || self.models.service()) {
                    if self.reader.book_id() == Some(book.as_str()) {
                        self.drawer_parent = None;
                        self.dismiss_drawer();
                        self.jump(loc);
                    }
                }
            }
            Drawer::Plugins => match crate::plugins::show(
                ui,
                &mut self.plugins,
                &self.data_dir,
                ui.visuals().dark_mode,
            ) {
                Some(crate::plugins::PluginAction::Toggle(id, enabled)) => {
                    if let Err(error) = self.plugins.set_enabled(&self.data_dir, &id, enabled) {
                        self.notice = Some(error);
                    }
                }
                Some(crate::plugins::PluginAction::Remove(id)) => {
                    if let Err(error) = self.plugins.remove(&self.data_dir, &id) {
                        self.notice = Some(error);
                    }
                }
                None => {}
            },
            Drawer::Network => self.peers.show(ui, &self.android),
            Drawer::Assistant => {
                if self.models.assistant(ui) {
                    self.drawer_parent = self.drawer;
                    self.drawer = Some(Drawer::Models);
                }
            }
            Drawer::Annotation => self.annotation(ui),
            Drawer::Marks => self.marks(ui),
            Drawer::ShelfFilters => self.shelf_filters(ui),
            Drawer::ManageBook => self.manage_book(ui),
        }
    }

    fn reader_settings(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.visuals().dark_mode);
        if self.reader.is_open() {
            let (mut font, paper) = self.reader.preferences();
            let mut paper = paper.map(str::to_owned);
            let (mut line_spacing, mut page_width) = self.reader.layout();
            let mut page_style = self.reader.page_style();
            match crate::reading_preferences::show(
                ui,
                self.night,
                &mut font,
                &mut paper,
                &mut page_style,
                &mut line_spacing,
                &mut page_width,
            ) {
                Some(crate::reading_preferences::Action::Font(font)) => {
                    self.reader.apply_preferences(font, paper.as_deref());
                }
                Some(crate::reading_preferences::Action::Paper(paper)) => {
                    self.night = paper == "dark";
                    theme::apply_with_tokens(ui.ctx(), self.night, theme::Tokens::android(1.0));
                    self.reader.apply_preferences(font, Some(&paper));
                }
                Some(crate::reading_preferences::Action::PageStyle(style)) => {
                    self.reader.set_page_style(style)
                }
                Some(crate::reading_preferences::Action::LineSpacing(spacing)) => {
                    self.reader.apply_layout(spacing, page_width);
                }
                Some(crate::reading_preferences::Action::PageWidth(width)) => {
                    self.reader.apply_layout(line_spacing, width);
                }
                None => {}
            }
        } else {
            let mode = if self.night {
                "界面主题 · 夜间"
            } else {
                "界面主题 · 日间"
            };
            if mobile_ui::list_row(ui, "night", mode, p.ink, p.surface2).clicked() {
                self.night = !self.night;
                theme::apply_with_tokens(ui.ctx(), self.night, theme::Tokens::android(1.0));
                let font = self.reader.preferences().0;
                self.reader.apply_preferences(font, None);
            }
        }
        ui.add_space(12.0);
        ui.separator();
        if mobile_ui::list_row(
            ui,
            "reader-cast",
            "人物、地点与朗读",
            p.accent,
            p.accent_weak,
        )
        .clicked()
        {
            self.drawer = None;
            self.drawer_parent = None;
            self.insights.open = true;
        }
        if self.reader.is_open() {
            crate::ui::section_header(ui, p, "自动创作", None);
            for mode in [
                crate::adaptation::Mode::Manga,
                crate::adaptation::Mode::Short,
                crate::adaptation::Mode::Motion,
            ] {
                if mobile_ui::list_row(ui, mode.title(), mode.title(), p.ink, p.surface2).clicked()
                {
                    if let Some(id) = self.reader.book_id() {
                        if mode == crate::adaptation::Mode::Manga
                            && !self.automatic_manga.open(
                                ui.ctx(),
                                id,
                                self.reader.book_title(),
                                self.reader.chapter_index(),
                                self.reader.chapter_count() as u32,
                            )
                        {
                            self.notice = Some("另一个自动漫画项目仍在运行。".into());
                            return;
                        }
                        self.adaptation.close(&mut self.insights);
                        self.adaptation.open(mode, id);
                        self.drawer = None;
                        self.drawer_parent = None;
                        self.controls = false;
                        return;
                    }
                }
            }
        }
        if mobile_ui::list_row(ui, "guide", "重新查看操作提示", p.ink, p.surface2).clicked()
        {
            self.drawer = None;
            self.guide.restart();
        }
        for (label, entries) in [
            (
                "AI 引擎",
                &[
                    ("模型与连接", Drawer::Models),
                    ("提示词", Drawer::Prompt),
                    ("长期记忆", Drawer::Memory),
                ][..],
            ),
            (
                "扩展功能",
                &[
                    ("章节分析", Drawer::ChapterAnalysis),
                    ("插件", Drawer::Plugins),
                    ("漫画与画风", Drawer::Manga),
                    ("翻译服务", Drawer::Translation),
                    ("联网搜索", Drawer::WebSearch),
                ][..],
            ),
            ("系统与网络", &[("局域网同步", Drawer::Network)][..]),
        ] {
            crate::ui::section_header(ui, p, label, None);
            for &(name, tab) in entries {
                if mobile_ui::list_row(ui, name, name, p.ink, p.surface2).clicked() {
                    if tab == Drawer::ChapterAnalysis {
                        let Some(book) = self.reader.book_id() else {
                            self.notice = Some("请先打开一本小说。".into());
                            return;
                        };
                        let index = self.reader.chapter_index();
                        let title = self.reader.chapter_title();
                        self.analysis.prepare(
                            book,
                            self.reader.loc().unwrap_or(Loc {
                                chapter: index,
                                ..Loc::default()
                            }),
                            title,
                        );
                    }
                    if tab == Drawer::Network {
                        self.peers.refresh(ui.ctx());
                    }
                    if tab == Drawer::Manga {
                        self.models.prepare_manga(
                            self.reader
                                .selected_text()
                                .or_else(|| self.reader.current_paragraph()),
                        );
                    }
                    self.drawer_parent = self.drawer;
                    self.drawer = Some(tab);
                }
            }
            ui.add_space(8.0);
        }
    }

    fn selection_toolbar(&mut self, root: &mut egui::Ui, rect: egui::Rect) {
        let night = self.reader_chrome_is_dark();
        let p = theme::palette(night);
        let mut ui = root.new_child(
            egui::UiBuilder::new()
                .id_salt("selection-actions")
                .max_rect(rect),
        );
        ui.set_clip_rect(rect);
        ui.painter().rect_filled(rect, 0, p.surface);
        ui.painter().line_segment(
            [rect.left_top(), rect.right_top()],
            egui::Stroke::new(1.0_f32, p.line),
        );
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().button_padding.x = 3.0;
        let width = (rect.width() / 4.0).max(48.0);
        let result = egui::ScrollArea::horizontal()
            .id_salt("selection-row")
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut ui, |ui| {
                ui.horizontal(|ui| {
                    let mut chosen = None;
                    for (index, label) in ["高亮", "批注", "翻译", "复制"].into_iter().enumerate()
                    {
                        if ui
                            .add_sized(
                                [width, rect.height()],
                                egui::Button::new(RichText::new(label).size(14.0).color(p.ink))
                                    .frame(false),
                            )
                            .clicked()
                        {
                            chosen = Some(index);
                        }
                    }
                    chosen
                })
                .inner
            })
            .inner;
        match result {
            Some(0) => {
                let ranges = self.reader.selection_ranges();
                if let Some(book_id) = self.reader.book_id().map(str::to_owned) {
                    if !ranges.is_empty()
                        && self.send(Command::AddAnnotations {
                            book_id,
                            ranges,
                            note: None,
                            color: AnnotationColor::Yellow,
                        })
                    {
                        self.reader.clear_selection();
                    }
                }
            }
            Some(1) => {
                let ranges = self.reader.selection_ranges();
                if !ranges.is_empty() {
                    self.mark = Some(MarkEditor {
                        original: None,
                        ranges,
                        note: String::new(),
                        color: AnnotationColor::Yellow,
                    });
                    self.set_drawer(Drawer::Annotation);
                }
            }
            Some(2) => {
                if let Some(text) = self.reader.selected_text() {
                    self.set_drawer(Drawer::Assistant);
                    self.models.prepare_translation(text);
                }
            }
            Some(3) => {
                if let Some(text) = self.reader.selected_text() {
                    match saf::copy_text(&self.android, &text) {
                        Ok(()) => {
                            self.reader.clear_selection();
                        }
                        Err(error) => self.notice = Some(error),
                    }
                }
            }
            _ => {}
        }
    }

    fn edit_annotation(&mut self, mark: Annotation, parent: Option<Drawer>) {
        self.mark = Some(MarkEditor {
            ranges: Vec::new(),
            note: mark.note.clone().unwrap_or_default(),
            color: mark.color,
            original: Some(mark),
        });
        self.set_drawer(Drawer::Annotation);
        self.drawer_parent = parent;
    }

    fn marks(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.visuals().dark_mode);
        if self.reader.annotations.is_empty() {
            ui.label(RichText::new("这一章还没有批注或高亮").color(p.muted));
        }
        let mut edit = None;
        egui::ScrollArea::vertical()
            .id_salt("chapter-marks")
            .max_height(ui.available_height().max(0.0))
            .min_scrolled_height(0.0)
            .auto_shrink([false, false])
            .show_rows(ui, 48.0, self.reader.annotations.len(), |ui, rows| {
                for index in rows {
                    let mark = &self.reader.annotations[index];
                    let caption = mark
                        .note
                        .as_deref()
                        .filter(|note| !note.is_empty())
                        .unwrap_or(&mark.text);
                    if mobile_ui::list_row(ui, &mark.id, caption, p.ink, p.surface2).clicked() {
                        edit = Some(mark.clone());
                    }
                }
            });
        if let Some(mark) = edit {
            self.edit_annotation(mark, Some(Drawer::Marks));
        }
    }

    fn annotation(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(ui.visuals().dark_mode);
        let Some(mark) = &mut self.mark else {
            return;
        };
        if let Some(original) = &mark.original {
            ui.label(RichText::new(&original.text).color(p.muted));
        }
        ui.horizontal_wrapped(|ui| {
            for (value, label) in [
                (AnnotationColor::Yellow, "黄色"),
                (AnnotationColor::Green, "绿色"),
                (AnnotationColor::Blue, "蓝色"),
                (AnnotationColor::Pink, "粉色"),
            ] {
                ui.selectable_value(&mut mark.color, value, label);
            }
        });
        let edit = mobile_ui::list_row(
            ui,
            "note-text",
            if mark.note.is_empty() {
                "添加笔记"
            } else {
                &mark.note
            },
            p.ink,
            p.surface2,
        )
        .clicked();
        let mut save = false;
        let mut delete = false;
        ui.horizontal_wrapped(|ui| {
            save = ui
                .add_sized([90.0, 48.0], egui::Button::new("保存"))
                .clicked();
            if mark.original.is_some() {
                delete = ui
                    .add_sized(
                        [90.0, 48.0],
                        egui::Button::new(RichText::new("删除").color(p.danger)).frame(false),
                    )
                    .clicked();
            }
        });
        let command = if save || delete {
            self.reader.book_id().map(|book_id| {
                let book_id = book_id.to_owned();
                let note = (!mark.note.trim().is_empty()).then(|| mark.note.trim().to_owned());
                match &mark.original {
                    Some(annotation) if delete => Command::DeleteAnnotation {
                        book_id,
                        id: annotation.id.clone(),
                        expected_revision: annotation.revision,
                    },
                    Some(annotation) => Command::UpdateAnnotation {
                        book_id,
                        id: annotation.id.clone(),
                        expected_revision: annotation.revision,
                        note,
                        color: mark.color,
                    },
                    None => Command::AddAnnotations {
                        book_id,
                        ranges: mark.ranges.clone(),
                        note,
                        color: mark.color,
                    },
                }
            })
        } else {
            None
        };
        if let Some(command) = command {
            if self.send(command) {
                self.reader.clear_selection();
                self.dismiss_drawer();
            }
        } else if edit {
            self.edit_field(Field::Note);
        }
    }

    fn reader_controls(&mut self, root: &mut egui::Ui, bounds: egui::Rect) {
        let night = self.reader_chrome_is_dark();
        let p = theme::palette(night);
        let tokens = theme::Tokens::android(1.0);
        let mut top = bounds;
        top.max.y = (top.min.y + TOP_BAR_HEIGHT).min(top.max.y);
        let mut bottom = bounds;
        bottom.min.y = (bottom.max.y - BOTTOM_BAR_HEIGHT).max(bottom.min.y);
        let mut back = false;
        let mut comic_flip = None;
        for (is_top, rect) in [(true, top), (false, bottom)] {
            let mut ui = root.new_child(
                egui::UiBuilder::new()
                    .id_salt(("reader-actions", is_top))
                    .max_rect(rect.shrink2(egui::vec2(8.0, 3.0))),
            );
            *ui.visuals_mut() = theme::visuals_with_tokens(night, tokens);
            ui.set_clip_rect(rect);
            let painter = ui.painter();
            painter.rect_filled(rect, 0, p.surface);
            if is_top {
                painter.line_segment(
                    [rect.left_bottom(), rect.right_bottom()],
                    egui::Stroke::new(1.0_f32, p.line),
                );
                ui.horizontal(|ui| {
                    back = ui
                        .add_sized([70.0, 48.0], egui::Button::new("‹ 书架").frame(false))
                        .clicked();
                    if self.reader.is_open() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(self.reader.book_title())
                                    .size(17.0)
                                    .strong()
                                    .color(p.ink),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "第 {} / {} 页",
                                self.comic.page_index() + 1,
                                self.comic.page_count()
                            ))
                            .size(13.0)
                            .color(p.muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .selectable_value(&mut self.comic_fit_width, false, "适页")
                                .changed()
                            {
                                self.comic.set_fit_width(false);
                            }
                            if ui
                                .selectable_value(&mut self.comic_fit_width, true, "适宽")
                                .changed()
                            {
                                self.comic.set_fit_width(true);
                            }
                        });
                    }
                });
            } else {
                painter.line_segment(
                    [rect.left_top(), rect.right_top()],
                    egui::Stroke::new(1.0_f32, p.line),
                );
                if self.reader.is_open() {
                    egui::ScrollArea::horizontal()
                        .id_salt("reader-action-tabs")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                        .show(&mut ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().button_padding.x = 3.0;
                                let width = ((ui.available_width()
                                    - 4.0 * ui.spacing().item_spacing.x)
                                    / 5.0)
                                    .max(46.0);
                                for (tab, label) in [
                                    (Drawer::Contents, "目录"),
                                    (Drawer::Bookmarks, "书签"),
                                    (Drawer::Search, "搜索"),
                                    (Drawer::Settings, "设置"),
                                    (Drawer::Assistant, "AI"),
                                ] {
                                    let mut button = egui::Button::new(
                                        RichText::new(label).size(14.0).color(p.ink),
                                    )
                                    .frame(false);
                                    if tab == Drawer::Assistant {
                                        button =
                                            button.fill(p.accent_weak).stroke(egui::Stroke::NONE);
                                    }
                                    if ui.add_sized([width, 48.0], button).clicked() {
                                        self.set_drawer(tab);
                                    }
                                }
                            })
                        });
                } else {
                    ui.horizontal(|ui| {
                        let current = self.comic.page_index();
                        let total = self.comic.page_count();
                        let start = current.saturating_sub(1).min(total.saturating_sub(4));
                        let width = ((ui.available_width() - 64.0) / 4.0).clamp(48.0, 92.0);
                        for index in start..start.saturating_add(4).min(total) {
                            let selected = index == current;
                            let (rect, response) = ui
                                .allocate_exact_size(egui::vec2(width, 48.0), egui::Sense::click());
                            ui.painter().rect_filled(
                                rect,
                                7,
                                if selected { p.accent_weak } else { p.surface2 },
                            );
                            ui.painter().rect_stroke(
                                rect,
                                7,
                                egui::Stroke::new(
                                    if selected { 2.0_f32 } else { 1.0_f32 },
                                    if selected { p.accent } else { p.line },
                                ),
                                egui::StrokeKind::Inside,
                            );
                            ui.painter().line_segment(
                                [
                                    rect.min + egui::vec2(10.0, 14.0),
                                    rect.max - egui::vec2(10.0, 14.0),
                                ],
                                egui::Stroke::new(1.0_f32, p.muted),
                            );
                            ui.painter().text(
                                rect.center_bottom() - egui::vec2(0.0, 4.0),
                                egui::Align2::CENTER_BOTTOM,
                                (index + 1).to_string(),
                                egui::FontId::proportional(10.0),
                                p.muted,
                            );
                            if response.clicked() && !selected {
                                comic_flip = self.comic.request_page(index);
                            }
                        }
                        if ui
                            .add_sized([56.0, 48.0], egui::Button::new("设置").frame(false))
                            .clicked()
                        {
                            self.set_drawer(Drawer::Settings);
                        }
                    });
                }
            }
        }
        if back {
            self.return_to_shelf(root.ctx());
        } else if let Some((book_id, page_index)) = comic_flip {
            if !self.send(Command::ReadComicPage {
                book_id,
                page_index,
            }) {
                self.comic.reset_load();
            }
        }
    }

    fn show_scene(&mut self, root: &mut egui::Ui, reading: bool) {
        let p = theme::palette(self.night);
        if !reading {
            if self.more {
                egui::TopBottomPanel::bottom("shelf-more")
                    .frame(egui::Frame::new().fill(p.bg).inner_margin(8))
                    .show_inside(root, |ui| {
                        if ui
                            .add_sized(
                                [ui.available_width(), 44.0],
                                egui::Button::new("加载更多").frame(false),
                            )
                            .clicked()
                        {
                            self.list_shelf(self.books.len() as u32);
                        }
                    });
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(p.bg).inner_margin(16))
                .show_inside(root, |ui| self.shelf(ui));
            return;
        }
        if let Some(text) = self.notice.clone() {
            egui::TopBottomPanel::top("android-reader-notice")
                .frame(egui::Frame::new().fill(p.surface).inner_margin(6))
                .show_inside(root, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button("关闭").clicked() {
                            self.notice = None;
                        }
                        ui.add(egui::Label::new(RichText::new(text).color(p.danger)).truncate());
                    });
                });
        }
        let mut left;
        let root = if let Some(mode) = self.adaptation.mode.filter(|_| self.reader.is_open()) {
            let mut bounds = root.available_rect_before_wrap();
            let p = theme::palette(self.night);
            let width = bounds.width();
            let right = egui::SidePanel::right("android-creation")
                .default_width(width * 0.50)
                .width_range(width * 0.40..=width * 0.62)
                .frame(egui::Frame::new().fill(p.surface).inner_margin(8))
                .show_inside(root, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(mode.title());
                        if ui.button("收起").clicked() {
                            self.adaptation.close(&mut self.insights);
                        }
                    });
                    ui.separator();
                    egui::ScrollArea::vertical()
                        .id_salt("creation-content")
                        .show(ui, |ui| {
                            if mode == crate::adaptation::Mode::Manga {
                                self.automatic_manga.preview(ui, &mut self.insights);
                                let (layout, style) = self.models.manga_options();
                                self.automatic_manga.show(
                                    ui,
                                    layout,
                                    style,
                                    self.insights.auto_voice(),
                                    || {
                                        if !self.insights.authorized() {
                                            self.insights.request_consent();
                                            return Err("启用后可开始生成。".into());
                                        }
                                        self.models.manga_service()
                                    },
                                );
                            } else {
                                self.adaptation.show(
                                    ui,
                                    &mut self.insights,
                                    || self.reader.scene_source(),
                                    || self.models.manga_service(),
                                );
                            }
                            if ui.button("配音与角色").clicked() {
                                self.insights.open = true;
                            }
                            if ui.button("模型与连接").clicked() {
                                self.set_drawer(Drawer::Models);
                            }
                        });
                });
            bounds.set_right(right.response.rect.left());
            left = root.new_child(
                egui::UiBuilder::new()
                    .id_salt("android-source")
                    .max_rect(bounds),
            );
            left.set_clip_rect(bounds.intersect(root.clip_rect()));
            &mut left
        } else {
            root
        };
        let bounds = root.available_rect_before_wrap();
        let controls = self.controls;
        let tap_bounds = mobile_ui::tap_rect(bounds, controls);
        let mut body = root.new_child(
            egui::UiBuilder::new()
                .id_salt("reading-body")
                .max_rect(tap_bounds),
        );
        body.set_clip_rect(tap_bounds.intersect(root.clip_rect()));
        let paper = if self.reader.is_open() {
            self.reader.paper_color(self.night)
        } else {
            p.bg
        };
        let blocked = !root.is_enabled();
        let selection_menu = self
            .reader
            .selection_anchor()
            .map(|_| mobile_ui::selection_bar(tap_bounds));
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(paper))
            .show_inside(&mut body, |ui| {
                if self.reader.is_open() {
                    if let Some((chapter, last_page)) =
                        self.reader
                            .show(ui, true, false, blocked, tap_bounds, selection_menu)
                    {
                        if let Some((book_id, chapter)) =
                            self.reader.prepare_adjacent(chapter, last_page)
                        {
                            if !self.send(Command::ReadChapter { book_id, chapter }) {
                                self.reader.reset_load();
                            }
                        }
                    }
                    if self.reader.take_tools_request() {
                        self.controls = !self.controls;
                    }
                    if let Some(mark) = self.reader.take_tapped_annotation() {
                        self.edit_annotation(mark, None);
                    }
                } else {
                    if let Some((book_id, page_index)) =
                        self.comic.show(ui, true, blocked, tap_bounds)
                    {
                        if !self.send(Command::ReadComicPage {
                            book_id,
                            page_index,
                        }) {
                            self.comic.reset_load();
                        }
                    }
                    if self.comic.take_tools_request() {
                        self.controls = !self.controls;
                    }
                }
            });
        if controls {
            self.reader_controls(root, bounds);
        }
        if let Some(rect) =
            selection_menu.filter(|_| !blocked && self.reader.selection_anchor().is_some())
        {
            self.selection_toolbar(root, rect);
        }
    }
}

impl eframe::App for Library {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll_import(ctx);
        self.insights.poll(
            ctx,
            &mut self.reader,
            self.adaptation.mode.is_some(),
            || self.models.service(),
        );
        self.poll_field(ctx);
        self.models.poll(ctx, &self.android);
        self.automatic_manga.poll(
            ctx,
            self.insights.authorized(),
            self.adaptation.mode == Some(crate::adaptation::Mode::Manga),
            self.insights.auto_voice() && self.insights.audio.busy(),
        );
        self.adaptation.poll(ctx, &mut self.insights);
        self.analysis.poll();
        if !self.picking && self.parsing.is_none() && self.importing.is_none() {
            if let Some(comic) = self
                .automatic_manga
                .take_export()
                .map(|export| export.file)
                .or_else(|| self.models.take_comic())
            {
                let path = comic.to_path_buf();
                if self.send(Command::ImportCbz { path: path.clone() }) {
                    self.importing = Some(path);
                    self.generated_comic = Some(comic);
                }
            }
        }
        if self.peers.poll(ctx, &self.android) {
            self.list_shelf(0);
            if let Some(id) = self.reader.book_id().map(str::to_owned) {
                self.send(Command::ListBookmarks {
                    book_id: id.clone(),
                    offset: 0,
                });
                self.send(Command::ListAnnotations {
                    book_id: id,
                    chapter: self.reader.chapter_index(),
                });
            }
        }
        while let Ok(event) = self.store.events().try_recv() {
            self.event(ctx, event);
        }
        self.covers.poll();
        if let Some(result) = self.reader.poll(ctx) {
            match result {
                Ok(shown) => {
                    let _ = (shown.first, shown.layout_ms, shown.raster_ms);
                }
                Err(error) => {
                    if self.opening.as_ref().is_some_and(|opening| opening.loaded)
                        && !self.reader.ready()
                    {
                        self.close_reader();
                    }
                    self.notice = Some(error);
                }
            }
        }
        if let Some((book_id, loc)) = self.reader.unsaved() {
            if self.send(Command::SaveProgress { book_id, loc }) {
                self.reader.progress_sent(loc);
            } else {
                ctx.request_repaint_after(Duration::from_millis(35));
            }
        }
        if let Some(result) = self.comic.poll(ctx) {
            match result {
                Ok(progress) => self.comic_progress = Some(progress),
                Err(error) => {
                    if self.opening.as_ref().is_some_and(|opening| opening.loaded)
                        && !self.comic.ready()
                    {
                        self.close_reader();
                    }
                    self.notice = Some(error);
                }
            }
        }
        if let Some((book_id, loc)) = self.comic_progress.take() {
            if !self.send(Command::SaveProgress {
                book_id: book_id.clone(),
                loc,
            }) {
                self.comic_progress = Some((book_id, loc));
                ctx.request_repaint_after(Duration::from_millis(35));
            }
        }
        let system_back =
            self.handles_back && saf::take_reader_back(&self.android).unwrap_or_default();
        // Winit consumes legacy KEYCODE_BACK from NativeActivity before Java receives it.
        let native_back = ctx.input(|input| input.key_released(egui::Key::BrowserBack));
        let escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        if system_back || native_back || escape {
            if self.confirm_import.is_some() {
                self.decide_import(false);
            } else if !self.guide.done() {
                self.guide = crate::ui::Guide::new(true);
            } else if self.insights.dialog_open() {
                self.insights.dismiss_dialog();
            } else if self.drawer.is_some() {
                self.dismiss_drawer();
            } else if self.adaptation.mode.is_some() {
                self.adaptation.close(&mut self.insights);
            } else if !self.reader.clear_selection() {
                if self.controls {
                    self.controls = false;
                } else if self.reading() || self.opening.is_some() {
                    self.return_to_shelf(ctx);
                } else {
                    let _ = saf::background_task(&self.android);
                }
            }
        }
        let screen = ctx.screen_rect();
        if let Ok(Some(insets)) = saf::safe_insets(&self.android) {
            self.insets = Some(insets);
        }
        let scale = ctx.pixels_per_point();
        let fallback = (24.0 * scale) as u16;
        let safe = mobile_ui::content_rect(
            screen,
            self.insets.unwrap_or([0, fallback, 0, fallback]),
            scale,
        );
        if self.insets.is_none() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        let ready = self.reader.ready() || self.comic.ready();
        let preparing = self.reading() && !ready;
        let reveal = Opening::frame(&mut self.opening, ctx, ready, safe);
        let returning = self.returning.is_some();
        let library_visible = !self.reading() || preparing || reveal.is_some() || returning;
        let p = theme::palette(self.night);
        let tools = self.confirm_import.is_some()
            || self.drawer.is_some()
            || self.insights.dialog_open()
            || !self.guide.done();
        let background = if tools {
            theme::palette(self.reader_chrome_is_dark()).bg
        } else if !library_visible && self.reader.is_open() {
            self.reader.paper_color(self.night)
        } else {
            p.bg
        };
        ctx.layer_painter(egui::LayerId::background())
            .rect_filled(screen, 0, background);
        let dark_icons =
            u16::from(background.r()) + u16::from(background.g()) + u16::from(background.b())
                > 3 * 145;
        if self.dark_bar_icons != Some(dark_icons)
            && saf::set_dark_system_bar_icons(&self.android, dark_icons).is_ok()
        {
            self.dark_bar_icons = Some(dark_icons);
        }
        if safe.is_positive() && tools {
            let visuals = theme::visuals_with_tokens(
                self.reader_chrome_is_dark(),
                theme::Tokens::android(1.0),
            );
            mobile_ui::tools_page(ctx, safe, visuals, |ui| {
                if self.confirm_import.is_some() {
                    self.import_page(ui);
                } else if !self.guide.done() {
                    self.guide.show(ui, true);
                } else if self.insights.dialog_open() {
                    self.insights.show(ui, &mut self.reader);
                } else if let Some(tab) = self.drawer {
                    self.drawer(ui, tab);
                }
            });
        } else if safe.is_positive() {
            if library_visible {
                let mut ui = opening::scene(
                    ctx,
                    egui::Id::new("shelf-scene"),
                    reveal.is_none() && !returning,
                    safe,
                );
                self.show_scene(&mut ui, false);
            }
            let return_frame = self
                .returning
                .as_mut()
                .and_then(|motion| motion.frame(ctx, safe));
            if returning && return_frame.is_none() {
                self.close_reader();
                ctx.request_repaint();
            }
            if self.reading() {
                let mut ui = opening::scene(
                    ctx,
                    egui::Id::new("reader-scene"),
                    !preparing && reveal.is_none() && !returning,
                    safe,
                );
                if preparing {
                    ui.set_invisible();
                }
                if let Some(reveal) = reveal.or(return_frame) {
                    let page = if self.reader.is_open() {
                        self.reader.paper_color(self.night)
                    } else {
                        p.bg
                    };
                    reveal.paint(&mut ui, page, |ui| self.show_scene(ui, true));
                } else {
                    self.show_scene(&mut ui, true);
                }
            }
        }
        if let Some(command) = self.reader.inline_image_request() {
            if !self.send(command) {
                self.reader.inline_image_failed();
            }
        }
        let handles_back =
            tools || self.drawer.is_some() || self.opening.is_some() || self.reading();
        if self.handles_back != handles_back
            && saf::set_handles_back(&self.android, handles_back).is_ok()
        {
            self.handles_back = handles_back;
        }
        if handles_back {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        let (font_size, paper) = self.reader.preferences();
        let (line_spacing, page_width) = self.reader.layout();
        self.preferences.update(
            ctx,
            Preferences {
                night: self.night,
                contents: false,
                guide_done: self.guide.done(),
                cli_enabled: false,
                compact: false,
                nav_expanded: true,
                font_size,
                paper: paper.map(str::to_owned),
                app_theme: None,
                line_spacing,
                page_width,
                page_style: self.reader.page_style(),
            },
            ctx.input(|input| !input.focused),
        );
    }
}

use crate::reading_preferences::{PageStyle, PageWidth};
use crate::workers::{Flip, LayoutCommand, LayoutWorker};
use crossbeam_channel::{bounded, Receiver, TryRecvError, TrySendError};
use eframe::egui::{self, Color32, ColorImage, Key, PointerButton, TextureHandle, TextureOptions};
use std::{sync::Arc, time::Duration};
use vm_core::{BookSummary, Chapter, Loc};
use vm_store::{Annotation, AnnotationColor, Command, Illustration, IllustrationImage};
use vm_text::{IllustrationAnchor, PageBox, PageLayout};

const PAGE_TURN_SECONDS: f64 = 0.20;
const MAX_INLINE_EDGE: u32 = 1200;
const DEFAULT_FONT_SIZE: f32 = 19.0;

fn page_surface_id() -> egui::Id {
    egui::Id::new("reader-page-surface")
}

fn nearby_pages(page: usize, count: usize, style: PageStyle) -> impl Iterator<Item = usize> {
    let radius = usize::from(style == PageStyle::Continuous);
    std::iter::once(page).chain(
        (page.saturating_sub(radius)..(page + radius + 1).min(count))
            .filter(move |index| *index != page),
    )
}

struct ReadingBook {
    summary: BookSummary,
    toc: Vec<String>,
    chapter: u32,
    title: String,
    paragraphs: Arc<[String]>,
    loc: Loc,
}

#[derive(Clone, Copy)]
struct Request {
    position: Flip,
    // Resize, theme changes and opening a saved position preserve its exact
    // character offset, even if it falls in the middle of a rendered page.
    persist_page_start: bool,
    turn: i8,
}

#[derive(Clone, Copy)]
struct ChapterRequest {
    index: u32,
    request: Request,
}

/// Only the current page and its two neighbours need GPU textures. The
/// existing layout worker rasterizes neighbours without moving the bookmark.
#[derive(Default)]
struct ScrollPages {
    offset: f32,
    neighbours: Vec<(usize, TextureHandle)>,
    loading: Option<(u64, usize, Theme)>,
    prefetch_failed: bool,
    restore: Option<f32>,
    moved: bool,
    velocity: f32,
}

impl ScrollPages {
    fn coast(&mut self, dt: f32) -> f32 {
        // Exponential decay keeps travel consistent across refresh rates.
        let old = self.velocity;
        self.velocity *= (-7.5 * dt.clamp(0.0, 0.05)).exp();
        let distance = (old - self.velocity) / 7.5;
        if self.velocity.abs() < 24.0 {
            self.velocity = 0.0;
        }
        distance
    }
}

struct PageTurn {
    previous: TextureHandle,
    scale: f32,
    theme: Theme,
    direction: f32,
    start: f64,
    illustrations: Vec<(TextureHandle, vm_text::Rect)>,
}

#[derive(Default)]
struct InlineImages {
    anchors: Arc<[IllustrationAnchor]>,
    textures: Vec<(u32, Option<TextureHandle>)>,
    waiting: Option<(u32, u32)>,
    awaiting_list: bool,
}

struct InlineDecode {
    receiver: Receiver<Option<vm_media::RgbaImage>>,
    book_id: String,
    chapter: u32,
    ordinal: u32,
}

#[derive(Default)]
struct TouchGesture {
    active: Vec<(egui::TouchDeviceId, egui::TouchId)>,
    start: Option<egui::Pos2>,
    tap: Option<egui::Pos2>,
    last_y: Option<f32>,
    motion: Option<egui::emath::History<f32>>,
    scroll_delta: f32,
    suppress_tap: bool,
    began_at_first: bool,
    began_at_last: bool,
    style: PageStyle,
}

#[cfg(any(target_os = "android", test))]
#[derive(Default)]
struct SelectionGesture {
    press: Option<(egui::Pos2, f64)>,
    selecting: bool,
}

#[cfg(any(target_os = "android", test))]
impl SelectionGesture {
    const HOLD: f64 = 0.38;

    fn update(
        &mut self,
        input: &egui::InputState,
        area: egui::Rect,
        enabled: bool,
    ) -> Option<(egui::Pos2, egui::Pos2)> {
        if !enabled || input.multi_touch().is_some() {
            *self = Self::default();
            return None;
        }
        if input.pointer.button_pressed(PointerButton::Primary) {
            self.press = input
                .pointer
                .press_origin()
                .filter(|pos| area.contains(*pos))
                .map(|pos| (pos, input.time));
            self.selecting = false;
        }
        let (origin, started) = self.press?;
        let point = input
            .pointer
            .latest_pos()
            .or_else(|| {
                input.events.iter().rev().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        ..
                    } => Some(*pos),
                    _ => None,
                })
            })
            .unwrap_or(origin);
        if !self.selecting {
            if input.time - started >= Self::HOLD {
                self.selecting = true;
            } else if point.distance(origin) > 10.0 {
                self.press = None;
            }
        }
        let selection = self.selecting.then_some((origin, point));
        if !input.pointer.primary_down() {
            *self = Self::default();
        }
        selection
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Navigation {
    Page(i8),
    Chapter(i8),
    Tools,
}

fn tap_navigation(canvas: egui::Rect, x: f32, center_opens_tools: bool) -> Navigation {
    if center_opens_tools && (x - canvas.center().x).abs() <= canvas.width() * 0.20 {
        Navigation::Tools
    } else {
        Navigation::Page(if x < canvas.center().x { -1 } else { 1 })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Theme {
    Paper,
    White,
    Night,
}

impl Theme {
    fn name(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::White => "light",
            Self::Night => "dark",
        }
    }

    fn colors(self) -> (Color32, Color32) {
        match self {
            Self::Paper => (
                Color32::from_rgb(247, 244, 238),
                Color32::from_rgb(28, 27, 25),
            ),
            Self::White => (
                Color32::from_rgb(255, 253, 249),
                Color32::from_rgb(28, 27, 25),
            ),
            Self::Night => (
                Color32::from_rgb(20, 22, 26),
                Color32::from_rgb(236, 234, 228),
            ),
        }
    }
}

pub struct Shown {
    pub first: bool,
    pub layout_ms: Option<f64>,
    pub raster_ms: f64,
}

/// What the reader footer asked the shell to do. The reader owns the
/// page, the shell owns the sidebar and the bookmarks, so the bar only reports.
#[cfg(not(target_os = "android"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BarRequests {
    pub contents: bool,
    pub bookmark: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct PageGeometry {
    page: PageBox,
    scale: f32,
    gutter: Option<u32>,
}

fn mobile_margin(width: f32, choice: PageWidth) -> f32 {
    match choice {
        PageWidth::Narrow => (width * 0.11).clamp(28.0, 72.0),
        PageWidth::Medium => (width * 0.05).clamp(16.0, 28.0),
        PageWidth::Wide => (width * 0.025).clamp(8.0, 16.0),
    }
}

impl PageGeometry {
    fn new(
        available: egui::Vec2,
        font: f32,
        density: f32,
        spacing: crate::reading_preferences::LineSpacing,
        width: crate::reading_preferences::PageWidth,
    ) -> Self {
        let gutter = (available.x * 0.055).clamp(44.0, 112.0);
        let double = available.x >= 1120.0_f32.max(font * 46.0);
        let (low, high) = width.clamp();
        let column_width = (font * width.em()).clamp(low, high);
        let page_width = if double {
            column_width * 2.0 + gutter
        } else {
            column_width
        };
        let size =
            egui::vec2(available.x.min(page_width), available.y).max(egui::Vec2::splat(104.0));
        // Keep native raster buffers within the paginator's pixel budget on
        // high-DPI / ultrawide displays without reducing the logical viewport.
        let scale = density
            .clamp(1.0, 3.0)
            .min(128.0 / font)
            .min(4096.0 / size.x.max(size.y))
            .min((4_194_304.0 / (size.x * size.y)).sqrt());
        Self {
            page: PageBox {
                width: (size.x * scale).floor(),
                height: (size.y * scale).floor(),
                font_size: font * scale,
                line_height: font * spacing.factor() * scale,
            },
            scale,
            gutter: double.then_some((gutter * scale).round() as u32),
        }
    }
}

pub struct Reader {
    worker: LayoutWorker,
    book: Option<ReadingBook>,
    chapter_request: Option<ChapterRequest>,
    pending: Option<Request>,
    running: Option<(u64, Request, Theme, f32)>,
    next_id: u64,
    screen: Option<PageGeometry>,
    viewport_size: Option<egui::Vec2>,
    resize_deadline: Option<f64>,
    render_scale: f32,
    layout_dirty: bool,
    layout_worker_failed: bool,
    texture: Option<(TextureHandle, Theme)>,
    turn: Option<PageTurn>,
    page_style: PageStyle,
    scroll: ScrollPages,
    page: usize,
    page_count: usize,
    theme: Option<Theme>,
    follow_theme: Option<Theme>,
    #[cfg(not(target_os = "android"))]
    theme_changed: bool,
    font_px: f32,
    line_spacing: crate::reading_preferences::LineSpacing,
    page_width: crate::reading_preferences::PageWidth,
    missing_glyphs: usize,
    unsaved: Option<Loc>,
    first_page: bool,
    layout: Option<Arc<PageLayout>>,
    pub annotations: Vec<Annotation>,
    pub highlights: crate::insights::Highlights,
    selection: Option<(Loc, Loc)>,
    search_highlight: Option<(Loc, String)>,
    inline: InlineImages,
    inline_decode: Option<InlineDecode>,
    touch: TouchGesture,
    #[cfg(target_os = "android")]
    selection_gesture: SelectionGesture,
    selection_anchor: Option<egui::Rect>,
    #[cfg(target_os = "android")]
    tapped_annotation: Option<Annotation>,
    tools_requested: bool,
    #[cfg(not(target_os = "android"))]
    bar_requests: BarRequests,
}

impl Reader {
    #[cfg(not(target_os = "android"))]
    pub fn comic_source(&self) -> Option<String> {
        let book = self.book.as_ref()?;
        let mut segments = vm_core::segments::segment_chapter(book.chapter, &book.paragraphs);
        vm_core::segments::rank_segments(&mut segments, 1);
        let paragraphs = segments
            .iter()
            .find(|segment| segment.selected)
            .and_then(|segment| book.paragraphs.get(segment.start_para..=segment.end_para))
            .unwrap_or(&book.paragraphs);
        let excerpt: String = paragraphs
            .iter()
            .flat_map(|paragraph| paragraph.chars().chain(['\n']))
            .take(12_001)
            .collect();
        Some(excerpt)
    }

    pub fn new(worker: LayoutWorker) -> Self {
        Self {
            worker,
            book: None,
            chapter_request: None,
            pending: None,
            running: None,
            next_id: 0,
            screen: None,
            viewport_size: None,
            resize_deadline: None,
            render_scale: 1.0,
            layout_dirty: true,
            layout_worker_failed: false,
            texture: None,
            turn: None,
            page_style: PageStyle::default(),
            scroll: ScrollPages::default(),
            page: 0,
            page_count: 0,
            theme: None,
            follow_theme: None,
            #[cfg(not(target_os = "android"))]
            theme_changed: false,
            font_px: DEFAULT_FONT_SIZE,
            line_spacing: crate::reading_preferences::LineSpacing::default(),
            page_width: crate::reading_preferences::PageWidth::default(),
            missing_glyphs: 0,
            unsaved: None,
            first_page: true,
            layout: None,
            annotations: Vec::new(),
            highlights: Default::default(),
            selection: None,
            search_highlight: None,
            inline: InlineImages::default(),
            inline_decode: None,
            touch: TouchGesture::default(),
            #[cfg(target_os = "android")]
            selection_gesture: SelectionGesture::default(),
            selection_anchor: None,
            #[cfg(target_os = "android")]
            tapped_annotation: None,
            tools_requested: false,
            #[cfg(not(target_os = "android"))]
            bar_requests: BarRequests::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.book.is_some()
    }

    pub fn is_epub(&self) -> bool {
        self.book
            .as_ref()
            .is_some_and(|book| book.summary.format == vm_core::BookFormat::Epub)
    }
    pub fn book_id(&self) -> Option<&str> {
        self.book.as_ref().map(|book| book.summary.id.as_str())
    }
    pub fn chapter_index(&self) -> u32 {
        self.book.as_ref().map_or(0, |book| book.chapter)
    }
    pub fn chapter_count(&self) -> usize {
        self.book
            .as_ref()
            .map_or(0, |book| book.summary.chapter_count as usize)
    }

    pub fn toc_title(&self, index: usize) -> std::borrow::Cow<'_, str> {
        if let Some(book) = self.book.as_ref() {
            if let Some(title) = book.toc.get(index) {
                return title.as_str().into();
            }
            if index == book.chapter as usize {
                return book.title.as_str().into();
            }
        }
        format!("第{}部分", index + 1).into()
    }

    pub fn matching_chapters(&self, query: &str) -> Option<Vec<usize>> {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return None;
        }
        let book = self.book.as_ref()?;
        if book.toc.is_empty() {
            // For huge directories, jump directly by number without creating
            // a potentially unbounded list or scanning all labels per frame.
            let index = query
                .trim_start_matches('第')
                .trim_end_matches("部分")
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1));
            return Some(
                index
                    .filter(|&n| n < self.chapter_count())
                    .into_iter()
                    .collect(),
            );
        }
        Some(
            book.toc
                .iter()
                .enumerate()
                .filter_map(|(index, title)| title.to_lowercase().contains(&query).then_some(index))
                .collect(),
        )
    }
    pub fn loc(&self) -> Option<Loc> {
        self.book.as_ref().map(|book| book.loc)
    }
    #[cfg(target_os = "android")]
    pub fn take_tools_request(&mut self) -> bool {
        std::mem::take(&mut self.tools_requested)
    }

    pub fn book_title(&self) -> &str {
        self.book
            .as_ref()
            .map_or("", |book| book.summary.title.as_str())
    }

    #[cfg(target_os = "android")]
    pub fn paper_color(&self, night: bool) -> Color32 {
        self.effective_theme(night).colors().0
    }

    #[cfg(target_os = "android")]
    pub fn uses_dark_paper(&self, night: bool) -> bool {
        self.effective_theme(night) == Theme::Night
    }

    fn effective_theme(&self, night: bool) -> Theme {
        self.theme
            .or(self.follow_theme)
            .unwrap_or(if night { Theme::Night } else { Theme::Paper })
    }

    #[cfg(not(target_os = "android"))]
    pub fn set_follow_theme(&mut self, theme: &str) {
        self.follow_theme = match theme {
            "paper" => Some(Theme::Paper),
            "light" => Some(Theme::White),
            "dark" => Some(Theme::Night),
            _ => None,
        };
    }

    pub fn selection_anchor(&self) -> Option<egui::Rect> {
        self.selection.and(self.selection_anchor)
    }

    pub fn selection_ranges(&self) -> Vec<(Loc, u32)> {
        let Some((a, b)) = self.selection else {
            return Vec::new();
        };
        let Some(book) = self.book.as_ref() else {
            return Vec::new();
        };
        let (start, end) = (a.min(b), a.max(b));
        if start.chapter != book.chapter || end.chapter != book.chapter {
            return Vec::new();
        }
        (start.para..=end.para)
            .filter_map(|para| {
                let text = book.paragraphs.get(para as usize)?;
                let begin = if para == start.para { start.off } else { 0 };
                let finish = if para == end.para {
                    end.off
                } else {
                    text.chars().count() as u32
                };
                (begin < finish).then_some((
                    Loc {
                        para,
                        off: begin,
                        ..start
                    },
                    finish,
                ))
            })
            .collect()
    }

    pub fn clear_selection(&mut self) -> bool {
        self.selection_anchor = None;
        self.selection.take().is_some()
    }

    #[cfg(target_os = "android")]
    pub fn take_tapped_annotation(&mut self) -> Option<Annotation> {
        self.tapped_annotation.take()
    }

    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (start, end) = (a.min(b), a.max(b));
        let book = self.book.as_ref()?;
        if start == end || start.chapter != book.chapter || end.chapter != book.chapter {
            return None;
        }
        let mut selected = String::new();
        for para in start.para..=end.para {
            let chunk = book.paragraphs.get(para as usize)?;
            let begin = if para == start.para { start.off } else { 0 };
            let chars = if para == end.para {
                end.off - begin
            } else {
                u32::MAX
            };
            if para > start.para {
                selected.push('\n');
            }
            selected.extend(chunk.chars().skip(begin as usize).take(chars as usize));
        }
        (!selected.is_empty()).then_some(selected)
    }

    pub fn scene_source(&self) -> Option<String> {
        self.selected_text().or_else(|| {
            let page = self.visible_page()?;
            let text = self.page_text(&page, vm_ai::cast::MAX_PASSAGE);
            (!text.trim().is_empty()).then_some(text)
        })
    }

    pub fn visible_page(&self) -> Option<crate::insights::Page> {
        let book = self.book.as_ref()?;
        let layout = self.layout.as_ref()?;
        let start = layout.page_start(self.page)?;
        if start.chapter != book.chapter || self.page_count == 0 {
            return None;
        }
        Some(crate::insights::Page {
            book: book.summary.id.clone(),
            start,
            end: layout.page_start(self.page + 1),
        })
    }

    pub fn page_text(&self, page: &crate::insights::Page, limit: usize) -> String {
        let Some(book) = &self.book else {
            return String::new();
        };
        let mut remaining = limit;
        let mut text = String::new();
        for (i, line) in book
            .paragraphs
            .iter()
            .enumerate()
            .skip(page.start.para as usize)
        {
            let index = i as u32;
            if remaining == 0 || page.end.is_some_and(|end| end.para < index) {
                break;
            }
            let skip = if index == page.start.para {
                page.start.off as usize
            } else {
                0
            };
            let count = page
                .end
                .filter(|end| end.para == index)
                .map_or(remaining, |end| (end.off as usize).saturating_sub(skip));
            if count == 0 {
                break;
            }
            if !text.is_empty() {
                text.push('\n');
                remaining -= 1;
            }
            for ch in line.chars().skip(skip).take(count.min(remaining)) {
                text.push(ch);
                remaining -= 1;
            }
        }
        text
    }

    pub fn set_cards(&mut self, page: &crate::insights::Page, cast: &vm_ai::cast::Cast) {
        if let Some(book) = &self.book {
            self.highlights.marks = crate::insights::markers(cast, page, &book.paragraphs);
        }
    }

    pub fn current_paragraph(&self) -> Option<String> {
        let book = self.book.as_ref()?;
        book.paragraphs.get(book.loc.para as usize).cloned()
    }

    pub fn preferences(&self) -> (f32, Option<&'static str>) {
        let theme = self.theme.map(Theme::name);
        (self.font_px, theme)
    }

    /// The reader's two layout choices, kept in sync with the settings panel.
    pub fn layout(
        &self,
    ) -> (
        crate::reading_preferences::LineSpacing,
        crate::reading_preferences::PageWidth,
    ) {
        (self.line_spacing, self.page_width)
    }

    /// Title of the chapter currently rendered.
    pub fn chapter_title(&self) -> &str {
        self.book.as_ref().map_or("", |book| book.title.as_str())
    }

    /// One-based page position inside the current chapter, plus the page count.
    pub fn page_position(&self) -> (usize, usize) {
        (self.page + 1, self.page_count)
    }

    /// The footer reports sidebar and bookmark requests here; the shell
    /// drains them once per frame.
    #[cfg(not(target_os = "android"))]
    pub fn take_bar_requests(&mut self) -> BarRequests {
        std::mem::take(&mut self.bar_requests)
    }

    #[cfg(not(target_os = "android"))]
    pub fn take_theme_change(&mut self) -> Option<Option<&'static str>> {
        self.theme_changed.then(|| {
            self.theme_changed = false;
            self.theme.map(Theme::name)
        })
    }

    pub fn apply_preferences(&mut self, font: f32, theme: Option<&str>) {
        let size = crate::reading_preferences::snap_font(font);
        if self.font_px != size {
            self.font_px = size;
            self.layout_dirty = true;
        }
        self.theme = match theme {
            Some("paper") => Some(Theme::Paper),
            Some("light") => Some(Theme::White),
            Some("dark") => Some(Theme::Night),
            _ => None,
        };
    }

    /// Apply the line spacing and column width chosen in either settings
    /// surface. Returns `true` when the page has to be repaginated.
    pub fn apply_layout(
        &mut self,
        spacing: crate::reading_preferences::LineSpacing,
        width: crate::reading_preferences::PageWidth,
    ) -> bool {
        if self.line_spacing == spacing && self.page_width == width {
            return false;
        }
        self.line_spacing = spacing;
        self.page_width = width;
        self.layout_dirty = true;
        true
    }

    pub fn page_style(&self) -> PageStyle {
        self.page_style
    }

    pub fn set_page_style(&mut self, style: PageStyle) {
        if self.page_style != style {
            if self.pending.is_none()
                && self.running.is_none()
                && self.chapter_request.is_none()
                && ((self.page_style == PageStyle::Continuous && self.scroll.offset < 0.0)
                    || (style == PageStyle::Continuous && self.layout.is_some()))
            {
                if let Some(loc) = self.loc() {
                    self.pending = Some(Request {
                        position: Flip::Keep(loc),
                        persist_page_start: false,
                        turn: 0,
                    });
                }
            }
            self.page_style = style;
            self.turn = None;
            self.scroll = ScrollPages::default();
            self.touch = TouchGesture::default();
        }
    }

    pub fn navigation_has_focus(&self, ctx: &egui::Context) -> bool {
        self.is_open() && ctx.memory(|memory| memory.has_focus(page_surface_id()))
    }

    fn observe_viewport(&mut self, size: egui::Vec2, now: f64) -> bool {
        if self.viewport_size != Some(size) {
            self.viewport_size = Some(size);
            self.resize_deadline = self.screen.is_some().then_some(now + 0.12);
        }
        match self.resize_deadline {
            Some(deadline) if now < deadline => true,
            Some(_) => {
                self.resize_deadline = None;
                false
            }
            None => false,
        }
    }

    pub fn highlight_search(&mut self, loc: Loc, query: &str) {
        self.search_highlight = Some((loc, query.to_owned()));
    }

    fn search_range(&self) -> Option<(Loc, Loc)> {
        let (loc, query) = self.search_highlight.as_ref()?;
        let book = self.book.as_ref()?;
        if book.chapter != loc.chapter {
            return None;
        }
        let para = book.paragraphs.get(loc.para as usize)?;
        let mut source = para.chars().skip(loc.off as usize);
        let folded = query.to_lowercase();
        let mut matched = folded.chars();
        let mut consumed = 0;
        while let Some(target) = matched.next() {
            let value = source.next()?;
            consumed += 1;
            let mut lower = value.to_lowercase();
            if lower.next() != Some(target) || !lower.all(|ch| matched.next() == Some(ch)) {
                return None;
            }
        }
        (consumed != 0).then_some((
            *loc,
            Loc {
                off: loc.off + consumed,
                ..*loc
            },
        ))
    }

    pub fn inline_illustrations(&mut self, id: &str, chapter: u32, entries: &[Illustration]) {
        if !self.is_epub() || self.book_id() != Some(id) || self.chapter_index() != chapter {
            return;
        }
        let anchors: Arc<[IllustrationAnchor]> = entries
            .iter()
            .map(|item| IllustrationAnchor {
                ordinal: item.ordinal,
                before_para: item.before_para,
            })
            .collect();
        self.inline.awaiting_list = false;
        if self.inline.anchors != anchors {
            self.inline.anchors = anchors;
            self.layout_dirty = true;
        }
    }

    pub fn inline_illustrations_failed(&mut self) {
        self.inline.awaiting_list = false;
    }

    pub fn inline_image_request(&mut self) -> Option<Command> {
        if self.inline.waiting.is_some()
            || self.inline.awaiting_list
            || self.inline_decode.is_some()
        {
            return None;
        }
        let book = self.book.as_ref()?;
        let layout = self.layout.as_ref()?;
        let ordinal = nearby_pages(self.page, self.page_count, self.page_style)
            .flat_map(|page| layout.illustrations(page))
            .map(|item| item.ordinal)
            .find(|&ordinal| {
                !self
                    .inline
                    .textures
                    .iter()
                    .any(|(loaded, _)| *loaded == ordinal)
            })?;
        self.inline.waiting = Some((book.chapter, ordinal));
        Some(Command::ReadIllustration {
            book_id: book.summary.id.clone(),
            chapter: book.chapter,
            ordinal,
        })
    }

    pub fn receive_inline_image(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        chapter: u32,
        ordinal: u32,
        image: &IllustrationImage,
    ) {
        if self.book_id() != Some(id)
            || self.inline.waiting != Some((chapter, ordinal))
            || self.inline_decode.is_some()
        {
            return;
        }
        let bytes = image.bytes.clone();
        let (tx, rx) = bounded(1);
        let ctx = ctx.clone();
        if std::thread::Builder::new()
            .name("velmira-inline-illustration".into())
            .spawn(move || {
                let result = vm_media::decode_page(&bytes, MAX_INLINE_EDGE).ok();
                let _ = tx.send(result);
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.inline_decode = Some(InlineDecode {
                receiver: rx,
                book_id: id.to_owned(),
                chapter,
                ordinal,
            });
        } else {
            self.inline_image_failed();
        }
    }

    pub fn inline_image_failed(&mut self) {
        if self.inline_decode.is_none() {
            self.finish_image(None);
        }
    }

    fn finish_image(&mut self, texture: Option<TextureHandle>) {
        if let Some((chapter, ordinal)) = self.inline.waiting.take() {
            if self.chapter_index() == chapter
                && self.layout.as_ref().is_some_and(|layout| {
                    nearby_pages(self.page, self.page_count, self.page_style).any(|page| {
                        layout
                            .illustrations(page)
                            .iter()
                            .any(|item| item.ordinal == ordinal)
                    })
                })
            {
                self.inline.textures.push((ordinal, texture));
            }
        }
    }

    fn poll_inline_images(&mut self, ctx: &egui::Context) {
        let Some(decode) = self.inline_decode.as_ref() else {
            return;
        };
        let image = match decode.receiver.try_recv() {
            Ok(image) => image,
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => return,
        };
        let current = self.book_id() == Some(decode.book_id.as_str())
            && self.inline.waiting == Some((decode.chapter, decode.ordinal));
        self.inline_decode = None;
        if current {
            let texture = image.map(|image| {
                ctx.load_texture(
                    "reader-inline-illustration",
                    ColorImage::from_rgba_unmultiplied(
                        [image.width as usize, image.height as usize],
                        &image.pixels,
                    ),
                    TextureOptions::LINEAR,
                )
            });
            self.finish_image(texture);
        }
    }

    pub fn open(&mut self, summary: BookSummary, toc: Vec<String>, index: u32, chapter: Chapter) {
        let saved = summary.progress.filter(|loc| loc.chapter == index);
        let loc = saved.unwrap_or(Loc {
            chapter: index,
            ..Loc::default()
        });
        self.close();
        self.book = Some(ReadingBook {
            summary,
            toc,
            chapter: index,
            title: chapter.title,
            paragraphs: chapter.paragraphs.into(),
            loc,
        });
        self.pending = Some(Request {
            position: saved.map_or(Flip::First, Flip::Keep),
            persist_page_start: false,
            turn: 0,
        });
        self.inline.awaiting_list = self.is_epub();
    }

    pub fn ready(&self) -> bool {
        self.texture.is_some()
    }

    #[cfg(not(target_os = "android"))]
    pub fn advance_automatically(&mut self) -> (bool, Option<(u32, bool)>) {
        if self.pending.is_some() || self.running.is_some() || self.chapter_request.is_some() {
            return (true, None);
        }
        let Some(book) = self.book.as_ref() else {
            return (false, None);
        };
        let has_next =
            self.page + 1 < self.page_count || book.chapter + 1 < book.summary.chapter_count;
        let step = has_next
            .then(|| self.request_navigation(Navigation::Page(1)))
            .flatten();
        (has_next, step)
    }

    pub fn close(&mut self) {
        self.book = None;
        self.texture = None;
        self.turn = None;
        self.scroll = ScrollPages::default();
        self.pending = None;
        self.running = None;
        self.chapter_request = None;
        self.unsaved = None;
        self.page_count = 0;
        self.layout_dirty = true;
        self.resize_deadline = None;
        self.layout_worker_failed = false;
        self.first_page = true;
        self.missing_glyphs = 0;
        self.layout = None;
        self.annotations.clear();
        self.highlights = Default::default();
        self.clear_selection();
        #[cfg(target_os = "android")]
        {
            self.tapped_annotation = None;
            self.selection_gesture = SelectionGesture::default();
        }
        self.tools_requested = false;
        self.search_highlight = None;
        self.inline = InlineImages::default();
        self.touch = TouchGesture::default();
    }

    pub fn prepare_jump(&mut self, loc: Loc) -> Option<(String, u32)> {
        let request = Request {
            position: Flip::Keep(loc),
            persist_page_start: false,
            turn: self
                .book
                .as_ref()
                .map_or(0, |book| match loc.cmp(&book.loc) {
                    std::cmp::Ordering::Less => -1,
                    std::cmp::Ordering::Greater => 1,
                    std::cmp::Ordering::Equal => 0,
                }),
        };
        self.request_chapter(loc.chapter, request)
    }

    pub fn prepare_adjacent(&mut self, index: u32, last_page: bool) -> Option<(String, u32)> {
        let direction = if index < self.chapter_index() { -1 } else { 1 };
        self.request_chapter(
            index,
            Request {
                position: if last_page { Flip::Last } else { Flip::First },
                persist_page_start: true,
                turn: direction,
            },
        )
    }

    fn request_chapter(&mut self, index: u32, request: Request) -> Option<(String, u32)> {
        let book = self.book.as_ref()?;
        if self.chapter_request.is_some() || index >= book.summary.chapter_count {
            return None;
        }
        if index == book.chapter {
            self.pending = Some(request);
            if matches!(request.position, Flip::Keep(_)) {
                // Keep only this jump's result, including when a resize is in flight.
                self.running = None;
            }
            return None;
        }
        self.chapter_request = Some(ChapterRequest { index, request });
        Some((book.summary.id.clone(), index))
    }

    pub fn reset_load(&mut self) {
        self.chapter_request = None;
    }

    pub fn chapter_read(&mut self, id: &str, index: u32, chapter: Chapter) -> bool {
        let (Some(book), Some(request)) = (&mut self.book, self.chapter_request) else {
            return false;
        };
        if book.summary.id != id || request.index != index {
            return false;
        }
        self.chapter_request = None;
        book.chapter = index;
        book.title = chapter.title;
        book.paragraphs = chapter.paragraphs.into();
        book.loc = Loc {
            chapter: index,
            ..Loc::default()
        };
        self.turn = None;
        self.scroll = ScrollPages::default();
        self.running = None;
        self.layout_dirty = true;
        self.pending = Some(request.request);
        self.page_count = 0;
        self.layout = None;
        self.annotations.clear();
        self.highlights = Default::default();
        self.selection = None;
        self.inline = InlineImages {
            awaiting_list: self.is_epub(),
            ..InlineImages::default()
        };
        self.touch = TouchGesture::default();
        true
    }

    pub fn unsaved(&self) -> Option<(String, Loc)> {
        Some((self.book.as_ref()?.summary.id.clone(), self.unsaved?))
    }

    pub fn progress_sent(&mut self, loc: Loc) {
        if self.unsaved == Some(loc) {
            self.unsaved = None;
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context) -> Option<Result<Shown, String>> {
        self.poll_inline_images(ctx);
        loop {
            let (id, result) = match self.worker.receive.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => {
                    let running = self.running.take().is_some();
                    let pending = self.pending.take().is_some();
                    let failed = std::mem::take(&mut self.layout_worker_failed);
                    return (running || pending || failed)
                        .then(|| Err("Layout worker exited".into()));
                }
            };
            if self.scroll.loading.is_some_and(|(token, _, _)| token == id) {
                let (_, expected, theme) = self.scroll.loading.take().unwrap();
                if self.running.is_some()
                    || self.layout_dirty
                    || !self
                        .texture
                        .as_ref()
                        .is_some_and(|(_, current)| *current == theme)
                {
                    continue;
                }
                let Ok(page) = result else {
                    // Avoid a redraw/retry loop. A normal page turn or reflow
                    // replaces the cache and enables prefetch again.
                    self.scroll.prefetch_failed = true;
                    continue;
                };
                if page.index == expected
                    && page.index.abs_diff(self.page) == 1
                    && !self.scroll.neighbours.iter().any(|(i, _)| *i == page.index)
                    && self
                        .layout
                        .as_ref()
                        .is_some_and(|l| Arc::ptr_eq(l, &page.layout))
                {
                    let texture =
                        ctx.load_texture("reader-neighbour", page.image, TextureOptions::LINEAR);
                    self.scroll.neighbours.push((page.index, texture));
                }
                continue;
            }
            let Some((active, request, theme, scale)) = self.running else {
                continue;
            };
            if id != active {
                continue;
            }
            self.running = None;
            let rendered = match result {
                Ok(rendered) => rendered,
                Err(error) => {
                    self.layout_dirty = true;
                    return Some(Err(error));
                }
            };
            let Some(book) = &mut self.book else { continue };
            let target = match request.position {
                Flip::Keep(loc) if !request.persist_page_start => loc,
                _ => rendered.start,
            };
            let target = rendered
                .layout
                .page_for(target)
                .map_or(rendered.start, |_| target);
            if book.summary.progress != Some(target) {
                book.loc = target;
                book.summary.progress = Some(target);
                self.unsaved = Some(target);
            }
            if self
                .search_highlight
                .as_ref()
                .is_some_and(|(loc, _)| rendered.layout.page_for(*loc) != Some(rendered.index))
            {
                self.search_highlight = None;
            }
            let image = rendered.image;
            self.scroll = ScrollPages::default();
            if self.page_style == PageStyle::Continuous
                && matches!(request.position, Flip::Keep(_))
                && rendered.index + 1 < rendered.count
            {
                // Apply after the neighbour is ready, so there is no blank strip.
                self.scroll.restore = rendered
                    .layout
                    .line_top(rendered.index, target)
                    .filter(|y| *y > 0.0)
                    .map(|y| y / scale);
            }
            if request.turn != 0 && self.page_style != PageStyle::Continuous {
                let illustrations = self.layout.as_ref().map_or_else(Vec::new, |layout| {
                    layout
                        .illustrations(self.page)
                        .iter()
                        .filter_map(|item| {
                            self.inline.textures.iter().find_map(|(id, texture)| {
                                (*id == item.ordinal)
                                    .then_some(texture.as_ref())
                                    .flatten()
                                    .map(|texture| (texture.clone(), item.rect))
                            })
                        })
                        .collect()
                });
                self.turn = self.texture.take().map(|(previous, theme)| PageTurn {
                    previous,
                    scale: self.render_scale,
                    theme,
                    direction: f32::from(request.turn),
                    start: ctx.input(|input| input.time),
                    illustrations,
                });
            }
            if let Some((texture, rendered_theme)) = &mut self.texture {
                texture.set(image, TextureOptions::LINEAR);
                *rendered_theme = theme;
            } else {
                self.texture = Some((
                    ctx.load_texture("reader-page", image, TextureOptions::LINEAR),
                    theme,
                ));
            }
            self.render_scale = scale;
            self.page = rendered.index;
            self.page_count = rendered.count;
            self.missing_glyphs = rendered.missing_glyphs;
            self.layout = Some(rendered.layout);
            if let Some(layout) = &self.layout {
                self.inline.textures.retain(|(id, _)| {
                    layout
                        .illustrations(self.page)
                        .iter()
                        .any(|item| item.ordinal == *id)
                });
            }
            // Docking selection actions changes the available page height.
            // Preserve the selection during this same-position reflow.
            if !matches!(request.position, Flip::Keep(_)) || request.turn != 0 {
                self.selection = None;
            }
            let first = std::mem::replace(&mut self.first_page, false);
            return Some(Ok(Shown {
                first,
                layout_ms: rendered.layout_ms,
                raster_ms: rendered.raster_ms,
            }));
        }
    }

    // A cached turn only swaps handles. Keep the outgoing page for a
    // reverse turn. Reflow or a chapter change drops both neighbours.
    fn cached_turn(&mut self, ctx: &egui::Context, theme: Theme) -> bool {
        let Some(Request {
            position: Flip::Page(page),
            turn,
            ..
        }) = self.pending
        else {
            return false;
        };
        if self.running.is_some()
            || self.layout_dirty
            || self.chapter_request.is_some()
            || self.page_style == PageStyle::Continuous
            || self.page.abs_diff(page) != 1
        {
            return false;
        }
        let (Some(book), Some(layout), Some((current, old_theme))) =
            (&mut self.book, &self.layout, &mut self.texture)
        else {
            return false;
        };
        if *old_theme != theme || book.summary.format != vm_core::BookFormat::Txt {
            return false;
        }
        let Some(loc) = layout.page_start(page) else {
            return false;
        };
        let Some((index, next)) = self.scroll.neighbours.iter_mut().find(|(i, _)| *i == page)
        else {
            return false;
        };
        *index = self.page;
        std::mem::swap(current, next);
        self.turn = Some(PageTurn {
            previous: next.clone(),
            scale: self.render_scale,
            theme,
            direction: f32::from(turn),
            start: ctx.input(|i| i.time),
            illustrations: Vec::new(),
        });
        self.page = page;
        self.scroll
            .neighbours
            .retain(|(i, _)| i.abs_diff(page) == 1);
        self.pending = None;
        self.selection = None;
        if self
            .search_highlight
            .as_ref()
            .is_some_and(|(mark, _)| layout.page_for(*mark) != Some(page))
        {
            self.search_highlight = None;
        }
        book.loc = loc;
        if book.summary.progress != Some(loc) {
            book.summary.progress = Some(loc);
            self.unsaved = Some(loc);
        }
        ctx.request_repaint();
        true
    }

    fn prefetch_neighbour(&mut self, ctx: &egui::Context, theme: Theme) {
        if self.scroll.loading.is_some() || self.scroll.prefetch_failed || self.texture.is_none() {
            return;
        }
        for page in [self.page + 1, self.page.wrapping_sub(1)] {
            if page >= self.page_count || self.scroll.neighbours.iter().any(|(i, _)| *i == page) {
                continue;
            }
            self.next_id = self.next_id.wrapping_add(1);
            let cmd = LayoutCommand::Flip {
                position: Flip::Page(page),
                color: theme.colors().1.to_array(),
            };
            match self.worker.send.try_send((self.next_id, cmd)) {
                Ok(()) => self.scroll.loading = Some((self.next_id, page, theme)),
                Err(TrySendError::Full(_)) => ctx.request_repaint_after(Duration::from_millis(20)),
                Err(TrySendError::Disconnected(_)) => {}
            }
            break;
        }
    }

    /// Keep the page occupying most of the viewport as the active one.
    /// Swapping with a prepared texture leaves the text under the finger fixed.
    fn scroll_by(&mut self, delta: f32, height: f32) {
        if delta == 0.0 || height <= 0.0 {
            return;
        }
        let offset = (self.scroll.offset + delta).clamp(-height, height);
        let step = if offset > 0.0 { 1 } else { -1 };
        let neighbour = self.page.checked_add_signed(step);
        let Some(slot) = self
            .scroll
            .neighbours
            .iter()
            .position(|(index, _)| Some(*index) == neighbour)
        else {
            // Stop at the chapter boundary or wait for a pending raster.
            if self.scroll.offset * offset <= 0.0 {
                self.scroll.offset = 0.0;
            }
            return;
        };
        self.clear_selection();
        self.scroll.offset = offset;
        if offset.abs() <= height * 0.5 {
            return;
        }
        let (index, texture) = &mut self.scroll.neighbours[slot];
        let Some((current, _)) = &mut self.texture else {
            return;
        };
        std::mem::swap(&mut self.page, index);
        std::mem::swap(current, texture);
        self.scroll.offset -= step as f32 * height;
        self.scroll
            .neighbours
            .retain(|(index, _)| index.abs_diff(self.page) == 1);
        if let Some(layout) = &self.layout {
            self.inline.textures.retain(|(id, _)| {
                nearby_pages(self.page, self.page_count, self.page_style).any(|page| {
                    layout
                        .illustrations(page)
                        .iter()
                        .any(|item| item.ordinal == *id)
                })
            });
        }
    }

    // The most visible page can start well below the top of the viewport.
    // Moving straight to its successor would skip the remaining text. Keep
    // a line of overlap when advancing from a partially scrolled page.
    fn scroll_one_screen(&mut self, step: i8, height: f32, margin: f32) -> bool {
        if self.page_style != PageStyle::Continuous
            || self.pending.is_some()
            || self.running.is_some()
            || self.chapter_request.is_some()
            || self.layout_dirty
        {
            return false;
        }
        let distance = if self.scroll.offset == 0.0 {
            height
        } else {
            (height - 2.0 * margin - self.font_px * self.line_spacing.factor()).max(height * 0.5)
        };
        let before = (self.page, self.scroll.offset);
        self.scroll_by(f32::from(step) * distance, height);
        if before == (self.page, self.scroll.offset) {
            // No cached neighbour or a chapter boundary. Use normal navigation.
            return false;
        }
        self.scroll.restore = None;
        self.remember_scroll_position(height);
        true
    }

    fn remember_scroll_position(&mut self, height: f32) {
        let (Some(book), Some(layout)) = (&mut self.book, &self.layout) else {
            return;
        };
        let (page, top) = if self.scroll.offset < 0.0 && self.page > 0 {
            (self.page - 1, height + self.scroll.offset)
        } else {
            (self.page, self.scroll.offset)
        };
        if let Some(loc) = layout.first_visible_line(page, top * self.render_scale) {
            if book.summary.progress != Some(loc) {
                book.loc = loc;
                book.summary.progress = Some(loc);
                self.unsaved = Some(loc);
            }
        }
    }

    fn request_navigation(&mut self, navigation: Navigation) -> Option<(u32, bool)> {
        if navigation == Navigation::Tools {
            self.tools_requested = true;
            return None;
        }
        if self.pending.is_some() || self.running.is_some() || self.chapter_request.is_some() {
            return None;
        }
        let book = self.book.as_ref()?;
        match navigation {
            Navigation::Tools => None,
            Navigation::Chapter(step) => {
                let chapter = book.chapter.checked_add_signed(i32::from(step))?;
                (chapter < book.summary.chapter_count).then_some((chapter, false))
            }
            Navigation::Page(step) => {
                if self.page_count == 0 || self.layout_dirty {
                    return None;
                }
                let page = self.page.checked_add_signed(isize::from(step));
                if let Some(page) = page.filter(|page| *page < self.page_count) {
                    self.pending = Some(Request {
                        position: Flip::Page(page),
                        persist_page_start: true,
                        turn: step,
                    });
                    return None;
                }
                let chapter = book.chapter.checked_add_signed(i32::from(step))?;
                (chapter < book.summary.chapter_count).then_some((chapter, step < 0))
            }
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        chinese: bool,
        resizing: bool,
        dialog_open: bool,
        #[cfg(not(target_os = "android"))] keyboard_enabled: bool,
        #[cfg(target_os = "android")] tap_area: egui::Rect,
        #[cfg(target_os = "android")] selection_menu: Option<egui::Rect>,
    ) -> Option<(u32, bool)> {
        let tr = |zh: &'static str, en: &'static str| if chinese { zh } else { en };
        let book = self.book.as_ref()?;
        let night = ui.visuals().dark_mode;
        let p = crate::theme::palette(night);
        let chapter_count = book.summary.chapter_count.max(1);
        let current_chapter = book.chapter;
        let current_loc = book.loc;
        // The chapter title and the reading settings live in the shell's slim
        // reader bar and its settings popover, so the page keeps the full
        // window height.
        let mut navigation = None;
        #[cfg(target_os = "android")]
        let keyboard_enabled = true;
        let mobile = cfg!(target_os = "android");
        if !mobile && self.missing_glyphs > 0 {
            ui.label(tr(
                "部分文字缺少字形。请安装包含这些文字的系统字体。",
                "Some glyphs are missing. Install a system font that covers this text.",
            ));
        }
        let available = ui.available_size().max(egui::Vec2::ZERO);
        let now = ui.input(|input| input.time);
        let resizing = resizing || self.observe_viewport(available, now);
        if resizing {
            if let Some(deadline) = self.resize_deadline {
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64((deadline - now).max(0.0)));
            }
        }
        let margin = if mobile {
            egui::vec2(mobile_margin(available.x, self.page_width), 13.0)
        } else {
            egui::vec2((available.x * 0.04).clamp(12.0, 36.0), 14.0)
        };
        let footer = if mobile { 34.0 } else { 60.0 };
        let size = egui::vec2(available.x, (available.y - footer).max(0.0));
        let geometry = PageGeometry::new(
            size - margin * 2.0,
            self.font_px,
            ui.ctx().pixels_per_point(),
            self.line_spacing,
            self.page_width,
        );
        if !resizing && self.screen != Some(geometry) {
            self.screen = Some(geometry);
            self.layout_dirty = true;
            self.turn = None;
        }
        let theme = self.effective_theme(night);
        let displayed_theme = self.texture.as_ref().map_or(theme, |(_, theme)| *theme);
        if !resizing
            && (self.layout_dirty || displayed_theme != theme)
            && self.pending.is_none()
            && self.running.is_none()
            && self.chapter_request.is_none()
        {
            self.pending = Some(Request {
                position: Flip::Keep(current_loc),
                persist_page_start: false,
                turn: 0,
            });
        }
        if (!resizing || self.texture.is_none()) && !self.inline.awaiting_list {
            self.submit(ui.ctx(), geometry, theme);
        }
        let (_, rect) = ui.allocate_space(size);
        #[cfg(target_os = "android")]
        let tap_area = rect.intersect(tap_area);
        #[cfg(not(target_os = "android"))]
        let tap_area = rect;
        let response = ui.interact(tap_area, page_surface_id(), egui::Sense::click_and_drag());
        let blocked = dialog_open || egui::Popup::is_any_open(ui.ctx()) || resizing;
        let stopping = self.scroll.velocity != 0.0 && ui.input(|i| i.pointer.any_pressed());
        if stopping || blocked || !ui.input(|i| i.focused) {
            self.scroll.velocity = 0.0;
        }
        let (touch_page, touch_input) = ui.input(|input| {
            if input.focused {
                self.touch.style = self.page_style;
                if self.touch.active.is_empty() {
                    self.touch.began_at_first = self.scroll.offset == 0.0 && self.page == 0;
                    self.touch.began_at_last =
                        self.scroll.offset == 0.0 && self.page + 1 == self.page_count;
                }
                if input.pointer.any_pressed() {
                    // A tap brakes a fling. A second drag can still begin immediately.
                    self.touch.suppress_tap = stopping;
                }
                self.touch.update(&input.events, tap_area, !blocked)
            } else {
                self.touch = TouchGesture::default();
                (None, false)
            }
        });
        let time = ui.input(|input| input.time);
        let progress = self
            .turn
            .as_ref()
            .map(|turn| ((time - turn.start) / PAGE_TURN_SECONDS) as f32);
        if progress.is_some_and(|progress| progress >= 1.0) {
            self.turn = None;
        }
        #[cfg(target_os = "android")]
        let selection_update = ui.input(|input| {
            self.selection_gesture.update(
                input,
                tap_area,
                !blocked
                    && input.focused
                    && self.turn.is_none()
                    && !input
                        .pointer
                        .press_origin()
                        .is_some_and(|pos| selection_menu.is_some_and(|rect| rect.contains(pos)))
                    && !self.layout_dirty
                    && self.running.is_none(),
            )
        });
        #[cfg(target_os = "android")]
        if self.selection_gesture.press.is_some() && selection_update.is_none() {
            ui.ctx().request_repaint_after(Duration::from_millis(20));
        }

        let mut tap = None;
        if !blocked {
            if keyboard_enabled
                && (!ui.ctx().wants_keyboard_input() || self.navigation_has_focus(ui.ctx()))
            {
                navigation = ui.input(|input| keyboard_navigation(input).or(navigation));
            }
            if let Some(action) = touch_page {
                navigation = Some(action);
                tap = self.touch.tap;
            } else if response.clicked_by(PointerButton::Primary) && !touch_input {
                if let Some(pointer) = response.interact_pointer_pos() {
                    navigation = Some(tap_navigation(tap_area, pointer.x, mobile));
                    tap = Some(pointer);
                    response.request_focus();
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            let over_menu =
                tap.is_some_and(|point| selection_menu.is_some_and(|rect| rect.contains(point)));
            if selection_update.is_some() || over_menu || (tap.is_some() && self.clear_selection())
            {
                navigation = None;
                tap = None;
            }
        }
        #[cfg(not(target_os = "android"))]
        if tap.is_some() && self.clear_selection() {
            navigation = None;
            tap = None;
        }
        if navigation.is_some_and(|action| action != Navigation::Tools) && tap.is_none() {
            self.selection = None;
        }
        let idle = self.running.is_none()
            && self.pending.is_none()
            && self.chapter_request.is_none()
            && !self.layout_dirty;
        if idle
            && displayed_theme == theme
            && !resizing
            && (self.page_style == PageStyle::Continuous
                || (self
                    .book
                    .as_ref()
                    .is_some_and(|b| b.summary.format == vm_core::BookFormat::Txt)
                    && self
                        .texture
                        .as_ref()
                        .is_some_and(|(texture, _)| texture.byte_size() <= 8 * 1024 * 1024)))
        {
            self.prefetch_neighbour(ui.ctx(), theme);
        }
        if self.page_style == PageStyle::Continuous && idle {
            if self
                .scroll
                .neighbours
                .iter()
                .any(|(idx, _)| *idx == self.page + 1)
            {
                if let Some(offset) = self.scroll.restore.take() {
                    self.scroll_by(offset, rect.height());
                }
            }
            let focused = ui.input(|i| i.focused);
            #[cfg(target_os = "android")]
            let selecting = selection_update.is_some();
            #[cfg(not(target_os = "android"))]
            let selecting = false;
            let mut wheeling = false;
            if !blocked && focused && !selecting && navigation.is_none() {
                let wheel = if !touch_input && response.hovered() {
                    -ui.input(|input| input.smooth_scroll_delta.y)
                } else {
                    0.0
                };
                let delta = if touch_input {
                    self.scroll.velocity = self.touch.release_velocity(time);
                    self.touch.scroll_delta
                } else if wheel != 0.0 {
                    wheeling = true;
                    self.scroll.velocity = 0.0;
                    wheel
                } else {
                    self.scroll.coast(ui.input(|i| i.stable_dt))
                };
                if delta != 0.0 {
                    self.scroll.restore = None;
                    let before = (self.page, self.scroll.offset);
                    self.scroll_by(delta, rect.height());
                    if (self.page, self.scroll.offset) != before {
                        self.scroll.moved = true;
                    } else {
                        self.scroll.velocity = 0.0;
                    }
                }
            } else {
                self.scroll.velocity = 0.0;
            }
            if wheeling || self.scroll.velocity != 0.0 {
                ui.ctx().request_repaint();
            }
            // One progress write when the gesture settles, never one per frame.
            if self.scroll.moved
                && (blocked
                    || !focused
                    || (!wheeling && self.touch.active.is_empty() && self.scroll.velocity == 0.0))
            {
                self.remember_scroll_position(rect.height());
                self.scroll.moved = false;
                ui.ctx().request_repaint();
            }
        }
        let copy_requested = !blocked
            && keyboard_enabled
            && (self.navigation_has_focus(ui.ctx()) || !ui.ctx().wants_keyboard_input())
            && ui.input(|input| {
                input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::Copy))
            });
        if copy_requested {
            if let Some(text) = self.selected_text() {
                ui.ctx().copy_text(text);
            }
        }
        let (bg, fg) = displayed_theme.colors();
        let mut incoming = rect;
        let painter = ui.painter_at(rect);
        if let (Some(turn), Some(progress)) = (&self.turn, progress) {
            let eased = 1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3);
            let vertical = self.page_style == PageStyle::Scroll;
            let distance = if vertical {
                egui::vec2(0.0, rect.height())
            } else {
                egui::vec2(0.22 * rect.width(), 0.0)
            } * turn.direction;
            let outgoing = rect.translate(-distance * eased);
            incoming = rect.translate(distance * (1.0 - eased));
            painter.rect_filled(rect, 0, turn.theme.colors().0);
            let old_body = text_rect(outgoing, turn.previous.size_vec2() / turn.scale, margin.y);
            painter.image(
                turn.previous.id(),
                old_body,
                IMAGE_UV,
                Color32::WHITE.gamma_multiply(1.0 - eased),
            );
            for (image, slot) in &turn.illustrations {
                paint_illustration(
                    &painter,
                    image,
                    illustration_rect(*slot, old_body.min, turn.scale),
                    Color32::WHITE.gamma_multiply(1.0 - eased),
                );
            }
            painter.rect_filled(incoming, 0, bg.gamma_multiply(0.80 + 0.20 * eased));
            let edge = if turn.direction > 0.0 {
                incoming.left()
            } else {
                incoming.right()
            };
            let shadow = if vertical {
                let y = if turn.direction > 0.0 {
                    incoming.top()
                } else {
                    incoming.bottom()
                };
                egui::Rect::from_center_size(
                    egui::pos2(rect.center().x, y),
                    egui::vec2(rect.width(), 5.0),
                )
            } else {
                egui::Rect::from_center_size(
                    egui::pos2(edge, rect.center().y),
                    egui::vec2(5.0, rect.height()),
                )
            };
            painter.rect_filled(
                shadow,
                2.0,
                Color32::from_black_alpha((55.0 * (1.0 - eased)) as u8),
            );
            ui.ctx().request_repaint();
        } else {
            painter.rect_filled(rect, 0, bg);
        }
        self.selection_anchor = None;
        let content_clip = if self.page_style == PageStyle::Continuous {
            rect.shrink2(egui::vec2(0.0, margin.y))
        } else {
            rect
        };
        let current = self
            .texture
            .as_ref()
            .map(|(texture, _)| (self.page, texture));
        for (page, texture) in current.into_iter().chain(
            self.scroll
                .neighbours
                .iter()
                .map(|(index, texture)| (*index, texture)),
        ) {
            let shift =
                (page as isize - self.page as isize) as f32 * rect.height() - self.scroll.offset;
            if shift.abs() >= rect.height() {
                continue;
            }
            let canvas = incoming.translate(egui::vec2(0.0, shift));
            let scale = self.render_scale;
            let visible = text_rect(canvas, texture.size_vec2() / scale, margin.y);
            if let Some(layout) = &self.layout {
                let painter = ui.painter_at(visible.intersect(content_clip));
                let draw = |start: Loc, end: Loc, color| {
                    for r in layout.range_rects(page, (start, end)) {
                        let position = visible.min + egui::vec2(r.x, r.y) / scale;
                        let size = egui::vec2(r.width, r.height) / scale;
                        painter.rect_filled(egui::Rect::from_min_size(position, size), 2.0, color);
                    }
                };
                for mark in &self.highlights.marks {
                    let color = if mark.place {
                        Color32::from_rgb(78, 148, 213)
                    } else {
                        Color32::from_rgb(43, 164, 122)
                    };
                    for r in layout.range_rects(page, (mark.start, mark.end)) {
                        let label =
                            illustration_rect(r, visible.min, scale).intersect(content_clip);
                        if !label.is_positive() {
                            continue;
                        }
                        painter.rect_filled(label, 3, color.gamma_multiply(0.14));
                        painter.line_segment(
                            [label.left_bottom(), label.right_bottom()],
                            egui::Stroke::new(1.25_f32, color),
                        );
                        if !blocked && self.turn.is_none() {
                            if ui.input(|i| {
                                i.pointer.hover_pos().is_some_and(|pos| label.contains(pos))
                            }) {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if tap.is_some_and(|point| label.expand(1.0).contains(point)) {
                                self.highlights.tapped = Some(mark.index);
                                navigation = None;
                                tap = None;
                            }
                        }
                    }
                }
                for mark in &self.annotations {
                    let color = match mark.color {
                        AnnotationColor::Yellow => {
                            Color32::from_rgba_unmultiplied(225, 176, 17, 114)
                        }
                        AnnotationColor::Green => {
                            Color32::from_rgba_unmultiplied(75, 174, 103, 115)
                        }
                        AnnotationColor::Blue => Color32::from_rgba_unmultiplied(60, 146, 217, 110),
                        AnnotationColor::Pink => {
                            Color32::from_rgba_unmultiplied(223, 105, 151, 112)
                        }
                    };
                    draw(
                        mark.loc,
                        Loc {
                            off: mark.end_off,
                            ..mark.loc
                        },
                        color,
                    );
                }
                if let Some((start, end)) = self.search_range() {
                    draw(
                        start,
                        end,
                        Color32::from_rgba_unmultiplied(247, 155, 34, 155),
                    );
                }
                #[cfg(target_os = "android")]
                {
                    let to_loc = |point: egui::Pos2| {
                        let point = (point - visible.min) * scale;
                        layout.hit_test(page, point.x, point.y)
                    };
                    if let Some((origin, end)) = selection_update {
                        if visible.intersect(content_clip).contains(origin) {
                            if let Some((a, b)) = to_loc(origin).zip(to_loc(end)) {
                                self.selection = Some(if a == b {
                                    let text = self
                                        .book
                                        .as_ref()
                                        .and_then(|book| book.paragraphs.get(a.para as usize));
                                    text.map_or((a, b), |text| initial_selection(text, a))
                                } else {
                                    (a, b)
                                });
                            }
                        }
                    }
                    let to_rect = |rect| illustration_rect(rect, visible.min, scale);
                    if self.turn.is_none() {
                        if let Some(point) =
                            tap.filter(|point| visible.intersect(content_clip).contains(*point))
                        {
                            if let Some(annotation) = self.annotations.iter().rev().find(|mark| {
                                let end = Loc {
                                    off: mark.end_off,
                                    ..mark.loc
                                };
                                layout
                                    .range_rects(page, (mark.loc, end))
                                    .into_iter()
                                    .any(|rect| to_rect(rect).expand(2.0).contains(point))
                            }) {
                                self.tapped_annotation = Some(annotation.clone());
                                navigation = None;
                            }
                        }
                    }
                    if !self.selection_gesture.selecting && self.selection_anchor.is_none() {
                        if let Some((a, b)) = self.selection {
                            self.selection_anchor = layout
                                .range_rects(page, (a.min(b), a.max(b)))
                                .into_iter()
                                .map(to_rect)
                                .reduce(egui::Rect::union);
                        }
                    }
                }
                #[cfg(not(target_os = "android"))]
                {
                    let dragging = response.dragged_by(PointerButton::Primary)
                        || response.drag_stopped_by(PointerButton::Primary);
                    if !blocked
                        && self.turn.is_none()
                        && dragging
                        && !touch_input
                        && (self.page_style != PageStyle::Continuous
                            || response
                                .interact_pointer_pos()
                                .is_some_and(|point| visible.contains(point)))
                    {
                        if let Some(pointer) = response.interact_pointer_pos() {
                            let to_loc = |p: egui::Pos2| {
                                let p = (p - visible.min) * scale;
                                layout.hit_test(page, p.x, p.y)
                            };
                            if response.drag_started_by(PointerButton::Primary) {
                                let origin = ui
                                    .input(|input| input.pointer.press_origin())
                                    .unwrap_or(pointer);
                                self.selection = to_loc(origin).map(|loc| (loc, loc));
                            }
                            if let (Some((anchor, _)), Some(caret)) =
                                (self.selection, to_loc(pointer))
                            {
                                self.selection = Some((anchor, caret));
                            }
                        }
                    }
                    if !blocked
                        && self.turn.is_none()
                        && self.selection_anchor.is_none()
                        && !response.dragged_by(PointerButton::Primary)
                    {
                        if let Some((a, b)) = self.selection {
                            self.selection_anchor = layout
                                .range_rects(page, (a.min(b), a.max(b)))
                                .into_iter()
                                .map(|rect| illustration_rect(rect, visible.min, scale))
                                .reduce(egui::Rect::union);
                        }
                    }
                }
                if let Some((start, end)) = self.selection {
                    draw(
                        start.min(end),
                        start.max(end),
                        Color32::from_rgba_unmultiplied(65, 134, 201, 110),
                    );
                }
                for item in layout.illustrations(page) {
                    let slot = illustration_rect(item.rect, visible.min, scale);
                    match self
                        .inline
                        .textures
                        .iter()
                        .find(|(id, _)| *id == item.ordinal)
                    {
                        Some((_, Some(image))) => {
                            paint_illustration(&painter, image, slot, Color32::WHITE)
                        }
                        item => {
                            let label = if item.is_some() {
                                tr("插图不可用", "Image unavailable")
                            } else {
                                tr("正在加载插图…", "Loading illustration…")
                            };
                            painter.rect_filled(slot, 6.0, p.surface2);
                            painter.text(
                                slot.center(),
                                egui::Align2::CENTER_CENTER,
                                label,
                                egui::FontId::proportional(14.0),
                                p.muted,
                            );
                        }
                    }
                }
            }
            ui.painter_at(content_clip)
                .image(texture.id(), visible, IMAGE_UV, Color32::WHITE);
        }
        if self.texture.is_none() {
            ui.painter_at(rect).text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                tr("正在排版…", "Preparing page…"),
                egui::FontId::proportional(16.0),
                fg,
            );
        }
        if tap.is_some() && navigation.is_some_and(|action| action != Navigation::Tools) {
            self.selection = None;
        }
        if self.page_count > 0 {
            let fraction = (current_chapter as f32
                + (self.page + 1) as f32 / self.page_count as f32)
                / chapter_count as f32;
            #[cfg(target_os = "android")]
            {
                let percent = if fraction * 100.0 < 0.1 {
                    "<0.1%".into()
                } else {
                    format!("{:.1}%", fraction * 100.0)
                };
                let (page, count) = self.page_position();
                let position = format!("{page} / {count} · {percent}");
                let status = fg.gamma_multiply(0.68);
                // The status strip is shorter than the 44-point touch minimum.
                // Paint it in its reserved band without allocating a button-height row.
                let band =
                    egui::Rect::from_min_size(rect.left_bottom(), egui::vec2(rect.width(), footer))
                        .shrink2(egui::vec2(16.0, 0.0));
                let font = egui::FontId::proportional(12.0);
                let painter = ui.painter_at(band);
                let progress = painter.text(
                    band.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    position,
                    font.clone(),
                    status,
                );
                let mut title_band = band;
                title_band.max.x = (progress.left() - 12.0).max(band.left());
                ui.painter_at(title_band).text(
                    title_band.left_center(),
                    egui::Align2::LEFT_CENTER,
                    self.chapter_title(),
                    font,
                    status,
                );
            }
            #[cfg(not(target_os = "android"))]
            {
                // Draw controls in the reserved footer, separated from the text.
                let band =
                    egui::Rect::from_min_size(rect.left_bottom(), egui::vec2(rect.width(), footer));
                ui.painter().line_segment(
                    [band.left_top(), band.right_top()],
                    egui::Stroke::new(1.0_f32, p.line),
                );
                let width = (band.width() - 16.0).clamp(0.0, 600.0);
                let compact = width < 355.0;
                let inner =
                    egui::Rect::from_center_size(band.center(), egui::vec2(width, band.height()));
                let tone = if blocked { p.line } else { p.muted };
                let mut requests = BarRequests::default();
                let mut turn = 0i8;
                ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
                    ui.set_height(inner.height());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if crate::icons::button(
                            ui,
                            crate::icons::Icon::ChevronLeft,
                            tone,
                            18.0,
                            tr("上一页", "Previous"),
                        )
                        .clicked()
                            && !blocked
                        {
                            turn = -1;
                        }
                        let track_width = (ui.available_width()
                            - if compact { 142.0 } else { 218.0 })
                        .clamp(12.0, 400.0);
                        ui.add_space(4.0);
                        crate::ui::progress_bar(ui, p, track_width, fraction);
                        ui.add_space(4.0);
                        if crate::icons::button(
                            ui,
                            crate::icons::Icon::ChevronRight,
                            tone,
                            18.0,
                            tr("下一页", "Next"),
                        )
                        .clicked()
                            && !blocked
                        {
                            turn = 1;
                        }
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!("{} / {}", self.page + 1, self.page_count))
                                .size(12.0)
                                .color(tone),
                        );
                        if !compact {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if crate::icons::button(
                                        ui,
                                        crate::icons::Icon::Bookmark,
                                        tone,
                                        18.0,
                                        tr("书签", "Bookmark"),
                                    )
                                    .clicked()
                                        && !blocked
                                    {
                                        requests.bookmark = true;
                                    }
                                    if crate::icons::button(
                                        ui,
                                        crate::icons::Icon::Contents,
                                        tone,
                                        18.0,
                                        tr("目录", "Contents"),
                                    )
                                    .clicked()
                                        && !blocked
                                    {
                                        requests.contents = true;
                                    }
                                },
                            );
                        }
                    });
                });
                if turn != 0 {
                    navigation = Some(Navigation::Page(turn));
                }
                if requests != BarRequests::default() {
                    self.bar_requests = requests;
                }
            }
        }
        let chapter = if resizing || dialog_open {
            None
        } else {
            match navigation {
                Some(Navigation::Page(step))
                    if self.scroll_one_screen(step, rect.height(), margin.y) =>
                {
                    ui.ctx().request_repaint();
                    None
                }
                Some(action) => self.request_navigation(action),
                None => None,
            }
        };
        if self.pending.is_some() && !resizing && !self.inline.awaiting_list {
            ui.ctx().request_repaint();
        }
        chapter
    }

    fn submit(&mut self, ctx: &egui::Context, geometry: PageGeometry, theme: Theme) {
        if self.cached_turn(ctx, theme) {
            return;
        }
        let Some(book) = self.book.as_ref() else {
            return;
        };
        let Some(request) = self.pending else { return };
        if self.running.is_some() {
            return;
        }
        self.next_id = self.next_id.wrapping_add(1);
        let color = theme.colors().1.to_array();
        let reflow = self.layout_dirty;
        let command = if reflow {
            LayoutCommand::Reflow {
                chapter: book.chapter,
                paragraphs: Arc::clone(&book.paragraphs),
                illustrations: Arc::clone(&self.inline.anchors),
                page: geometry.page,
                gutter: geometry.gutter,
                position: request.position,
                color,
            }
        } else {
            LayoutCommand::Flip {
                position: request.position,
                color,
            }
        };
        match self.worker.send.try_send((self.next_id, command)) {
            Ok(()) => {
                let scale = if reflow {
                    geometry.scale
                } else {
                    self.render_scale
                };
                self.running = Some((self.next_id, request, theme, scale));
                self.pending = None;
                self.layout_dirty = false;
            }
            Err(TrySendError::Full(_)) => ctx.request_repaint_after(Duration::from_millis(20)),
            Err(TrySendError::Disconnected(_)) => {
                self.pending = None;
                self.layout_dirty = false;
                self.layout_worker_failed = true;
                ctx.request_repaint();
            }
        }
    }
}

const IMAGE_UV: egui::Rect = egui::Rect {
    min: egui::Pos2::ZERO,
    max: egui::pos2(1.0, 1.0),
};

fn text_rect(canvas: egui::Rect, size: egui::Vec2, top: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        egui::pos2(canvas.center().x - size.x * 0.5, canvas.top() + top),
        size,
    )
}

fn illustration_rect(slot: vm_text::Rect, origin: egui::Pos2, scale: f32) -> egui::Rect {
    egui::Rect::from_min_size(
        origin + egui::vec2(slot.x, slot.y) / scale,
        egui::vec2(slot.width, slot.height) / scale,
    )
}

fn paint_illustration(
    painter: &egui::Painter,
    image: &TextureHandle,
    slot: egui::Rect,
    tint: Color32,
) {
    let size = image.size_vec2();
    let scale = (slot.width() / size.x).min(slot.height() / size.y);
    painter.image(
        image.id(),
        egui::Rect::from_center_size(slot.center(), size * scale),
        IMAGE_UV,
        tint,
    );
}

impl TouchGesture {
    // Android can batch touch events and remove the pointer on release. Sample
    // the final touch position once per frame, including the lift itself.
    fn release_velocity(&mut self, time: f64) -> f32 {
        let Some(y) = self.last_y.or_else(|| self.start.map(|pos| pos.y)) else {
            self.motion = None;
            return 0.0;
        };
        let samples = self
            .motion
            .get_or_insert_with(|| egui::emath::History::new(0..16, 0.12));
        samples.add(time, y);
        if !self.active.is_empty() {
            return 0.0;
        }
        self.last_y = None;
        let speed = -samples.velocity().unwrap_or_default();
        if samples.duration() >= 0.01 && speed.abs() > 340.0 {
            speed.clamp(-2000.0, 2000.0)
        } else {
            0.0
        }
    }

    fn update(
        &mut self,
        events: &[egui::Event],
        canvas: egui::Rect,
        enabled: bool,
    ) -> (Option<Navigation>, bool) {
        let mut saw_touch = !self.active.is_empty();
        let mut page = None;
        self.tap = None;
        self.scroll_delta = 0.0;
        if !enabled {
            self.start = None;
            self.last_y = None;
        }
        for event in events {
            let egui::Event::Touch {
                device_id,
                id,
                phase,
                pos,
                ..
            } = event
            else {
                continue;
            };
            saw_touch = true;
            let key = (*device_id, *id);
            if self.style == PageStyle::Continuous
                && matches!(phase, egui::TouchPhase::Move | egui::TouchPhase::End)
            {
                if let Some(start) = self.start {
                    let delta = *pos - start;
                    if self.last_y.is_some()
                        || (delta.y.abs() > 10.0 && delta.y.abs() > delta.x.abs())
                    {
                        self.scroll_delta += self.last_y.replace(pos.y).unwrap_or(start.y) - pos.y;
                    }
                }
            }
            match phase {
                egui::TouchPhase::Start => {
                    self.motion = None;
                    self.last_y = None;
                    self.start = (enabled && self.active.is_empty() && canvas.contains(*pos))
                        .then_some(*pos);
                    if !self.active.contains(&key) {
                        self.active.push(key);
                    }
                }
                egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                    if *phase == egui::TouchPhase::Cancel {
                        self.last_y = None;
                        self.scroll_delta = 0.0;
                    }
                    if let Some(index) = self.active.iter().position(|&known| known == key) {
                        self.active.swap_remove(index);
                        if let Some(start) = self.start.take() {
                            let delta = *pos - start;
                            if *phase == egui::TouchPhase::End {
                                let (along, across) = match self.style {
                                    PageStyle::Page => (delta.x, delta.y),
                                    PageStyle::Scroll | PageStyle::Continuous => (delta.y, delta.x),
                                };
                                if along.abs() >= 46.0 && along.abs() > 1.3 * across.abs() {
                                    let forward = along < 0.0;
                                    // Continuous drags already move the page. Only a new
                                    // swipe at the boundary may enter another chapter.
                                    let at_edge = if forward {
                                        self.began_at_last
                                    } else {
                                        self.began_at_first
                                    };
                                    if self.style != PageStyle::Continuous || at_edge {
                                        page = Some(Navigation::Page(if forward { 1 } else { -1 }));
                                    }
                                } else if !self.suppress_tap
                                    && self.last_y.is_none()
                                    && delta.length() < 10.0
                                    && canvas.contains(*pos)
                                {
                                    self.tap = Some(*pos);
                                    page = Some(tap_navigation(
                                        canvas,
                                        pos.x,
                                        cfg!(target_os = "android"),
                                    ));
                                }
                            }
                        }
                    }
                }
                egui::TouchPhase::Move => {}
            }
        }
        (page, saw_touch)
    }
}

#[cfg(any(target_os = "android", test))]
fn initial_selection(text: &str, loc: Loc) -> (Loc, Loc) {
    let chars: Vec<_> = text.chars().collect();
    if chars.is_empty() {
        return (loc, loc);
    }
    let at = (loc.off as usize).min(chars.len() - 1);
    let mut start = at;
    let mut end = at + 1;
    if chars[at].is_ascii_alphanumeric() {
        while start > 0 && chars[start - 1].is_ascii_alphanumeric() {
            start -= 1;
        }
        while end < chars.len() && chars[end].is_ascii_alphanumeric() {
            end += 1;
        }
    }
    (
        Loc {
            off: start as u32,
            ..loc
        },
        Loc {
            off: end as u32,
            ..loc
        },
    )
}

fn keyboard_navigation(input: &egui::InputState) -> Option<Navigation> {
    if input.modifiers.alt || input.modifiers.ctrl || input.modifiers.command {
        return None;
    }
    if input.key_pressed(Key::ArrowUp) {
        Some(Navigation::Chapter(-1))
    } else if input.key_pressed(Key::ArrowDown) {
        Some(Navigation::Chapter(1))
    } else if input.key_pressed(Key::ArrowLeft) || input.key_pressed(Key::PageUp) {
        Some(Navigation::Page(-1))
    } else if input.key_pressed(Key::ArrowRight) || input.key_pressed(Key::PageDown) {
        Some(Navigation::Page(1))
    } else if input.key_pressed(Key::Space) {
        Some(Navigation::Page(if input.modifiers.shift { -1 } else { 1 }))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::bounded;
    use vm_core::BookFormat;

    #[test]
    fn long_press_selects_and_short_swipe_leaves_selection_inactive() {
        let ctx = egui::Context::default();
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300.0, 500.0));
        let mut gesture = SelectionGesture::default();
        let begin = egui::pos2(40.0, 71.0);
        let end = egui::pos2(210.0, 91.0);
        let mut frame = |time, events| {
            let mut selected = None;
            let _ = ctx.run(
                egui::RawInput {
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    selected = ctx.input(|input| gesture.update(input, area, true));
                },
            );
            selected
        };
        assert_eq!(frame(0.0, vec![button(begin, true)]), None);
        assert_eq!(frame(0.10, vec![egui::Event::PointerMoved(end)]), None);
        assert_eq!(frame(0.50, vec![button(end, false)]), None);
        assert_eq!(frame(1.0, vec![button(begin, true)]), None);
        assert_eq!(frame(1.40, vec![]), Some((begin, begin)));
        assert_eq!(
            frame(1.55, vec![egui::Event::PointerMoved(end)]),
            Some((begin, end))
        );
        assert_eq!(
            frame(1.6, vec![button(end, false), egui::Event::PointerGone]),
            Some((begin, end))
        );
        let (start, finish) = initial_selection(
            "雪夜 Velmira",
            Loc {
                off: 5,
                ..Loc::default()
            },
        );
        assert_eq!((start.off, finish.off), (3, 10));
    }

    #[test]
    fn theme_selection_reports_one_explicit_change() {
        let mut reader = reader();
        reader.theme = Some(Theme::Night);
        reader.theme_changed = true;
        assert_eq!(reader.take_theme_change(), Some(Some("dark")));
        assert_eq!(reader.take_theme_change(), None);
        reader.theme = None;
        reader.theme_changed = true;
        assert_eq!(reader.take_theme_change(), Some(None));
    }

    #[test]
    fn viewport_resize_waits_for_a_stable_size() {
        let mut reader = reader();
        reader.screen = Some(PageGeometry::new(
            egui::vec2(700.0, 500.0),
            19.0,
            1.0,
            crate::reading_preferences::LineSpacing::Normal,
            crate::reading_preferences::PageWidth::Medium,
        ));
        reader.viewport_size = Some(egui::vec2(800.0, 600.0));
        let original = reader.screen;
        assert!(reader.observe_viewport(egui::vec2(1000.0, 700.0), 1.0));
        assert!(reader.observe_viewport(egui::vec2(1000.0, 700.0), 1.05));
        assert!(reader.screen == original);
        assert!(!reader.observe_viewport(egui::vec2(1000.0, 700.0), 1.13));
        assert!(reader.screen == original);
    }

    #[test]
    fn mobile_center_tap_opens_tools_without_flipping() {
        let viewport = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(360.0, 700.0));
        assert_eq!(tap_navigation(viewport, 180.0, true), Navigation::Tools);
        assert_eq!(tap_navigation(viewport, 40.0, true), Navigation::Page(-1));
        assert_eq!(tap_navigation(viewport, 320.0, true), Navigation::Page(1));
    }

    fn reader() -> Reader {
        let (send, _) = bounded(2);
        let (_, receive) = bounded(2);
        let mut reader = Reader::new(LayoutWorker { send, receive });
        reader.open(
            BookSummary {
                id: "book".into(),
                title: "Sample book".into(),
                chapter_count: 3,
                progress: None,
                format: BookFormat::Txt,
            },
            vec!["First".into(), "Second".into(), "Third".into()],
            1,
            Chapter {
                title: "Second".into(),
                paragraphs: vec!["A readable sentence.".into()],
            },
        );
        reader.pending = None;
        reader.layout_dirty = false;
        reader.page_count = 3;
        reader.page = 1;
        reader
    }

    fn frame(
        reader: &mut Reader,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Option<(u32, bool)> {
        let mut step = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    step = reader.show(ui, true, false, false, true);
                });
            },
        );
        step
    }

    fn press(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn copy_and_search_preserve_unicode_scalar_offsets_across_paragraphs() {
        let mut reader = reader();
        reader.book.as_mut().unwrap().paragraphs = vec!["甲🌕Écho".into(), "第二段".into()].into();
        let start = Loc {
            chapter: 1,
            para: 0,
            off: 1,
        };
        let end = Loc {
            chapter: 1,
            para: 1,
            off: 2,
        };
        reader.selection = Some((end, start));
        assert_eq!(reader.selected_text().as_deref(), Some("🌕Écho\n第二"));
        assert_eq!(reader.current_paragraph().as_deref(), Some("甲🌕Écho"));
        let found = Loc { off: 2, ..start };
        reader.highlight_search(found, "écho");
        assert_eq!(
            reader.search_range(),
            Some((found, Loc { off: 6, ..found }))
        );
        reader.highlight_search(found, "other");
        assert_eq!(reader.search_range(), None);
    }

    #[test]
    fn reader_preferences_clamp_font_and_use_stable_theme_names() {
        let mut reader = reader();
        let anchor = Loc {
            chapter: 0,
            para: 1,
            off: 2,
        };
        reader.book.as_mut().unwrap().loc = anchor;
        reader.apply_preferences(99.0, Some("dark"));
        assert_eq!(reader.loc(), Some(anchor));
        assert_eq!(reader.preferences(), (48.0, Some("dark")));
        assert!(reader.layout_dirty);
        reader.apply_preferences(18.266, Some("light"));
        assert_eq!(reader.preferences(), (18.3, Some("light")));
        reader.apply_preferences(f32::NAN, Some("unknown"));
        assert_eq!(reader.preferences(), (DEFAULT_FONT_SIZE, None));
        reader.apply_preferences(11.0, Some("paper"));
        assert_eq!(reader.preferences(), (12.0, Some("paper")));
    }

    #[test]
    fn layout_choices_repaginate_once_and_stay_shared() {
        use crate::reading_preferences::{LineSpacing, PageWidth};
        let mut reader = reader();
        reader.layout_dirty = false;
        assert_eq!(reader.layout(), (LineSpacing::Normal, PageWidth::Medium));
        assert!(!reader.apply_layout(LineSpacing::Normal, PageWidth::Medium));
        assert!(!reader.layout_dirty);
        assert!(reader.apply_layout(LineSpacing::Loose, PageWidth::Wide));
        assert!(reader.layout_dirty);
        assert_eq!(reader.layout(), (LineSpacing::Loose, PageWidth::Wide));
        assert!(!reader.apply_layout(LineSpacing::Loose, PageWidth::Wide));
    }

    #[test]
    fn line_spacing_and_page_width_change_the_page_box() {
        use crate::reading_preferences::{LineSpacing, PageWidth};
        let available = egui::vec2(1400.0, 900.0);
        let normal =
            PageGeometry::new(available, 19.0, 1.0, LineSpacing::Normal, PageWidth::Medium);
        let loose = PageGeometry::new(available, 19.0, 1.0, LineSpacing::Loose, PageWidth::Medium);
        let narrow =
            PageGeometry::new(available, 19.0, 1.0, LineSpacing::Normal, PageWidth::Narrow);
        assert!(loose.page.line_height > normal.page.line_height);
        assert!(narrow.page.width < normal.page.width);
    }

    #[test]
    fn max_font_is_valid_on_high_density_screens() {
        let geometry = PageGeometry::new(
            egui::vec2(330.0, 700.0),
            48.0,
            3.0,
            crate::reading_preferences::LineSpacing::Loose,
            PageWidth::Medium,
        );
        assert!(geometry.page.font_size <= 128.0);
        assert!(geometry.page.line_height <= 256.0);
        assert!((geometry.page.font_size / geometry.scale - 48.0).abs() < 0.001);
    }

    #[test]
    fn cached_turns_preserve_progress_and_reject_stale_pages() {
        let mut paginator = vm_text::Paginator::from_static_font_data(crate::workers::cjk_font());
        let layout = Arc::new(
            paginator
                .paginate(
                    1,
                    &["风起时，书页微微翻动。"; 40],
                    PageBox {
                        width: 400.0,
                        height: 200.0,
                        font_size: 16.0,
                        line_height: 20.0,
                    },
                )
                .unwrap(),
        );
        let ctx = egui::Context::default();
        let texture = || {
            ctx.load_texture(
                "test",
                ColorImage::filled([2, 2], Color32::WHITE),
                TextureOptions::LINEAR,
            )
        };
        let mut r = reader();
        let current = texture();
        let next = texture();
        r.layout = Some(layout.clone());
        r.texture = Some((current.clone(), Theme::Paper));
        r.scroll.neighbours = vec![(0, texture()), (2, next.clone())];
        r.request_navigation(Navigation::Page(1));
        assert!(!r.cached_turn(&ctx, Theme::Night));
        r.layout_dirty = true;
        assert!(!r.cached_turn(&ctx, Theme::Paper));
        r.layout_dirty = false;
        assert!(r.cached_turn(&ctx, Theme::Paper));
        assert_eq!(r.texture.as_ref().unwrap().0.id(), next.id());
        assert_eq!(r.turn.as_ref().unwrap().previous.id(), current.id());
        assert_eq!(r.unsaved().unwrap().1, layout.page_start(2).unwrap());
        assert_eq!(r.scroll.neighbours.len(), 1);
        r.page_style = PageStyle::Scroll;
        r.request_navigation(Navigation::Page(-1));
        assert!(r.cached_turn(&ctx, Theme::Paper));
        assert_eq!(r.texture.as_ref().unwrap().0.id(), current.id());
        assert_eq!(r.unsaved().unwrap().1, layout.page_start(1).unwrap());
        assert!(r.pending.is_none() && r.running.is_none());
    }

    #[test]
    fn scrolling_saves_the_first_visible_line_even_after_texture_swap() {
        let mut paginator = vm_text::Paginator::from_static_font_data(crate::workers::cjk_font());
        let paragraphs = vec!["风起时，书页微微翻动。"; 40];
        let layout = paginator
            .paginate(
                1,
                &paragraphs,
                PageBox {
                    width: 400.0,
                    height: 200.0,
                    font_size: 16.0,
                    line_height: 20.0,
                },
            )
            .unwrap();
        let mut reader = reader();
        reader.layout = Some(Arc::new(layout));
        reader.render_scale = 2.0;
        reader.page = 1;
        reader.scroll.offset = -33.0;
        reader.remember_scroll_position(126.0);
        let loc = reader.unsaved().unwrap().1;
        assert_eq!((loc.chapter, loc.para, loc.off), (1, 9, 0));
        let layout = reader.layout.as_ref().unwrap();
        assert_eq!(layout.line_top(0, loc), Some(180.0));
        assert_eq!(layout.first_visible_line(0, 180.0), Some(loc));
        reader.progress_sent(loc);
        reader.remember_scroll_position(126.0);
        assert!(reader.unsaved().is_none());
        reader.scroll.offset = 35.0;
        reader.remember_scroll_position(126.0);
        assert_eq!(reader.unsaved().unwrap().1.para, 13);
    }

    #[test]
    fn continuous_swipes_coast_only_on_a_fast_release() {
        use egui::TouchPhase::{Cancel, End, Move, Start};
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 640.0));
        let mut gesture = TouchGesture {
            style: PageStyle::Continuous,
            ..Default::default()
        };
        let mut sample = |time, phase, y| {
            let event = egui::Event::Touch {
                device_id: egui::TouchDeviceId(1),
                id: egui::TouchId(1),
                phase,
                pos: egui::pos2(160.0, y),
                force: None,
            };
            gesture.update(&[event], area, true);
            gesture.release_velocity(time)
        };
        assert_eq!(sample(0.0, Start, 400.0), 0.0);
        assert_eq!(sample(0.04, Move, 340.0), 0.0);
        assert!((sample(0.08, End, 280.0) - 1500.0).abs() < 0.1);
        sample(1.0, Start, 200.0);
        sample(1.06, Move, 300.0);
        assert_eq!(sample(1.25, End, 300.0), 0.0);
        sample(2.0, Start, 200.0);
        sample(2.06, Move, 300.0);
        assert_eq!(sample(2.08, Cancel, 350.0), 0.0);
        sample(3.0, Start, 200.0);
        assert_eq!(sample(3.04, End, 400.0), -2000.0);
    }

    #[test]
    fn fling_is_frame_rate_independent_and_stops() {
        let travel = |fps| {
            let mut scroll = ScrollPages {
                velocity: 1250.0,
                ..Default::default()
            };
            let total: f32 = (0..fps).map(|_| scroll.coast(1.0 / fps as f32)).sum();
            assert_eq!(scroll.velocity, 0.0);
            total
        };
        assert!((travel(30) - travel(120)).abs() < 1.0);
    }

    #[test]
    fn phone_page_widths_remain_distinct_at_different_densities() {
        for width in [320.0, 360.0, 390.0, 412.0, 640.0] {
            for density in [1.0, 2.25, 3.0] {
                let widths = PageWidth::ALL.map(|(choice, _)| {
                    let available = egui::vec2(width - 2.0 * mobile_margin(width, choice), 720.0);
                    PageGeometry::new(available, 19.0, density, Default::default(), choice)
                        .page
                        .width
                });
                assert!(widths[0] < widths[1] && widths[1] < widths[2], "{widths:?}");
            }
        }
    }

    #[test]
    fn vertical_swipes_turn_once_and_continuous_drags_consume_only_new_motion() {
        use egui::TouchPhase::{End, Move, Start};
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(320.0, 640.0));
        let touch = |phase, y| egui::Event::Touch {
            device_id: egui::TouchDeviceId(1),
            id: egui::TouchId(2),
            phase,
            pos: egui::pos2(120.0, y),
            force: None,
        };
        let mut gesture = TouchGesture {
            style: PageStyle::Scroll,
            ..Default::default()
        };
        let swipe = [touch(Start, 400.0), touch(End, 200.0)];
        assert_eq!(
            gesture.update(&swipe, area, true).0,
            Some(Navigation::Page(1))
        );
        assert_eq!(gesture.scroll_delta, 0.0);
        assert_eq!(gesture.update(&swipe, area, false).0, None);
        gesture.style = PageStyle::Continuous;
        assert_eq!(gesture.update(&swipe, area, true).0, None);
        gesture.began_at_last = true;
        assert_eq!(
            gesture.update(&swipe, area, true).0,
            Some(Navigation::Page(1))
        );
        let back = [touch(Start, 200.0), touch(End, 400.0)];
        assert_eq!(gesture.update(&back, area, true).0, None);
        gesture.began_at_first = true;
        assert_eq!(
            gesture.update(&back, area, true).0,
            Some(Navigation::Page(-1))
        );
        gesture.update(&[touch(Start, 400.0), touch(Move, 380.0)], area, true);
        assert_eq!(gesture.scroll_delta, 20.0);
        gesture.update(&[touch(Move, 330.0)], area, true);
        assert_eq!(gesture.scroll_delta, 50.0);
        gesture.update(&[touch(End, 250.0)], area, false);
        assert_eq!(gesture.scroll_delta, 0.0);
    }

    #[test]
    fn tapping_after_a_partial_scroll_keeps_the_next_unread_line_visible() {
        let mut reader = reader();
        reader.set_page_style(PageStyle::Continuous);
        let ctx = egui::Context::default();
        let texture = |name| {
            ctx.load_texture(
                name,
                ColorImage::filled([2, 2], Color32::WHITE),
                TextureOptions::LINEAR,
            )
        };
        reader.texture = Some((texture("one"), Theme::White));
        reader.scroll.neighbours = vec![(0, texture("zero")), (2, texture("two"))];
        reader.scroll.offset = -150.0;
        assert!(reader.scroll_one_screen(1, 600.0, 13.0));
        assert_eq!(reader.page, 2);
        let next_top = 600.0 + reader.scroll.offset;
        let travel = next_top + 150.0;
        assert!(travel > 500.0 && travel < 574.0);
        assert!(reader.scroll_one_screen(-1, 600.0, 13.0));
        assert_eq!(reader.page, 1);
        // When moving back we can stop at the page start, but never skip text.
        let back = next_top - reader.scroll.offset;
        assert!(back > 0.0 && back < 574.0);
        // At the end of a chapter, first reveal the rest of its final page.
        reader.scroll.offset = -150.0;
        assert!(reader.scroll_one_screen(1, 600.0, 13.0));
        assert!(reader.scroll_one_screen(1, 600.0, 13.0));
        assert_eq!((reader.page, reader.scroll.offset), (2, 0.0));
        assert!(!reader.scroll_one_screen(1, 600.0, 13.0));
    }

    #[test]
    fn continuous_scroll_keeps_the_text_stable_across_page_changes() {
        let mut reader = reader();
        reader.set_page_style(PageStyle::Continuous);
        let ctx = egui::Context::default();
        let texture = |name| {
            ctx.load_texture(
                name,
                ColorImage::filled([2, 2], Color32::WHITE),
                TextureOptions::LINEAR,
            )
        };
        reader.texture = Some((texture("one"), Theme::White));
        reader.scroll.neighbours = vec![(0, texture("zero")), (2, texture("two"))];
        reader.scroll_by(130.0, 600.0);
        assert_eq!((reader.page, reader.scroll.offset), (1, 130.0));
        reader.scroll_by(210.0, 600.0);
        assert_eq!((reader.page, reader.scroll.offset), (2, -260.0));
        assert_eq!(reader.scroll.neighbours.len(), 1);
        reader.scroll_by(300.0, 600.0);
        assert_eq!((reader.page, reader.scroll.offset), (2, 0.0));
        reader.scroll_by(-320.0, 600.0);
        assert_eq!((reader.page, reader.scroll.offset), (1, 280.0));
        reader.set_page_style(PageStyle::Page);
        assert!(reader.scroll.neighbours.is_empty());
        assert_eq!(reader.scroll.offset, 0.0);
    }

    #[test]
    fn single_finger_swipe_flips_without_treating_multitouch_or_vertical_motion_as_turns() {
        use egui::TouchPhase::{Cancel, End, Start};
        let mut gesture = TouchGesture::default();
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 500.0));
        let touch = |id, phase, x, y| egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(id),
            phase,
            pos: egui::pos2(x, y),
            force: None,
        };
        assert_eq!(
            gesture.update(&[touch(1, Start, 330.0, 200.0)], canvas, true),
            (None, true)
        );
        assert_eq!(
            gesture.update(&[touch(1, End, 230.0, 201.0)], canvas, true),
            (Some(Navigation::Page(1)), true)
        );
        assert_eq!(
            gesture.update(
                &[touch(2, Start, 180.0, 10.0), touch(2, End, 180.0, 110.0)],
                canvas,
                true
            ),
            (None, true)
        );
        assert_eq!(
            gesture.update(
                &[
                    touch(3, Start, 80.0, 200.0),
                    touch(4, Start, 155.0, 200.0),
                    touch(3, End, 200.0, 200.0),
                    touch(4, Cancel, 155.0, 200.0)
                ],
                canvas,
                true
            ),
            (None, true)
        );
        assert_eq!(
            gesture.update(
                &[touch(5, Start, 180.0, 50.0), touch(5, End, 182.0, 52.0)],
                canvas,
                true
            ),
            (Some(Navigation::Page(-1)), true)
        );
    }

    #[test]
    fn arrows_and_page_edges_choose_chapter_boundaries() {
        let mut reader = reader();
        let ctx = egui::Context::default();
        frame(&mut reader, &ctx, vec![]);
        reader.layout_dirty = false;
        assert_eq!(
            frame(&mut reader, &ctx, vec![press(Key::ArrowUp)]),
            Some((0, false))
        );
        assert_eq!(
            frame(&mut reader, &ctx, vec![press(Key::ArrowDown)]),
            Some((2, false))
        );
        reader.page = 0;
        assert_eq!(
            frame(&mut reader, &ctx, vec![press(Key::ArrowLeft)]),
            Some((0, true))
        );
        reader.page = 2;
        assert_eq!(
            frame(&mut reader, &ctx, vec![press(Key::ArrowRight)]),
            Some((2, false))
        );
        reader.book.as_mut().unwrap().chapter = 2;
        assert_eq!(frame(&mut reader, &ctx, vec![press(Key::ArrowDown)]), None);
        assert!(reader.pending.is_none());
    }

    #[test]
    fn page_halves_and_keyboard_work_with_the_page_focused() {
        let mut reader = reader();
        let ctx = egui::Context::default();
        frame(&mut reader, &ctx, vec![]);
        reader.layout_dirty = false;
        let right = egui::pos2(700.0, 400.0);
        frame(
            &mut reader,
            &ctx,
            vec![egui::Event::PointerMoved(right), button(right, true)],
        );
        frame(&mut reader, &ctx, vec![button(right, false)]);
        let request = reader.pending.take().unwrap();
        assert!(matches!(request.position, Flip::Page(2)));
        assert_eq!(request.turn, 1);
        frame(&mut reader, &ctx, vec![press(Key::ArrowLeft)]);
        let request = reader.pending.take().unwrap();
        assert!(matches!(request.position, Flip::Page(0)));
        assert_eq!(request.turn, -1);
        let left = egui::pos2(100.0, 400.0);
        frame(
            &mut reader,
            &ctx,
            vec![egui::Event::PointerMoved(left), button(left, true)],
        );
        frame(&mut reader, &ctx, vec![button(left, false)]);
        assert!(matches!(
            reader.pending.take().unwrap().position,
            Flip::Page(0)
        ));
    }

    #[test]
    fn dragging_across_a_page_does_not_trigger_navigation() {
        let mut reader = reader();
        let ctx = egui::Context::default();
        frame(&mut reader, &ctx, vec![]);
        reader.layout_dirty = false;
        let left = egui::pos2(100.0, 400.0);
        let right = egui::pos2(700.0, 400.0);
        frame(
            &mut reader,
            &ctx,
            vec![egui::Event::PointerMoved(left), button(left, true)],
        );
        frame(&mut reader, &ctx, vec![egui::Event::PointerMoved(right)]);
        assert_eq!(frame(&mut reader, &ctx, vec![button(right, false)]), None);
        assert!(reader.pending.is_none());
    }
}

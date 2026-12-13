use crossbeam_channel::{bounded, Receiver, Sender};
use eframe::egui;
use std::{path::PathBuf, sync::Arc, thread, time::Instant};
use vm_core::Loc;
use vm_text::{IllustrationAnchor, PageBox, PageLayout, Paginator};

#[cfg(target_os = "android")]
pub const CJK_FONT: &[u8] = include_bytes!("../assets/VelmiraCJK-Regular.ttf");

#[cfg(not(target_os = "android"))]
pub fn cjk_font() -> &'static [u8] {
    use std::{io::Read, sync::OnceLock};

    static FONT: OnceLock<Vec<u8>> = OnceLock::new();
    const COMPRESSED: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/VelmiraCJK-Regular.ttf.zlib"));
    FONT.get_or_init(|| {
        let mut font = Vec::new();
        flate2::read::ZlibDecoder::new(COMPRESSED)
            .read_to_end(&mut font)
            .expect("the embedded font must match the build-time compression format");
        font
    })
}

#[cfg(target_os = "android")]
fn cjk_font() -> &'static [u8] {
    CJK_FONT
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Flip {
    Keep(Loc),
    First,
    Last,
    Page(usize),
}

pub enum LayoutCommand {
    Reflow {
        chapter: u32,
        paragraphs: Arc<[String]>,
        illustrations: Arc<[IllustrationAnchor]>,
        page: PageBox,
        gutter: Option<u32>,
        position: Flip,
        color: [u8; 4],
    },
    Flip {
        position: Flip,
        color: [u8; 4],
    },
}

pub struct RenderedPage {
    pub index: usize,
    pub count: usize,
    pub start: Loc,
    pub image: egui::ColorImage,
    pub missing_glyphs: usize,
    pub layout: Arc<PageLayout>,
    pub layout_ms: Option<f64>,
    pub raster_ms: f64,
}

pub struct LayoutWorker {
    pub send: Sender<(u64, LayoutCommand)>,
    pub receive: Receiver<(u64, Result<RenderedPage, String>)>,
}

fn page_index(layout: &PageLayout, position: Flip) -> usize {
    match position {
        Flip::Keep(loc) => layout.page_for(loc).unwrap_or(0),
        Flip::First => 0,
        Flip::Last => layout.page_count().saturating_sub(1),
        Flip::Page(index) => index.min(layout.page_count().saturating_sub(1)),
    }
}

impl LayoutWorker {
    pub fn spawn(ctx: egui::Context) -> std::io::Result<Self> {
        let (send, commands) = bounded::<(u64, LayoutCommand)>(2);
        let (results, receive) = bounded(2);
        thread::Builder::new()
            .name("velmira-layout".into())
            .spawn(move || {
                // Initialize the font system while the store is opening or
                // importing, instead of blocking preparation of the first page.
                let mut paginator = if let Some(font) = custom_font() {
                    Paginator::new_with_font_data(Some(font))
                } else {
                    Paginator::from_static_font_data(cjk_font())
                };
                let mut layout = None;
                for (request, command) in commands {
                    let result = (|| {
                        let (position, color, layout_ms) = match command {
                            LayoutCommand::Reflow {
                                chapter,
                                paragraphs,
                                illustrations,
                                page,
                                gutter,
                                position,
                                color,
                            } => {
                                let started = Instant::now();
                                layout = None;
                                layout = Some(Arc::new(
                                    paginator
                                        .paginate_spread(
                                            chapter,
                                            &paragraphs,
                                            page,
                                            false,
                                            &illustrations,
                                            gutter,
                                        )
                                        .map_err(|error| error.to_string())?,
                                ));
                                (
                                    position,
                                    color,
                                    Some(started.elapsed().as_secs_f64() * 1_000.0),
                                )
                            }
                            LayoutCommand::Flip { position, color } => (position, color, None),
                        };
                        let layout = layout.as_ref().ok_or("当前章节还未排版")?;
                        let index = page_index(layout, position);
                        let start = layout.page_start(index).ok_or("没有可显示的页面")?;
                        let started = Instant::now();
                        let raster = paginator
                            .rasterize_page(layout, index, color)
                            .map_err(|error| error.to_string())?;
                        // Convert to premultiplied color off the UI thread. The
                        // render loop can then transfer the image directly to egui.
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [raster.width as usize, raster.height as usize],
                            &raster.rgba,
                        );
                        Ok(RenderedPage {
                            index,
                            start,
                            image,
                            layout_ms,
                            count: layout.page_count(),
                            missing_glyphs: layout.missing_glyphs(),
                            layout: Arc::clone(layout),
                            raster_ms: started.elapsed().as_secs_f64() * 1_000.0,
                        })
                    })();
                    // Wake on every result. A disconnected UI also releases a full queue.
                    if results.send((request, result)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self { send, receive })
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod font_tests {
    #[test]
    fn embedded_font_preserves_every_glyph() {
        assert!(
            super::cjk_font() == include_bytes!("../assets/VelmiraCJK-Regular.ttf"),
            "embedded font must decompress byte-for-byte to the original"
        );
    }
}

#[cfg(not(target_os = "android"))]
pub enum ImportRequest {
    Pick,
    File(PathBuf),
}

pub enum ImportBook {
    Text { path: PathBuf, bytes: u64 },
    Epub(PathBuf),
    Fb2(PathBuf),
    Comic(PathBuf),
}

pub fn import_book(path: PathBuf) -> Result<ImportBook, String> {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("txt") => {
            let bytes = path.metadata().map_err(|error| error.to_string())?.len();
            Ok(ImportBook::Text { path, bytes })
        }
        Some("epub") => Ok(ImportBook::Epub(path)),
        Some("fb2") => Ok(ImportBook::Fb2(path)),
        Some("cbz") => Ok(ImportBook::Comic(path)),
        _ => Err("Select a TXT, EPUB, FB2, or CBZ file.".into()),
    }
}

#[cfg(not(target_os = "android"))]
type ImportResult = Result<Option<ImportBook>, String>;

#[cfg(not(target_os = "android"))]
pub struct ImportWorker {
    pub send: Sender<ImportRequest>,
    pub receive: Receiver<ImportResult>,
}

#[cfg(not(target_os = "android"))]
impl ImportWorker {
    pub fn spawn(ctx: egui::Context) -> std::io::Result<Self> {
        let (send, requests) = bounded(1);
        let (results, receive) = bounded(1);
        thread::Builder::new()
            .name("velmira-import".into())
            .spawn(move || {
                for request in requests {
                    let path = match request {
                        ImportRequest::Pick => rfd::FileDialog::new()
                            .add_filter("Books", &["txt", "epub", "fb2", "cbz"])
                            .pick_file(),
                        ImportRequest::File(path) => Some(path),
                    };
                    let result = path.map(import_book).transpose();
                    if results.send(result).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self { send, receive })
    }
}

fn custom_font() -> Option<Vec<u8>> {
    let path = PathBuf::from(std::env::var_os("VELMIRA_FONT")?);
    let metadata = path.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 32 * 1024 * 1024 {
        return None;
    }
    std::fs::read(path).ok()
}

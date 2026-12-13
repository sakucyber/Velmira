use std::{
    io::{Seek, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

use super::{Draft, Layout, Project, ProjectError, MAX_PAGES};
use crate::{service::ComicService, ComicPage, Storyboard};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Plan {
    pub title: String,
    /// Inclusive, zero-based chapter range.
    pub first: u32,
    pub last: u32,
    pub layout: Layout,
    pub style: String,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default = "one_page")]
    pub pages_per_chapter: u8,
}

fn one_page() -> u8 {
    1
}

pub fn chapter_excerpts(
    chapter: u32,
    paragraphs: &[String],
    pages: u8,
) -> Result<Vec<String>, String> {
    let pages = usize::from(pages);
    if !(1..=3).contains(&pages) {
        return Err("每章页数须在 1 至 3 页之间".into());
    }
    let nonempty: Vec<_> = paragraphs
        .iter()
        .enumerate()
        .filter(|(_, text)| !text.trim().is_empty())
        .map(|(index, _)| index)
        .collect();
    if nonempty.is_empty() {
        return Err("本章没有可用正文".into());
    }
    if nonempty.len() < pages {
        let text = paragraphs.join("\n");
        let count = text.chars().count();
        if count < pages {
            return Err("本章没有足够的正文分配给所选页数".into());
        }
        return (0..pages)
            .map(|page| {
                let start = page * count / pages;
                let length = (page + 1) * count / pages - start;
                Ok(text.chars().skip(start).take(length.min(4000)).collect())
            })
            .collect();
    }
    let mut excerpts = Vec::new();
    for page in 0..pages {
        let first = nonempty[page * nonempty.len() / pages];
        let end = nonempty
            .get((page + 1) * nonempty.len() / pages)
            .copied()
            .unwrap_or(paragraphs.len());
        let window = &paragraphs[first..end];
        let mut candidates = vm_core::segments::segment_chapter(chapter, window);
        vm_core::segments::rank_segments(&mut candidates, 1);
        let source = candidates
            .iter()
            .find(|segment| segment.selected)
            .map_or(window, |segment| {
                &window[segment.start_para..=segment.end_para]
            });
        let text: String = source
            .iter()
            .flat_map(|paragraph| paragraph.chars().chain(['\n']))
            .take(4000)
            .collect();
        if text.trim().is_empty() {
            return Err("本章没有足够的正文分配给所选页数".into());
        }
        excerpts.push(text);
    }
    Ok(excerpts)
}

impl Plan {
    pub const MAX_CHAPTERS: u32 = MAX_PAGES;
    pub fn count(&self) -> Option<u32> {
        self.last
            .checked_sub(self.first)?
            .checked_add(1)
            .filter(|n| {
                (1..=3).contains(&self.pages_per_chapter)
                    && *n <= Self::MAX_CHAPTERS / u32::from(self.pages_per_chapter)
                    && self.negative_prompt.chars().count() <= 600
            })
    }

    pub fn total(&self) -> u32 {
        self.count().unwrap_or_default() * u32::from(self.pages_per_chapter)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Reading,
    Storyboard,
    Rendering,
    PageReady,
}

pub struct Job {
    project: Project,
    plan: Plan,
}

impl Job {
    pub fn open(path: &Path, plan: Plan) -> Result<Self, ProjectError> {
        if plan.count().is_none() {
            return Err(ProjectError::InvalidDraft);
        }
        let project = Project::open(path, "automatic")?;
        Ok(Self { project, plan })
    }

    pub fn progress(&self) -> Result<Progress, ProjectError> {
        let pages = self.project.pages()?;
        if pages.len() > self.plan.total() as usize
            || pages.iter().enumerate().any(|(i, page)| {
                page.draft.chapter
                    != self.plan.first + i as u32 / u32::from(self.plan.pages_per_chapter)
            })
            || pages.len() % usize::from(self.plan.pages_per_chapter) != 0
        {
            return Err(ProjectError::InvalidDraft);
        }
        Ok(Progress {
            done: pages.iter().take_while(|page| page.rendered).count() as u32,
            total: self.plan.total(),
        })
    }

    pub fn run(
        &mut self,
        service: &ComicService,
        source: impl FnMut(u32, u8) -> Result<Vec<String>, String>,
        continuity: impl FnMut(u32) -> String,
        paused: impl Fn() -> bool,
        notify: impl FnMut(Progress, u32, Stage),
    ) -> Result<Progress, String> {
        let mut continuity = continuity;
        let negative_prompt = self.plan.negative_prompt.clone();
        self.run_with(
            source,
            |chapter, text| {
                service
                    .storyboard_with_continuity(text, &continuity(chapter))
                    .map_err(|error| error.to_string())
            },
            |board, layout, style| {
                service
                    .render_page(
                        board,
                        &super::RenderOptions {
                            layout,
                            style: style.chars().take(400).collect(),
                            negative_prompt: negative_prompt.clone(),
                            ..Default::default()
                        },
                    )
                    .map_err(|error| error.to_string())
            },
            paused,
            notify,
        )
    }

    fn run_with(
        &mut self,
        mut source: impl FnMut(u32, u8) -> Result<Vec<String>, String>,
        mut storyboard: impl FnMut(u32, &str) -> Result<Storyboard, String>,
        mut render: impl FnMut(&Storyboard, Layout, &str) -> Result<ComicPage, String>,
        paused: impl Fn() -> bool,
        mut notify: impl FnMut(Progress, u32, Stage),
    ) -> Result<Progress, String> {
        let error = |error: ProjectError| error.to_string();
        let mut progress = self.progress().map_err(error)?;
        progress.done = 0;
        let mut pages = self.project.pages().map_err(error)?.into_iter().peekable();
        let count = usize::from(self.plan.pages_per_chapter);
        for chapter in self.plan.first..=self.plan.last {
            let mut drafts = Vec::with_capacity(count);
            while let Some(page) = pages.next_if(|page| page.draft.chapter == chapter) {
                drafts.push(page);
            }
            if drafts.is_empty() {
                if paused() {
                    return Ok(progress);
                }
                notify(progress, chapter, Stage::Reading);
                let excerpts = source(chapter, self.plan.pages_per_chapter)
                    .map_err(|error| format!("第 {} 章：{error}", chapter + 1))?;
                if excerpts.len() != count {
                    return Err(format!("第 {} 章的分页数与计划不一致", chapter + 1));
                }
                let entries = excerpts
                    .into_iter()
                    .map(|text| Draft {
                        chapter,
                        source: text,
                        layout: self.plan.layout,
                        storyboard: None,
                        settings: super::PageSettings {
                            style: self.plan.style.chars().take(400).collect(),
                            negative_prompt: self.plan.negative_prompt.clone(),
                            ..Default::default()
                        },
                    })
                    .collect();
                drafts = self.project.add_all(entries).map_err(error)?;
            }
            for mut page in drafts {
                if page.rendered {
                    progress.done += 1;
                    continue;
                }
                if paused() {
                    return Ok(progress);
                }
                let result = (|| {
                    if page.draft.storyboard.is_none() {
                        notify(progress, chapter, Stage::Storyboard);
                        page.draft.storyboard = Some(storyboard(chapter, &page.draft.source)?);
                        page = self.project.save(page).map_err(error)?;
                    }
                    if paused() {
                        return Ok(false);
                    }
                    notify(progress, chapter, Stage::Rendering);
                    if paused() {
                        return Ok(false);
                    }
                    let image = render(
                        page.draft.storyboard.as_ref().expect("stored storyboard"),
                        page.draft.layout,
                        &self.plan.style,
                    )?;
                    self.project.store_render(&page, &image).map_err(error)?;
                    Ok::<_, String>(true)
                })()
                .map_err(|error| format!("第 {} 章：{error}", chapter + 1))?;
                if !result {
                    return Ok(progress);
                }
                progress.done += 1;
                notify(progress, chapter, Stage::PageReady);
            }
        }
        Ok(progress)
    }

    pub fn export(
        &mut self,
        output: impl Write + Seek,
        novel_id: &str,
    ) -> Result<u32, ProjectError> {
        let progress = self.progress()?;
        if progress.done != progress.total {
            return Err(ProjectError::Incomplete);
        }
        self.project.export_for_novel(output, novel_id)
    }

    pub fn clear(self) -> Result<(), ProjectError> {
        self.project.clear()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Panel;
    use std::{cell::Cell, io::Cursor};

    #[test]
    fn multipage_jobs_resume_in_order_and_export_chapter_links() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("automatic.db");
        let plan = Plan {
            title: "Novel".into(),
            first: 4,
            last: 4,
            layout: Layout::Rows,
            style: "".into(),
            negative_prompt: String::new(),
            pages_per_chapter: 2,
        };
        let sources = chapter_excerpts(4, &["甲一".into(), "乙二".into()], 2).unwrap();
        let board = |_: u32, text: &str| {
            Ok(Storyboard {
                panels: ["First", "Second"]
                    .map(|visual| Panel {
                        visual: visual.into(),
                        source_quote: text.trim().into(),
                        ..Panel::default()
                    })
                    .into(),
            })
        };
        let rendered = Cell::new(0);
        let render = |storyboard: &Storyboard, _, _: &str| {
            rendered.set(rendered.get() + 1);
            Ok(ComicPage {
                storyboard: storyboard.clone(),
                image: include_bytes!("../../../vm-media/tests/fixtures/page.jpg").to_vec(),
                extension: "jpg",
            })
        };
        let mut job = Job::open(&path, plan.clone()).unwrap();
        assert_eq!(
            job.run_with(
                |_, _| Ok(sources.clone()),
                board,
                render,
                || rendered.get() == 1,
                |_, _, _| {}
            )
            .unwrap(),
            Progress { done: 1, total: 2 }
        );
        drop(job);
        let mut job = Job::open(&path, plan).unwrap();
        assert_eq!(
            job.run_with(
                |_, _| panic!("chapter sources must survive reopening"),
                board,
                render,
                || false,
                |_, _, _| {}
            )
            .unwrap(),
            Progress { done: 2, total: 2 }
        );
        assert_eq!(rendered.get(), 2);
        let mut output = Cursor::new(Vec::new());
        let novel_id = "a".repeat(64);
        job.export(&mut output, &novel_id).unwrap();
        let mut archive = zip::ZipArchive::new(output).unwrap();
        let source: vm_core::ComicSource =
            serde_json::from_reader(archive.by_name(vm_core::COMIC_SOURCE_ENTRY).unwrap()).unwrap();
        assert_eq!(source.novel_id, novel_id);
        assert_eq!(source.chapters, [4, 4]);
        assert_eq!(source.page_for_chapter(4, 1), Some(1));
    }

    #[test]
    fn reopens_paused_job_and_reuses_saved_storyboard_after_a_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pages.sqlite3");
        let plan = Plan {
            title: "Novel".into(),
            first: 3,
            last: 4,
            layout: Layout::Rows,
            style: "ink".into(),
            negative_prompt: String::new(),
            pages_per_chapter: 1,
        };
        let pause = Cell::new(false);
        let board_calls = Cell::new(0);
        let board = |_: u32, text: &str| {
            board_calls.set(board_calls.get() + 1);
            Ok(Storyboard {
                panels: vec![
                    Panel {
                        visual: "lake".into(),
                        source_quote: text.into(),
                        ..Panel::default()
                    },
                    Panel {
                        visual: "snow".into(),
                        source_quote: text.into(),
                        ..Panel::default()
                    },
                ],
            })
        };
        let image = include_bytes!("../../../vm-media/tests/fixtures/page.jpg");
        let render = |board: &Storyboard, layout, style: &str| {
            assert_eq!((layout, style), (Layout::Rows, "ink"));
            Ok(ComicPage {
                storyboard: board.clone(),
                image: image.to_vec(),
                extension: "jpg",
            })
        };
        let mut job = Job::open(&path, plan.clone()).unwrap();
        let progress = job
            .run_with(
                |chapter, _| Ok(vec![format!("Chapter {chapter}")]),
                board,
                |board, layout, style| {
                    pause.set(true);
                    render(board, layout, style)
                },
                || pause.get(),
                |_, _, _| {},
            )
            .unwrap();
        assert_eq!(progress, Progress { done: 1, total: 2 });
        assert!(matches!(
            job.export(Cursor::new(Vec::new()), ""),
            Err(ProjectError::Incomplete)
        ));
        drop(job);

        let mut job = Job::open(&path, plan.clone()).unwrap();
        assert!(job
            .run_with(
                |chapter, _| {
                    assert_eq!(chapter, 4);
                    Ok(vec!["Last page".into()])
                },
                board,
                |_, _, _| Err("image request failed".into()),
                || false,
                |_, _, _| {}
            )
            .is_err());
        assert_eq!(board_calls.get(), 2);
        drop(job);

        let mut job = Job::open(&path, plan).unwrap();
        let progress = job
            .run_with(
                |_, _| panic!("source already saved"),
                |_, _| panic!("storyboard already saved"),
                render,
                || false,
                |_, _, _| {},
            )
            .unwrap();
        assert_eq!(progress, Progress { done: 2, total: 2 });
        let mut out = Cursor::new(Vec::new());
        assert_eq!(job.export(&mut out, "").unwrap(), 2);
        let archive = zip::ZipArchive::new(out).unwrap();
        assert_eq!(
            archive.file_names().collect::<Vec<_>>(),
            ["001.jpg", "002.jpg"]
        );
    }
}

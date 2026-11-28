use std::{
    io::{Seek, Write},
    path::Path,
    time::Duration,
};

use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::write::SimpleFileOptions;

use crate::{
    analysis::CharacterEvidence, image_extension, ComicPage, Storyboard, MAX_CHAPTER_CHARS,
};

pub mod automatic;

#[cfg(test)]
mod tests;

const MAX_PAGES: u32 = 128;
const MAX_CBZ_BYTES: i64 = 512 * 1024 * 1024;
// The reader applies its limit to the entire ZIP file, including its entry headers and directory.
const CBZ_HEADER_RESERVE: i64 = 16 * 1024;
const CBZ_SOURCE_RESERVE: i64 = 2048;
const MAX_PROJECT_IMAGE_BYTES: i64 = MAX_CBZ_BYTES - CBZ_HEADER_RESERVE - CBZ_SOURCE_RESERVE;
const MAX_HISTORY_IMAGE_BYTES: i64 = 256 * 1024 * 1024;
const MAX_VERSIONS_PER_PAGE: usize = 12;
const MAX_CHARACTERS: usize = 64;

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("漫画项目数据库错误：{0}")]
    Database(#[from] rusqlite::Error),
    #[error("漫画项目文件错误：{0}")]
    File(#[from] std::io::Error),
    #[error("漫画项目格式错误：{0}")]
    Format(#[from] serde_json::Error),
    #[error("漫画页不存在或已在其他窗口修改，请重新加载。")]
    Conflict,
    #[error("无效的原文、分镜或书籍标识。")]
    InvalidDraft,
    #[error("一个项目最多可包含 {MAX_PAGES} 页。")]
    TooManyPages,
    #[error("一个项目最多可包含 {MAX_CHARACTERS} 个角色。")]
    TooManyCharacters,
    #[error("角色仍被漫画页引用，请先取消页面中的角色选择。")]
    CharacterInUse,
    #[error("历史版本引用的角色已不存在，请重新选择角色。")]
    CharacterMissing,
    #[error("所选角色的外观描述总长度超出提示词上限。")]
    CharacterPromptTooLong,
    #[error("单页图像太大或格式不受支持。")]
    InvalidImage,
    #[error("请先生成项目中的所有漫画页再导出。")]
    Incomplete,
    #[error("生成的 CBZ 将超过 512 MiB 大小上限。")]
    TooLarge,
    #[error("写入 CBZ 失败：{0}")]
    Archive(#[from] zip::result::ZipError),
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Automatic,
    Rows,
    Columns,
    LeadPanel,
}

impl Layout {
    pub fn prompt(self) -> &'static str {
        match self {
            Self::Automatic => "",
            Self::Rows => " Use evenly spaced horizontal rows with consistent margins.",
            Self::Columns => {
                " Use a two-column grid with equal column widths and consistent margins."
            }
            Self::LeadPanel => {
                " Set the first panel across the full top width, with smaller panels below it."
            }
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PageSettings {
    pub style: String,
    pub negative_prompt: String,
    pub character_ids: Vec<i64>,
}

impl PageSettings {
    fn validate(&self) -> Result<(), ProjectError> {
        if self.style.chars().count() > 400
            || self.negative_prompt.chars().count() > 600
            || self.character_ids.len() > 20
            || self.character_ids.iter().any(|id| *id <= 0)
            || self.character_ids.windows(2).any(|pair| pair[0] >= pair[1])
        {
            return Err(ProjectError::InvalidDraft);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct CharacterPrompt {
    pub name: String,
    pub appearance: String,
}

#[derive(Clone, Debug, Default)]
pub struct RenderOptions {
    pub layout: Layout,
    pub style: String,
    pub negative_prompt: String,
    pub characters: Vec<CharacterPrompt>,
}

impl RenderOptions {
    pub fn validate(&self) -> Result<(), crate::Error> {
        if self.style.chars().count() > 400
            || self.negative_prompt.chars().count() > 600
            || self.characters.len() > 20
            || self.characters.iter().any(|character| {
                character.name.trim().is_empty()
                    || character.name.chars().count() > 80
                    || character.appearance.trim().is_empty()
                    || character.appearance.chars().count() > 600
            })
            || self
                .characters
                .iter()
                .map(|character| {
                    character.name.trim().chars().count()
                        + character.appearance.trim().chars().count()
                        + 5
                })
                .sum::<usize>()
                > 6000
        {
            return Err(crate::Error::RenderOptions);
        }
        Ok(())
    }

    pub fn character_context(&self) -> String {
        let mut context = String::new();
        for character in &self.characters {
            context.push_str("\n- ");
            context.push_str(character.name.trim());
            context.push_str(": ");
            context.push_str(character.appearance.trim());
        }
        context
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CharacterEntry {
    pub id: i64,
    pub revision: u32,
    pub name: String,
    pub aliases: Vec<String>,
    pub appearance: String,
    pub notes: String,
    pub evidence: Vec<CharacterEvidence>,
}

#[derive(Clone, Debug)]
pub struct VersionInfo {
    pub revision: u32,
    pub chapter: u32,
    pub panels: usize,
    pub rendered: bool,
    pub created_at: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Draft {
    pub chapter: u32,
    pub source: String,
    pub layout: Layout,
    pub storyboard: Option<Storyboard>,
    pub settings: PageSettings,
}

impl Draft {
    fn validate(&self) -> Result<(), ProjectError> {
        if self.source.trim().is_empty()
            || self.source.chars().take(MAX_CHAPTER_CHARS + 1).count() > MAX_CHAPTER_CHARS
            || self.settings.validate().is_err()
            || self
                .storyboard
                .as_ref()
                .is_some_and(|board| board.validate(&self.source).is_err())
        {
            return Err(ProjectError::InvalidDraft);
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Page {
    pub id: i64,
    pub revision: u32,
    pub draft: Draft,
    pub rendered: bool,
}

pub struct Project {
    db: Connection,
    book_id: String,
}

impl Project {
    pub fn open(path: &Path, book_id: &str) -> Result<Self, ProjectError> {
        if book_id.is_empty() || book_id.len() > 128 || book_id.chars().any(char::is_control) {
            return Err(ProjectError::InvalidDraft);
        }
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(3))?;
        db.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS manga_page (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                book_id TEXT NOT NULL,
                position INTEGER NOT NULL,
                revision INTEGER NOT NULL DEFAULT 1,
                draft TEXT NOT NULL,
                image BLOB,
                UNIQUE(book_id, position)
             );
             CREATE UNIQUE INDEX IF NOT EXISTS manga_page_book_id_id
                ON manga_page(book_id, id);
             CREATE TABLE IF NOT EXISTS manga_character (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                book_id TEXT NOT NULL,
                name TEXT NOT NULL,
                name_key TEXT NOT NULL,
                aliases_json TEXT NOT NULL,
                appearance TEXT NOT NULL,
                notes TEXT NOT NULL,
                evidence_json TEXT NOT NULL,
                revision INTEGER NOT NULL DEFAULT 1,
                UNIQUE(book_id, name_key)
             );
             CREATE INDEX IF NOT EXISTS manga_character_book
                ON manga_character(book_id);
             CREATE TABLE IF NOT EXISTS manga_page_version (
                book_id TEXT NOT NULL,
                page_id INTEGER NOT NULL,
                revision INTEGER NOT NULL,
                draft TEXT NOT NULL,
                image BLOB,
                kind TEXT NOT NULL,
                created_at INTEGER NOT NULL DEFAULT (unixepoch()),
                PRIMARY KEY(book_id, page_id, revision),
                FOREIGN KEY(book_id, page_id)
                    REFERENCES manga_page(book_id, id) ON DELETE CASCADE
             );",
        )?;
        Ok(Self {
            db,
            book_id: book_id.to_owned(),
        })
    }

    pub fn pages(&self) -> Result<Vec<Page>, ProjectError> {
        let mut statement = self.db.prepare(
            "SELECT id, revision, draft, image IS NOT NULL
             FROM manga_page WHERE book_id = ?1 ORDER BY position",
        )?;
        let rows = statement.query_map([&self.book_id], read_page)?;
        rows.map(|row| row.map_err(ProjectError::from)).collect()
    }

    pub fn characters(&self) -> Result<Vec<CharacterEntry>, ProjectError> {
        read_characters(&self.db, &self.book_id)
    }

    pub fn save_character(
        &mut self,
        mut entry: CharacterEntry,
    ) -> Result<CharacterEntry, ProjectError> {
        validate_character(&entry)?;
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        entry = save_character_in(&write, &self.book_id, entry)?;
        write.commit()?;
        Ok(entry)
    }

    pub fn remove_character(&mut self, entry: &CharacterEntry) -> Result<(), ProjectError> {
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut pages = write.prepare("SELECT draft FROM manga_page WHERE book_id=?1")?;
            let drafts = pages.query_map([&self.book_id], |row| row.get::<_, String>(0))?;
            for draft in drafts {
                let draft: Draft = serde_json::from_str(&draft?)?;
                if draft.settings.character_ids.contains(&entry.id) {
                    return Err(ProjectError::CharacterInUse);
                }
            }
        }
        expect_change(write.execute(
            "DELETE FROM manga_character WHERE book_id=?1 AND id=?2 AND revision=?3",
            params![self.book_id, entry.id, entry.revision],
        )?)?;
        write.commit()?;
        Ok(())
    }

    pub fn import_characters(
        &mut self,
        entries: Vec<CharacterEvidence>,
    ) -> Result<Vec<CharacterEntry>, ProjectError> {
        if entries.len() > MAX_CHARACTERS {
            return Err(ProjectError::InvalidDraft);
        }
        for evidence in &entries {
            validate_character(&CharacterEntry {
                id: 0,
                revision: 0,
                name: evidence.name.clone(),
                aliases: evidence.aliases.clone(),
                appearance: evidence.description.clone(),
                notes: String::new(),
                evidence: vec![evidence.clone()],
            })?;
        }
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut existing = read_characters(&write, &self.book_id)?;
        let mut imported = Vec::with_capacity(entries.len());
        for evidence in entries {
            let key = name_key(&evidence.name);
            let matched = existing
                .iter()
                .find(|item| name_key(&item.name) == key)
                .or_else(|| {
                    let mut aliases = existing.iter().filter(|item| {
                        item.aliases.iter().any(|alias| name_key(alias) == key)
                            || evidence.aliases.iter().any(|alias| {
                                name_key(alias) == name_key(&item.name)
                                    || item
                                        .aliases
                                        .iter()
                                        .any(|known| name_key(known) == name_key(alias))
                            })
                    });
                    let first = aliases.next();
                    aliases.next().is_none().then_some(first).flatten()
                });
            let saved = if let Some(mut item) = matched.cloned() {
                for alias in evidence.aliases.clone() {
                    if item.aliases.len() < 8
                        && name_key(&alias) != name_key(&item.name)
                        && !item
                            .aliases
                            .iter()
                            .any(|known| name_key(known) == name_key(&alias))
                    {
                        item.aliases.push(alias);
                    }
                }
                if item.appearance.trim().is_empty() {
                    item.appearance = evidence.description.clone();
                }
                if item.evidence.len() < 3
                    && !item
                        .evidence
                        .iter()
                        .any(|known| known.loc == evidence.loc && known.quote == evidence.quote)
                {
                    item.evidence.push(evidence);
                }
                save_character_in(&write, &self.book_id, item)?
            } else {
                save_character_in(
                    &write,
                    &self.book_id,
                    CharacterEntry {
                        id: 0,
                        revision: 0,
                        name: evidence.name.clone(),
                        aliases: evidence.aliases.clone(),
                        appearance: evidence.description.clone(),
                        notes: String::new(),
                        evidence: vec![evidence],
                    },
                )?
            };
            if let Some(item) = existing.iter_mut().find(|item| item.id == saved.id) {
                *item = saved.clone();
            } else {
                existing.push(saved.clone());
            }
            imported.push(saved);
        }
        write.commit()?;
        Ok(imported)
    }

    pub fn prompt_characters(&self, ids: &[i64]) -> Result<Vec<CharacterPrompt>, ProjectError> {
        PageSettings {
            character_ids: ids.to_vec(),
            ..PageSettings::default()
        }
        .validate()?;
        let mut statement = self
            .db
            .prepare("SELECT name, appearance FROM manga_character WHERE book_id=?1 AND id=?2")?;
        let mut result = Vec::with_capacity(ids.len());
        for id in ids {
            let character = statement
                .query_row(params![self.book_id, id], |row| {
                    Ok(CharacterPrompt {
                        name: row.get(0)?,
                        appearance: row.get(1)?,
                    })
                })
                .optional()?
                .ok_or(ProjectError::InvalidDraft)?;
            result.push(character);
        }
        RenderOptions {
            characters: result.clone(),
            ..RenderOptions::default()
        }
        .validate()
        .map_err(|_| ProjectError::CharacterPromptTooLong)?;
        Ok(result)
    }

    pub fn add(&mut self, draft: Draft) -> Result<Page, ProjectError> {
        self.add_all(vec![draft]).map(|mut pages| pages.remove(0))
    }

    pub(super) fn add_all(&mut self, drafts: Vec<Draft>) -> Result<Vec<Page>, ProjectError> {
        for draft in &drafts {
            draft.validate()?;
        }
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for draft in &drafts {
            validate_character_refs(&write, &self.book_id, &draft.settings.character_ids)?;
        }
        let (count, position): (u32, i64) = write.query_row(
            "SELECT COUNT(*), IFNULL(MAX(position), 0) + 1 FROM manga_page WHERE book_id = ?1",
            [&self.book_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if drafts.len() > (MAX_PAGES - count.min(MAX_PAGES)) as usize {
            return Err(ProjectError::TooManyPages);
        }
        let mut pages = Vec::with_capacity(drafts.len());
        for (index, draft) in drafts.into_iter().enumerate() {
            let raw = serde_json::to_string(&draft)?;
            let (id, revision) = write.query_row(
                "INSERT INTO manga_page(book_id, position, draft) VALUES (?1, ?2, ?3)
                 RETURNING id, revision",
                params![self.book_id, position + index as i64, raw],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            pages.push(Page {
                id,
                revision,
                draft,
                rendered: false,
            });
        }
        write.commit()?;
        Ok(pages)
    }

    pub fn save(&mut self, mut page: Page) -> Result<Page, ProjectError> {
        page.draft.validate()?;
        let draft = serde_json::to_string(&page.draft)?;
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_character_refs(&write, &self.book_id, &page.draft.settings.character_ids)?;
        snapshot_current(&write, &self.book_id, page.id, page.revision, "edit")?;
        let current: String = write
            .query_row(
                "SELECT draft FROM manga_page WHERE book_id=?1 AND id=?2 AND revision=?3",
                params![self.book_id, page.id, page.revision],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        let unchanged = serde_json::from_str::<Draft>(&current)? == page.draft;
        let draft = if unchanged { current } else { draft };
        (page.revision, page.rendered) = write
            .query_row(
                "UPDATE manga_page SET revision = revision + 1, draft = ?1,
                 image = CASE WHEN ?2 THEN image ELSE NULL END
                 WHERE book_id = ?3 AND id = ?4 AND revision = ?5
                 RETURNING revision, image IS NOT NULL",
                params![draft, unchanged, self.book_id, page.id, page.revision],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        write.commit()?;
        Ok(page)
    }

    pub fn store_render(&mut self, page: &Page, result: &ComicPage) -> Result<(), ProjectError> {
        let board = page.draft.storyboard.as_ref();
        if board != Some(&result.storyboard) {
            return Err(ProjectError::InvalidDraft);
        }
        page.draft
            .settings
            .validate()
            .map_err(|_| ProjectError::InvalidDraft)?;
        if result.image.len() > vm_media::MAX_IMAGE_BYTES || image_extension(&result.image).is_err()
        {
            return Err(ProjectError::InvalidImage);
        }
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        snapshot_current(&write, &self.book_id, page.id, page.revision, "render")?;
        let current: String = write
            .query_row(
                "SELECT draft FROM manga_page WHERE book_id=?1 AND id=?2 AND revision=?3",
                params![self.book_id, page.id, page.revision],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        if serde_json::from_str::<Draft>(&current)? != page.draft {
            return Err(ProjectError::Conflict);
        }
        let other_images: i64 = write.query_row(
            "SELECT COALESCE(SUM(LENGTH(image)), 0) FROM manga_page WHERE book_id = ?1 AND id != ?2",
            params![self.book_id, page.id],
            |row| row.get(0),
        )?;
        if other_images + result.image.len() as i64 > MAX_PROJECT_IMAGE_BYTES {
            return Err(ProjectError::TooLarge);
        }
        expect_change(write.execute(
            "UPDATE manga_page SET revision = revision + 1, image = ?1
             WHERE book_id = ?2 AND id = ?3 AND revision = ?4",
            params![result.image, self.book_id, page.id, page.revision],
        )?)?;
        write.commit()?;
        Ok(())
    }

    pub fn versions(&self, page: &Page) -> Result<Vec<VersionInfo>, ProjectError> {
        let current: Option<u32> = self
            .db
            .query_row(
                "SELECT revision FROM manga_page WHERE book_id=?1 AND id=?2 AND revision=?3",
                params![self.book_id, page.id, page.revision],
                |row| row.get(0),
            )
            .optional()?;
        if current.is_none() {
            return Err(ProjectError::Conflict);
        }
        let mut statement = self.db.prepare(
            "SELECT revision,draft,image IS NOT NULL,created_at FROM manga_page_version
             WHERE book_id=?1 AND page_id=?2 ORDER BY revision DESC",
        )?;
        let rows = statement.query_map(params![self.book_id, page.id], |row| {
            let draft: Draft =
                serde_json::from_str(&row.get::<_, String>(1)?).map_err(json_error)?;
            Ok(VersionInfo {
                revision: row.get(0)?,
                chapter: draft.chapter,
                panels: draft.storyboard.map_or(0, |board| board.panels.len()),
                rendered: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        rows.map(|row| row.map_err(ProjectError::from)).collect()
    }

    pub fn preview_version(
        &self,
        page: &Page,
        revision: u32,
    ) -> Result<vm_media::RgbaImage, ProjectError> {
        let image: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT v.image FROM manga_page_version v
                 JOIN manga_page p ON p.book_id=v.book_id AND p.id=v.page_id
                 WHERE v.book_id=?1 AND v.page_id=?2 AND v.revision=?3
                   AND p.revision=?4 AND v.image IS NOT NULL",
                params![self.book_id, page.id, revision, page.revision],
                |row| row.get(0),
            )
            .optional()?;
        let image = image.ok_or(ProjectError::Conflict)?;
        vm_media::decode_page(&image, 1024).map_err(|_| ProjectError::InvalidImage)
    }

    pub fn restore(&mut self, page: &Page, revision: u32) -> Result<Page, ProjectError> {
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        snapshot_current(&write, &self.book_id, page.id, page.revision, "restore")?;
        let (raw, image): (String, Option<Vec<u8>>) = write
            .query_row(
                "SELECT draft,image FROM manga_page_version
                 WHERE book_id=?1 AND page_id=?2 AND revision=?3",
                params![self.book_id, page.id, revision],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        let draft: Draft = serde_json::from_str(&raw).map_err(ProjectError::from)?;
        draft.validate()?;
        validate_character_refs(&write, &self.book_id, &draft.settings.character_ids)?;
        let restored = write
            .query_row(
                "UPDATE manga_page SET revision=revision+1,draft=?1,image=?2
             WHERE book_id=?3 AND id=?4 AND revision=?5
             RETURNING revision,image IS NOT NULL",
                params![raw, image, self.book_id, page.id, page.revision],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        write.commit()?;
        Ok(Page {
            id: page.id,
            revision: restored.0,
            draft,
            rendered: restored.1,
        })
    }

    pub fn duplicate(&mut self, page: &Page) -> Result<Page, ProjectError> {
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: String = write
            .query_row(
                "SELECT draft FROM manga_page WHERE book_id=?1 AND id=?2 AND revision=?3",
                params![self.book_id, page.id, page.revision],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        let (count, position): (u32, i64) = write.query_row(
            "SELECT COUNT(*),IFNULL(MAX(position),0)+1 FROM manga_page WHERE book_id=?1",
            [&self.book_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if count >= MAX_PAGES {
            return Err(ProjectError::TooManyPages);
        }
        let (id, revision) = write.query_row(
            "INSERT INTO manga_page(book_id,position,draft) VALUES (?1,?2,?3)
             RETURNING id,revision",
            params![self.book_id, position, raw],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        write.commit()?;
        let draft: Draft = serde_json::from_str(&raw)?;
        Ok(Page {
            id,
            revision,
            draft,
            rendered: false,
        })
    }

    pub fn remove(&self, page: &Page) -> Result<(), ProjectError> {
        expect_change(self.db.execute(
            "DELETE FROM manga_page WHERE book_id = ?1 AND id = ?2 AND revision = ?3",
            params![self.book_id, page.id, page.revision],
        )?)
    }

    pub(super) fn clear(&self) -> Result<(), ProjectError> {
        self.db
            .execute("DELETE FROM manga_page WHERE book_id = ?1", [&self.book_id])?;
        Ok(())
    }

    pub fn preview(&self, page: &Page) -> Result<vm_media::RgbaImage, ProjectError> {
        let image: Vec<u8> = self
            .db
            .query_row(
                "SELECT image FROM manga_page WHERE book_id = ?1 AND id = ?2 AND revision = ?3
                 AND image IS NOT NULL",
                params![self.book_id, page.id, page.revision],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        vm_media::decode_page(&image, 1024).map_err(|_| ProjectError::InvalidImage)
    }

    pub fn move_page(&mut self, page: &Page, later: bool) -> Result<(), ProjectError> {
        let write = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let position: i64 = write
            .query_row(
                "SELECT position FROM manga_page WHERE book_id = ?1 AND id = ?2 AND revision = ?3",
                params![self.book_id, page.id, page.revision],
                |row| row.get(0),
            )
            .optional()?
            .ok_or(ProjectError::Conflict)?;
        let neighbor = if later {
            "SELECT id, position FROM manga_page WHERE book_id = ?1 AND position > ?2 ORDER BY position LIMIT 1"
        } else {
            "SELECT id, position FROM manga_page WHERE book_id = ?1 AND position < ?2 ORDER BY position DESC LIMIT 1"
        };
        if let Some((other, other_position)) = write
            .query_row(neighbor, params![self.book_id, position], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .optional()?
        {
            write.execute(
                "UPDATE manga_page SET position = 0 WHERE id = ?1",
                [page.id],
            )?;
            write.execute(
                "UPDATE manga_page SET position = ?1, revision = revision + 1 WHERE id = ?2",
                params![position, other],
            )?;
            write.execute(
                "UPDATE manga_page SET position = ?1, revision = revision + 1 WHERE id = ?2",
                params![other_position, page.id],
            )?;
        }
        write.commit()?;
        Ok(())
    }

    pub fn export_cbz(&mut self, output: impl Write + Seek) -> Result<u32, ProjectError> {
        let novel_id = self.book_id.clone();
        self.export_for_novel(output, &novel_id)
    }

    fn export_for_novel(
        &mut self,
        output: impl Write + Seek,
        novel_id: &str,
    ) -> Result<u32, ProjectError> {
        let read = self.db.transaction()?;
        let (total, rendered, bytes): (u32, u32, i64) = read.query_row(
            "SELECT COUNT(*), COUNT(image), COALESCE(SUM(LENGTH(image)), 0)
             FROM manga_page WHERE book_id = ?1",
            [&self.book_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if total == 0 || total != rendered {
            return Err(ProjectError::Incomplete);
        }
        if bytes > MAX_PROJECT_IMAGE_BYTES {
            return Err(ProjectError::TooLarge);
        }
        let mut archive = zip::ZipWriter::new(output);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let chapter_list = {
            let mut statement =
                read.prepare("SELECT draft FROM manga_page WHERE book_id = ?1 ORDER BY position")?;
            let rows = statement.query_map([&self.book_id], |row| row.get::<_, String>(0))?;
            rows.map(|row| {
                let draft: Draft = serde_json::from_str(&row?)?;
                Ok(draft.chapter)
            })
            .collect::<Result<Vec<_>, ProjectError>>()?
        };
        let source = vm_core::ComicSource {
            version: 1,
            novel_id: novel_id.to_owned(),
            chapters: chapter_list,
        };
        if source.valid_for(total as usize) {
            archive.start_file(vm_core::COMIC_SOURCE_ENTRY, options)?;
            serde_json::to_writer(&mut archive, &source)?;
        }
        let mut statement =
            read.prepare("SELECT image FROM manga_page WHERE book_id = ?1 ORDER BY position")?;
        let images = statement.query_map([&self.book_id], |row| row.get::<_, Vec<u8>>(0))?;
        for (index, image) in images.enumerate() {
            let image = image?;
            let extension = image_extension(&image).map_err(|_| ProjectError::InvalidImage)?;
            archive.start_file(format!("{:03}.{extension}", index + 1), options)?;
            archive.write_all(&image)?;
        }
        archive.finish()?.flush()?;
        Ok(total)
    }
}

fn snapshot_current(
    write: &rusqlite::Transaction<'_>,
    book_id: &str,
    page_id: i64,
    revision: u32,
    kind: &str,
) -> Result<(), ProjectError> {
    let current: Option<(String, Option<Vec<u8>>)> = write
        .query_row(
            "SELECT draft,image FROM manga_page
             WHERE book_id=?1 AND id=?2 AND revision=?3",
            params![book_id, page_id, revision],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((draft, image)) = current {
        write.execute(
            "INSERT OR IGNORE INTO manga_page_version
                (book_id,page_id,revision,draft,image,kind) VALUES (?1,?2,?3,?4,?5,?6)",
            params![book_id, page_id, revision, draft, image, kind],
        )?;
        prune_history(write, book_id, page_id)?;
    }
    Ok(())
}

fn prune_history(
    write: &rusqlite::Transaction<'_>,
    book_id: &str,
    page_id: i64,
) -> Result<(), ProjectError> {
    write.execute(
        "DELETE FROM manga_page_version WHERE rowid IN (
            SELECT rowid FROM manga_page_version
            WHERE book_id=?1 AND page_id=?2 ORDER BY revision ASC LIMIT -1 OFFSET ?3)",
        params![book_id, page_id, MAX_VERSIONS_PER_PAGE],
    )?;
    let bytes: i64 = write.query_row(
        "SELECT COALESCE(SUM(LENGTH(image)),0) FROM manga_page_version WHERE book_id=?1",
        [book_id],
        |row| row.get(0),
    )?;
    let mut remaining = bytes;
    while remaining > MAX_HISTORY_IMAGE_BYTES {
        let deleted = write.execute(
            "DELETE FROM manga_page_version WHERE rowid = (
                SELECT rowid FROM manga_page_version WHERE book_id=?1
                ORDER BY rowid LIMIT 1)",
            [book_id],
        )?;
        if deleted == 0 {
            break;
        }
        remaining = write.query_row(
            "SELECT COALESCE(SUM(LENGTH(image)),0) FROM manga_page_version WHERE book_id=?1",
            [book_id],
            |row| row.get(0),
        )?;
    }
    Ok(())
}

fn read_characters(
    db: &rusqlite::Connection,
    book_id: &str,
) -> Result<Vec<CharacterEntry>, ProjectError> {
    let mut statement = db.prepare(
        "SELECT id, revision, name, aliases_json, appearance, notes, evidence_json
         FROM manga_character WHERE book_id=?1 ORDER BY id",
    )?;
    let rows = statement.query_map([book_id], |row| {
        Ok(CharacterEntry {
            id: row.get(0)?,
            revision: row.get(1)?,
            name: row.get(2)?,
            aliases: serde_json::from_str(&row.get::<_, String>(3)?).map_err(json_error)?,
            appearance: row.get(4)?,
            notes: row.get(5)?,
            evidence: serde_json::from_str(&row.get::<_, String>(6)?).map_err(json_error)?,
        })
    })?;
    rows.map(|row| row.map_err(ProjectError::from)).collect()
}

fn save_character_in(
    write: &rusqlite::Transaction<'_>,
    book_id: &str,
    mut entry: CharacterEntry,
) -> Result<CharacterEntry, ProjectError> {
    validate_character(&entry)?;
    let key = name_key(&entry.name);
    let aliases = serde_json::to_string(&entry.aliases)?;
    let evidence = serde_json::to_string(&entry.evidence)?;
    if entry.id == 0 {
        if write
            .query_row(
                "SELECT id FROM manga_character WHERE book_id=?1 AND name_key=?2",
                params![book_id, key],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some()
        {
            return Err(ProjectError::Conflict);
        }
        if write.query_row(
            "SELECT COUNT(*) FROM manga_character WHERE book_id=?1",
            [book_id],
            |row| row.get::<_, i64>(0),
        )? >= MAX_CHARACTERS as i64
        {
            return Err(ProjectError::TooManyCharacters);
        }
        (entry.id, entry.revision) = write.query_row(
            "INSERT INTO manga_character(book_id,name,name_key,aliases_json,appearance,notes,evidence_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7) RETURNING id,revision",
            params![book_id, entry.name, key, aliases, entry.appearance, entry.notes, evidence],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
    } else {
        if write
            .query_row(
                "SELECT id FROM manga_character WHERE book_id=?1 AND name_key=?2 AND id<>?3",
                params![book_id, key, entry.id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?
            .is_some()
        {
            return Err(ProjectError::Conflict);
        }
        expect_change(write.execute(
            "UPDATE manga_character SET name=?1,name_key=?2,aliases_json=?3,
             appearance=?4,notes=?5,evidence_json=?6,revision=revision+1
             WHERE book_id=?7 AND id=?8 AND revision=?9",
            params![
                entry.name,
                key,
                aliases,
                entry.appearance,
                entry.notes,
                evidence,
                book_id,
                entry.id,
                entry.revision
            ],
        )?)?;
        entry.revision += 1;
    }
    Ok(entry)
}

fn validate_character_refs(
    db: &rusqlite::Connection,
    book_id: &str,
    ids: &[i64],
) -> Result<(), ProjectError> {
    PageSettings {
        character_ids: ids.to_vec(),
        ..PageSettings::default()
    }
    .validate()?;
    let mut statement = db.prepare("SELECT 1 FROM manga_character WHERE book_id=?1 AND id=?2")?;
    for id in ids {
        if statement
            .query_row(params![book_id, id], |_| Ok(()))
            .optional()?
            .is_none()
        {
            return Err(ProjectError::CharacterMissing);
        }
    }
    Ok(())
}

fn name_key(name: &str) -> String {
    name.trim()
        .chars()
        .flat_map(char::to_lowercase)
        .filter(|character| !character.is_whitespace() && !character.is_control())
        .collect()
}

fn validate_character(entry: &CharacterEntry) -> Result<(), ProjectError> {
    let bounded = |text: &str, max: usize, nonempty: bool| {
        !text.chars().any(char::is_control)
            && text.chars().count() <= max
            && (!nonempty || !text.trim().is_empty())
    };
    if entry.id < 0
        || !bounded(&entry.name, 80, true)
        || name_key(&entry.name).is_empty()
        || !bounded(&entry.appearance, 600, true)
        || !bounded(&entry.notes, 400, false)
        || entry.aliases.len() > 8
        || entry.aliases.iter().any(|alias| !bounded(alias, 80, true))
        || entry.evidence.len() > 3
        || entry.evidence.iter().any(|item| {
            !bounded(&item.name, 80, true)
                || !bounded(&item.description, 600, true)
                || !bounded(&item.quote, 300, true)
                || item.quote.contains('\n')
                || item.aliases.len() > 8
                || item.aliases.iter().any(|alias| !bounded(alias, 80, true))
        })
    {
        return Err(ProjectError::InvalidDraft);
    }
    Ok(())
}

fn json_error(error: serde_json::Error) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
}

fn read_page(row: &Row<'_>) -> rusqlite::Result<Page> {
    let raw: String = row.get(2)?;
    Ok(Page {
        id: row.get(0)?,
        revision: row.get(1)?,
        draft: serde_json::from_str(&raw).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                2,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        rendered: row.get(3)?,
    })
}

fn expect_change(rows: usize) -> Result<(), ProjectError> {
    if rows == 1 {
        Ok(())
    } else {
        Err(ProjectError::Conflict)
    }
}

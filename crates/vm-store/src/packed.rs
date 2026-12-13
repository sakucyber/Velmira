//! File-based TXT imports. Store large novels as independently compressed
//! chapters, with LF as an unambiguous paragraph separator after normalization.
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use vm_core::{BookFormat, BookSummary, Loc};
use vm_format::TxtReader;

use crate::{database, Error, Result, SearchHit};

pub(super) fn contains(db: &Connection, id: &str) -> Result<bool> {
    // Read-only clients and migration tools can also open a pre-v8 library.
    if !db
        .prepare_cached("SELECT 1 FROM sqlite_schema WHERE name='packed_txt'")?
        .exists([])?
    {
        return Ok(false);
    }
    Ok(db
        .prepare_cached("SELECT 1 FROM packed_txt WHERE book_id=?1")?
        .exists([id])?)
}

#[path = "numbered.rs"]
mod numbered;

pub(super) fn import(
    db: &mut Connection,
    path: &Path,
    mut progress: impl FnMut(u8),
) -> Result<(BookSummary, bool)> {
    let mut source = TxtReader::open(path, |p| progress(p / 5))?;
    if let Some(count) = source.numbered_parts() {
        return numbered::insert(db, source, count, progress);
    }
    let mut count = 0u32;
    source.chapters(
        |p| progress(20 + p / 5),
        |_| {
            count = count
                .checked_add(1)
                .ok_or_else(|| Error::Invalid("too many chapters".into()))?;
            Ok::<_, Error>(())
        },
    )?;
    if count == 0 {
        return Err(vm_format::FormatError::Empty.into());
    }
    // The existing cross-device identity includes the final chapter count
    // before any paragraph data. Replaying avoids a book-sized RAM buffer.
    let mut hash = database::text_hash(source.title(), u64::from(count), BookFormat::Txt);
    source.chapters(
        |p| progress(40 + p / 5),
        |chapter| {
            database::hash_chapter(&mut hash, &chapter);
            Ok::<_, Error>(())
        },
    )?;
    let id = hash.finalize().to_hex().to_string();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let inserted = tx.execute(
        "INSERT INTO book(id, title, format, encoding, chapter_count, author)
         VALUES (?1, ?2, 'txt', ?3, ?4, ?5) ON CONFLICT(id) DO NOTHING",
        params![
            id,
            source.title(),
            database::encoding_name(source.encoding()),
            count,
            source.author()
        ],
    )? != 0;
    if inserted {
        let packed = source.prefer_packed();
        if packed {
            tx.execute("INSERT INTO packed_txt(book_id) VALUES (?1)", [&id])?;
        }
        let mut compressor = zstd::bulk::Compressor::new(2)?;
        let mut idx = 0u32;
        source.chapters(|p| progress(60 + p * 2 / 5), |chapter| {
            if idx >= count {
                return Err(vm_format::FormatError::TxtChanged.into());
            }
            if packed {
                let body = chapter.paragraphs.join("\n");
                let bytes = compressor.compress(body.as_bytes())?;
                tx.prepare_cached(
                    "INSERT INTO chapter(book_id, idx, title, byte_len, body) VALUES (?1, ?2, ?3, ?4, ?5)"
                )?.execute(params![id, idx, chapter.title, body.len(), bytes])?;
            } else {
                database::insert_chapter(&tx, &id, idx, &chapter.title, &chapter.paragraphs)?;
            }
            idx += 1;
            Ok::<_, Error>(())
        })?;
        if idx != count {
            return Err(vm_format::FormatError::TxtChanged.into());
        }
    } else {
        database::restore_reimport(&tx, &id)?;
    }
    let summary = database::summary(&tx, &id)?;
    tx.commit()?;
    Ok((summary, !inserted))
}

fn unpack<'a>(
    decoder: &mut zstd::bulk::Decompressor<'_>,
    bytes: &[u8],
    len: usize,
    buffer: &'a mut Vec<u8>,
) -> Result<&'a str> {
    if len > 256 * 1024 {
        return Err(Error::Invalid(
            "packed chapter exceeds its size limit".into(),
        ));
    }
    buffer.resize(len, 0);
    if decoder.decompress_to_buffer(bytes, &mut buffer[..])? != len {
        return Err(Error::Invalid("invalid packed chapter length".into()));
    }
    std::str::from_utf8(buffer).map_err(|error| Error::Invalid(error.to_string()))
}

pub(super) fn paragraph(db: &Connection, id: &str, loc: &Loc, mark: bool) -> Result<Option<u32>> {
    let chapter: Option<(usize, Vec<u8>)> = db
        .prepare_cached("SELECT byte_len, body FROM chapter WHERE book_id=?1 AND idx=?2")?
        .query_row(params![id, loc.chapter], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    let Some((len, bytes)) = chapter else {
        return Ok(None);
    };
    let mut buffer = Vec::new();
    let text = unpack(
        &mut zstd::bulk::Decompressor::new()?,
        &bytes,
        len,
        &mut buffer,
    )?;
    let mut start = 0usize;
    for (idx, line) in text.lines().enumerate() {
        if idx == loc.para as usize {
            let chars = line.chars().count() as u32;
            if mark {
                db.prepare_cached(
                    "INSERT INTO paragraph(book_id,chapter,idx,byte_off,byte_len,char_len)
                     VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(book_id,chapter,idx) DO NOTHING",
                )?
                .execute(params![
                    id,
                    loc.chapter,
                    loc.para,
                    start,
                    line.len(),
                    chars
                ])?;
            }
            return Ok(Some(chars));
        }
        start += line.len() + 1;
    }
    Ok(None)
}

#[path = "packed_index.rs"]
pub(crate) mod index;

/// Walk the covering (book_id, idx) index and fetch only potential matches.
/// Search remains exact when the optional filter is absent or still warming.
pub(super) fn search(
    db: &Connection,
    id: &str,
    chapter: Option<u32>,
    query: &str,
    limit: u32,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<SearchHit>> {
    let mut filter = if chapter.is_none() {
        index::Filter::for_query(db, query)
    } else {
        None
    };
    let mut stmt = db.prepare_cached(
        "SELECT idx FROM chapter WHERE book_id=?1 AND idx BETWEEN ?2 AND ?3 ORDER BY idx",
    )?;
    let mut body =
        db.prepare_cached("SELECT byte_len,body FROM chapter WHERE book_id=?1 AND idx=?2")?;
    let mut rows = stmt.query(params![
        id,
        chapter.unwrap_or(0),
        chapter.unwrap_or(u32::MAX)
    ])?;
    let mut hits = Vec::new();
    let mut decoder = zstd::bulk::Decompressor::new()?;
    let mut buffer = Vec::new();
    let fold = query
        .chars()
        .any(|ch| ch.is_lowercase() || ch.is_uppercase());
    let folded = query.to_lowercase();
    while let Some(row) = rows.next()? {
        if cancelled() {
            return Ok(Vec::new());
        }
        let idx = row.get::<_, u32>(0)?;
        if filter.as_mut().is_some_and(|f| !f.possible(id, idx)) {
            continue;
        }
        let mut current = body.query(params![id, idx])?;
        let row = current
            .next()?
            .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
        let bytes = row
            .get_ref(1)?
            .as_blob()
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let text = unpack(&mut decoder, bytes, row.get(0)?, &mut buffer)?;
        if !fold && !text.contains(query) {
            continue;
        }
        for (para, line) in text.lines().enumerate() {
            if !line.contains(query) && !(fold && line.to_lowercase().contains(&folded)) {
                continue;
            }
            let (off, excerpt) = database::excerpt(line, query);
            hits.push(SearchHit {
                loc: Loc {
                    chapter: idx,
                    para: para as u32,
                    off,
                },
                excerpt,
            });
            if hits.len() == limit as usize {
                return Ok(hits);
            }
        }
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{reading_marks, AnnotationColor, ShelfStatus};
    use std::{
        fs,
        io::{BufRead, BufReader},
        time::Instant,
    };

    #[test]
    fn full_scan_can_be_replaced_without_blocking_navigation() {
        use crate::{Command, Event, Store};
        use std::{cell::Cell, time::Duration};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("islands.txt");
        fs::write(
            &source,
            format!("起点\n{}终点\n", "潮水涨落\n".repeat(65_000)),
        )
        .unwrap();
        let path = dir.path().join("library.db");
        let mut db = database::open(&path).unwrap();
        let (book, _) = import(&mut db, &source, |_| {}).unwrap();
        assert!(contains(&db, &book.id).unwrap());
        let seen = Cell::new(0);
        let result = database::search_until(&db, &book.id, None, "没有这句话", 20, || {
            seen.set(seen.get() + 1);
            seen.get() > 2
        })
        .unwrap();
        assert!(result.is_empty());
        assert_eq!(seen.get(), 3);
        drop(db);
        let store = Store::spawn(path, || {}).unwrap();
        let receive = || store.events().recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(receive(), Event::Ready));
        let search = |q: &str| Command::Search {
            book_id: book.id.clone(),
            query: q.into(),
            chapter: None,
            limit: 20,
        };
        store.send(search("没有这句话")).unwrap();
        store
            .send(Command::ReadChapter {
                book_id: book.id.clone(),
                chapter: book.chapter_count - 1,
            })
            .unwrap();
        store.send(search("起点")).unwrap();
        let mut read = false;
        let mut found = false;
        while !read || !found {
            match receive() {
                Event::ChapterRead { chapter, .. } => {
                    assert!(chapter.paragraphs.last().unwrap().ends_with("终点"));
                    read = true;
                }
                Event::SearchResults { query, hits, .. } if query == "起点" => {
                    assert_eq!(hits.len(), 1);
                    assert_eq!(hits[0].loc, Loc::default());
                    found = true;
                }
                Event::SearchResults { .. } => {}
                event => panic!("{event:?}"),
            }
        }
    }

    #[test]
    fn packed_marks_search_and_reimport_survive_without_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("book.txt");
        let library = dir.path().join("test.db");
        let mut db = database::open(&library).unwrap();
        let mut text = "第一章 开始\n".to_owned();
        text.push_str(&"春雨\n".repeat(60_010));
        text.push_str("第二章 归途\n清晨😀Station青岛北站\n");
        fs::write(&path, &text).unwrap();
        let mut progress = Vec::new();
        let (book, duplicate) = import(&mut db, &path, |p| progress.push(p)).unwrap();
        assert!(!duplicate);
        assert!(progress.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(book.chapter_count, 5);
        assert!(contains(&db, &book.id).unwrap());
        let loc = Loc {
            chapter: book.chapter_count - 1,
            para: 0,
            off: 3,
        };
        assert_eq!(
            database::search(&db, &book.id, None, "station", 10).unwrap()[0].loc,
            loc
        );
        assert_eq!(
            database::search(&db, &book.id, Some(loc.chapter), "北", 10).unwrap()[0]
                .loc
                .off,
            12
        );
        assert!(database::search(&db, &book.id, Some(1), "北", 10)
            .unwrap()
            .is_empty());
        assert_eq!(
            database::search(&db, &book.id, None, "春雨", 6)
                .unwrap()
                .len(),
            6
        );
        assert!(!database::valid_progress(&db, &book.id, &Loc { para: 4, ..loc }).unwrap());
        database::save_progress(&db, &book.id, &loc).unwrap();
        reading_marks::add_bookmark(&mut db, &book.id, loc, Some("测试")).unwrap();
        reading_marks::add_annotation(&mut db, &book.id, loc, 10, None, AnnotationColor::Yellow)
            .unwrap();
        database::set_book_status(&mut db, &book.id, ShelfStatus::Removed).unwrap();
        drop(db);
        let mut db = database::open(&library).unwrap();
        let (other, duplicate) = import(&mut db, &path, |_| {}).unwrap();
        assert!(duplicate);
        fs::remove_file(path).unwrap();
        assert_eq!(other.id, book.id);
        assert_eq!(other.progress, Some(loc));
        assert_eq!(
            reading_marks::list_bookmarks(&db, &book.id, 0).unwrap().0[0].loc,
            loc
        );
        assert_eq!(
            reading_marks::list_annotations(&db, &book.id, loc.chapter).unwrap()[0].text,
            "Station"
        );
        assert!(!db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
        assert_eq!(database::list_books(&db, 0).unwrap().0, [other]);
        assert_eq!(
            database::chapter(&db, &book.id, loc.chapter)
                .unwrap()
                .paragraphs,
            ["清晨😀Station青岛北站"]
        );
    }

    #[test]
    fn compatible_identity_and_rollback_when_source_changes() {
        let temp = tempfile::tempdir().unwrap();
        let mut db = database::open(&temp.path().join("test.db")).unwrap();
        let path = temp.path().join("example.txt");
        let original = "Some regular book.\nAnother line.";
        fs::write(&path, original).unwrap();
        let legacy = vm_format::parse_txt(original.as_bytes(), "example.txt").unwrap();
        let id = database::text_id(&legacy, BookFormat::Txt);
        assert_eq!(import(&mut db, &path, |_| {}).unwrap().0.id, id);
        let data = "alpha\n".repeat(65_000);
        fs::write(&path, &data).unwrap();
        let mut changed = false;
        let result = import(&mut db, &path, |p| {
            if p >= 60 && !changed {
                changed = true;
                fs::write(&path, "bravo\n".repeat(65_000)).unwrap();
            }
        });
        assert!(matches!(
            result,
            Err(Error::Format(vm_format::FormatError::TxtChanged))
        ));
        assert_eq!(database::list_books(&db, 0).unwrap().0.len(), 1);
        assert!(!db
            .prepare("SELECT 1 FROM packed_txt")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    #[ignore = "set VELMIRA_LARGE_TXT to a UTF-8 text without headings; prints only counts"]
    fn large_txt_round_trip() {
        let path = std::path::PathBuf::from(std::env::var_os("VELMIRA_LARGE_TXT").unwrap());
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("test.db");
        if std::env::var_os("VELMIRA_TEST_LEGACY_PAGES").is_some() {
            Connection::open(&library)
                .unwrap()
                .execute_batch("PRAGMA page_size=4096; VACUUM;")
                .unwrap();
        }
        let mut db = database::open(&library).unwrap();
        let start = Instant::now();
        let (book, duplicate) = import(&mut db, &path, |_| {}).unwrap();
        assert!(!duplicate);
        eprintln!(
            "import_ms={} chapters={}",
            start.elapsed().as_millis(),
            book.chapter_count
        );
        let mut lines = BufReader::new(fs::File::open(&path).unwrap())
            .lines()
            .map(|l| l.unwrap())
            .filter(|l| !l.trim().is_empty());
        let mut count = 0;
        let mut last = Loc::default();
        let mut needle = String::new();
        for chapter in 0..book.chapter_count {
            let body = database::chapter(&db, &book.id, chapter).unwrap();
            for (para, line) in body.paragraphs.iter().enumerate() {
                assert!(
                    lines.next().is_some_and(|l| l.trim() == line),
                    "line mismatch at {count}"
                );
                if line.chars().count() >= 14 {
                    needle = line.chars().skip(1).take(13).collect();
                    last = Loc {
                        chapter,
                        para: para as u32,
                        off: 1,
                    };
                }
                count += 1;
            }
        }
        assert!(lines.next().is_none());
        assert!(!needle.is_empty());
        let timed = Instant::now();
        let hits = database::search(&db, &book.id, None, &needle, 200).unwrap();
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|h| h.excerpt.contains(&needle)));
        let tail_hits = database::search(&db, &book.id, Some(last.chapter), &needle, 200).unwrap();
        assert!(tail_hits.iter().any(|h| h.loc == last));
        let absent =
            database::search(&db, &book.id, None, "VELMIRA_ABSENT_099846_流星", 1).unwrap();
        assert!(absent.is_empty());
        eprintln!(
            "paragraphs={count} search_ms={}",
            timed.elapsed().as_millis()
        );
        database::save_progress(&db, &book.id, &last).unwrap();
        reading_marks::add_bookmark(&mut db, &book.id, last, None).unwrap();
        drop(db);
        eprintln!("library_bytes={}", library.metadata().unwrap().len());
        let mut db = database::open(&library).unwrap();
        assert_eq!(
            database::summary(&db, &book.id).unwrap().progress,
            Some(last)
        );
        assert_eq!(
            reading_marks::list_bookmarks(&db, &book.id, 0).unwrap().0[0].loc,
            last
        );
        let (restored, duplicate) = import(&mut db, &path, |_| {}).unwrap();
        assert!(duplicate);
        assert_eq!(restored.progress, Some(last));
        eprintln!("full_check_ms={}", start.elapsed().as_millis());
    }
}

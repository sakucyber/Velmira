//! Disposable, content-addressed search accelerators for compressed novels.
//! A block is committed atomically. A missing, truncated or unreadable block
//! simply means the reader must check all of its chapters against the source.
use crate::{Error, Result};
use rusqlite::{params, Connection, OpenFlags};
use std::{path::PathBuf, time::Duration};

const GROUP: u32 = 32;
const FILTER: usize = 4096;
const BLOCK: usize = GROUP as usize * FILTER;
const CREATE: &str = "
    CREATE TABLE IF NOT EXISTS filters (
        book TEXT NOT NULL,
        start INTEGER NOT NULL,
        count INTEGER NOT NULL,
        checksum BLOB NOT NULL,
        data BLOB NOT NULL,
        PRIMARY KEY (book,start)
    ) WITHOUT ROWID, STRICT;
";
const SELECT: &str =
    "SELECT count,checksum,data FROM filters WHERE book=?1 AND start=?2 AND length(data)<=?3";

fn cache_path(db: &Connection) -> Option<PathBuf> {
    let path = db.path().filter(|s| !s.is_empty())?;
    Some(PathBuf::from(format!("{path}.search-v1")))
}

fn open(source: &Connection, create: bool) -> Option<Connection> {
    let path = cache_path(source)?;
    let flags = if create {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    };
    let db = Connection::open_with_flags(path, flags).ok()?;
    db.busy_timeout(Duration::ZERO).ok()?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA cache_size=-512; PRAGMA mmap_size=0;")
        .ok()?;
    if create {
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")
            .ok()?;
        db.execute_batch(CREATE).ok()?;
    }
    Some(db)
}

// Consecutive Unicode scalars preserve two-character CJK searches. Lowercase
// expansions (İ) and both sigma forms must pass the same filter regardless of
// whether the eventual exact match uses the source or its folded spelling.
fn pairs(text: &str, mut emit: impl FnMut(usize, u8)) {
    let mut prev = None::<u64>;
    for c in text.chars() {
        for lower in c.to_lowercase() {
            let code = if lower == 'ς' { 'σ' } else { lower } as u64;
            if let Some(last) = prev {
                let mut h = (last << 21) | code;
                h = (h ^ (h >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                h = (h ^ (h >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
                for bits in [h, h >> 32] {
                    emit((bits as usize >> 3) & (FILTER - 1), 1 << (bits & 7));
                }
            }
            prev = Some(code);
        }
    }
}

fn checksum(id: &str, start: u32, count: u32, data: &[u8]) -> blake3::Hash {
    let mut hash = blake3::Hasher::new();
    hash.update(id.as_bytes());
    hash.update(&start.to_le_bytes());
    hash.update(&count.to_le_bytes());
    hash.update(data);
    hash.finalize()
}

fn load(
    db: &Connection,
    id: &str,
    start: u32,
    block: &mut Vec<u8>,
    decoder: &mut zstd::bulk::Decompressor<'_>,
) -> bool {
    block.clear();
    let mut read = || -> Result<bool> {
        let mut stmt = db.prepare_cached(SELECT)?;
        let mut rows = stmt.query(params![id, start, BLOCK + 1024])?;
        let Some(row) = rows.next()? else {
            return Ok(false);
        };
        let count = row.get::<_, u32>(0)?;
        if !(1..=GROUP).contains(&count) {
            return Ok(false);
        }
        let check = row.get_ref(1)?.as_blob().ok();
        let Ok(data) = row.get_ref(2)?.as_blob() else {
            return Ok(false);
        };
        block.resize(count as usize * FILTER, 0);
        if decoder.decompress_to_buffer(data, &mut block[..])? != block.len() {
            return Ok(false);
        }
        Ok(check == Some(checksum(id, start, count, block).as_bytes().as_slice()))
    };
    if read().unwrap_or(false) {
        true
    } else {
        block.clear();
        false
    }
}

pub(super) struct Filter {
    db: Connection,
    decoder: zstd::bulk::Decompressor<'static>,
    bits: Vec<(usize, u8)>,
    block: Vec<u8>,
    loaded: Option<u32>,
}

impl Filter {
    pub fn for_query(source: &Connection, query: &str) -> Option<Self> {
        let db = open(source, false)?;
        let mut bits = Vec::new();
        pairs(query, |byte, mask| bits.push((byte, mask)));
        Some(Self {
            db,
            decoder: zstd::bulk::Decompressor::new().ok()?,
            bits,
            block: Vec::new(),
            loaded: None,
        })
    }

    pub fn possible(&mut self, id: &str, chapter: u32) -> bool {
        let start = chapter / GROUP * GROUP;
        if self.loaded != Some(start) {
            load(&self.db, id, start, &mut self.block, &mut self.decoder);
            self.loaded = Some(start);
        }
        let offset = (chapter - start) as usize * FILTER;
        self.block
            .get(offset..offset + FILTER)
            .is_none_or(|mask| self.bits.iter().all(|&(byte, bit)| mask[byte] & bit != 0))
    }
}

/// Called only on the read-only search worker. Each batch closes its source
/// cursor before persisting the index, allowing WAL checkpoints to progress.
pub(crate) fn warm(source: &Connection, id: &str, cancelled: impl Fn() -> bool) -> Result<()> {
    if !super::contains(source, id)? {
        return Ok(());
    }
    let count = source.query_row("SELECT chapter_count FROM book WHERE id=?1", [id], |r| {
        r.get::<_, u32>(0)
    })?;
    let Some(db) = open(source, true) else {
        return Ok(());
    };
    let mut decoder = zstd::bulk::Decompressor::new()?;
    let mut compressor = zstd::bulk::Compressor::new(1)?;
    let mut block = Vec::with_capacity(BLOCK);
    let mut text = Vec::new();
    let mut stmt=source.prepare_cached(
        "SELECT idx,byte_len,body FROM chapter WHERE book_id=?1 AND idx>=?2 AND idx<?3 ORDER BY idx"
    )?;
    let mut put = db.prepare_cached(
        "INSERT OR REPLACE INTO filters(book,start,count,checksum,data) VALUES (?1,?2,?3,?4,?5)",
    )?;
    for start in (0..count).step_by(GROUP as usize) {
        if cancelled() {
            break;
        }
        let end = start.saturating_add(GROUP).min(count);
        let size = end - start;
        if load(&db, id, start, &mut block, &mut decoder) && block.len() == size as usize * FILTER {
            continue;
        }
        block.clear();
        let mut rows = stmt.query(params![id, start, end])?;
        while let Some(row) = rows.next()? {
            if cancelled() {
                return Ok(());
            }
            let chapter = row.get::<_, u32>(0)?;
            if chapter - start != (block.len() / FILTER) as u32 {
                return Err(Error::Invalid("non-contiguous chapters".into()));
            }
            let data = row
                .get_ref(2)?
                .as_blob()
                .map_err(|e| Error::Invalid(e.to_string()))?;
            let body = super::unpack(&mut decoder, data, row.get(1)?, &mut text)?;
            let offset = block.len();
            block.resize(offset + FILTER, 0);
            pairs(body, |byte, mask| block[offset + byte] |= mask);
        }
        drop(rows);
        if block.len() == size as usize * FILTER && !cancelled() {
            let check = checksum(id, start, size, &block);
            let data = compressor.compress(&block)?;
            put.execute(params![id, start, size, check.as_bytes().as_slice(), data])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database;
    use std::{cell::Cell, fs, time::Instant};

    #[test]
    fn missing_interrupted_and_corrupted_filters_preserve_exact_results() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("islands.txt");
        let library = dir.path().join("lib.db");
        let mut db = database::open(&library).unwrap();
        fs::write(
            &path,
            format!(
                "清晨😀Station\n港口İAB\nΑΣ\n{}天尽头\n",
                "海潮散去\n".repeat(60_010)
            ),
        )
        .unwrap();
        let (book, _) = crate::packed::import(&mut db, &path, |_| {}).unwrap();
        let id = &book.id;
        assert!(book.chapter_count > GROUP);
        let queries = [
            "station",
            "😀Station",
            "港口",
            "i\u{307}ab",
            "ας",
            "ΑΣ",
            "尽头",
            "海潮",
            "此地无船",
        ];
        let baseline = queries.map(|term| database::search(&db, id, None, term, 5).unwrap());
        assert_eq!(baseline[7].len(), 5);
        assert!(baseline[0..7].iter().all(|hits| hits.len() == 1));
        assert!(baseline[8].is_empty());
        let check = |db: &Connection| {
            for (term, expected) in queries.iter().zip(&baseline) {
                let result = database::search(db, id, None, term, 5).unwrap();
                assert_eq!(&result, expected);
            }
        };
        let cache = cache_path(&db).unwrap();
        assert!(!cache.exists());
        let calls = Cell::new(0);
        warm(&db, id, || {
            calls.set(calls.get() + 1);
            calls.get() > GROUP + 4
        })
        .unwrap();
        assert_eq!(calls.get(), GROUP + 5);
        let count = || {
            Connection::open(&cache)
                .unwrap()
                .query_row("SELECT COUNT(*) FROM filters", [], |r| r.get::<_, u32>(0))
                .unwrap()
        };
        assert_eq!(count(), 1);
        check(&db);
        warm(&db, id, || false).unwrap();
        assert_eq!(count(), book.chapter_count.div_ceil(GROUP));
        drop(db);
        fs::remove_file(path).unwrap();
        let db = database::open(&library).unwrap();
        check(&db);
        let mut filter = Filter::for_query(&db, "尽头").unwrap();
        assert!(!filter.possible(id, 0));
        assert!(filter.possible(id, book.chapter_count - 1));
        drop(filter);
        let bad = Connection::open(&cache).unwrap();
        let zero = zstd::bulk::compress(&vec![0; BLOCK], 1).unwrap();
        bad.execute("UPDATE filters SET data=?1 WHERE start=0", [zero])
            .unwrap();
        bad.execute("DELETE FROM filters WHERE start>0", [])
            .unwrap();
        drop(bad);
        check(&db);
        warm(&db, id, || false).unwrap();
        check(&db);
        fs::write(&cache, b"broken sidecar").unwrap();
        check(&db);
    }

    #[test]
    #[ignore = "set VELMIRA_LARGE_TXT to a local UTF-8 novel. Outputs only counts and timings"]
    fn benchmark_packed_search() {
        let path = PathBuf::from(std::env::var_os("VELMIRA_LARGE_TXT").unwrap());
        let dir = tempfile::tempdir().unwrap();
        let mut db = database::open(&dir.path().join("search.db")).unwrap();
        let (book, _) = crate::packed::import(&mut db, &path, |_| {}).unwrap();
        let id = &book.id;
        let chapter = database::chapter(&db, id, book.chapter_count - 1).unwrap();
        let needle: String = chapter
            .paragraphs
            .iter()
            .rev()
            .max_by_key(|s| s.chars().count())
            .unwrap()
            .chars()
            .skip(1)
            .take(13)
            .collect();
        let short: String = needle.chars().take(2).collect();
        let queries = ["VELMIRA_ABSENT_099846_流星", &needle, &short];
        let baseline = queries.map(|q| {
            let t = Instant::now();
            let hits = database::search(&db, id, None, q, 200).unwrap();
            eprintln!("cold_ms={} hits={}", t.elapsed().as_millis(), hits.len());
            hits
        });
        let start = Instant::now();
        warm(&db, id, || false).unwrap();
        eprintln!(
            "build_ms={} bytes={} chapters={}",
            start.elapsed().as_millis(),
            cache_path(&db).unwrap().metadata().unwrap().len(),
            book.chapter_count
        );
        for (q, expected) in queries.iter().zip(&baseline) {
            let t = Instant::now();
            let hits = database::search(&db, id, None, q, 200).unwrap();
            eprintln!("indexed_ms={} hits={}", t.elapsed().as_millis(), hits.len());
            assert!(hits == *expected);
        }
        let t = Instant::now();
        warm(&db, id, || false).unwrap();
        eprintln!("reuse_ms={}", t.elapsed().as_millis());
    }
}

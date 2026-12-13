//! Two passes for large, automatically numbered TXT. The first determines
//! chapter boundaries. The second checks the digest and pipelines compression
//! with hashing. Nothing is visible until the library transaction commits.
use super::*;
use crossbeam_channel::bounded;
use std::{
    io::{Read, Seek, Write},
    thread,
};

const MEMORY_STAGE: usize = 32 * 1024 * 1024;

// Keep only bounded compressed data pending the final book id. Oversized
// jobs spill seamlessly to an anonymous file, independent of input size.
#[derive(Default)]
struct Stage {
    data: Vec<u8>,
    spill: Option<std::fs::File>,
    directory: Option<std::path::PathBuf>,
}
impl Stage {
    fn push(&mut self, raw: u32, data: &[u8]) -> Result<()> {
        self.push_with_limit(raw, data, MEMORY_STAGE)
    }
    fn push_with_limit(&mut self, raw: u32, data: &[u8], limit: usize) -> Result<()> {
        if self.spill.is_none() && self.data.len() + data.len() + 8 > limit {
            // Android apps may not have access to the global temp directory.
            // The library directory is writable and private to the application.
            let mut file = match &self.directory {
                Some(dir) => tempfile::tempfile_in(dir)?,
                None => tempfile::tempfile()?,
            };
            file.write_all(&self.data)?;
            self.data = Vec::new();
            self.spill = Some(file);
        }
        if self.spill.is_none() && self.data.capacity() < self.data.len() + 8 + data.len() {
            self.data
                .try_reserve_exact((limit - self.data.len()).min(2 * 1024 * 1024))
                .map_err(std::io::Error::other)?;
        }
        let out: &mut dyn Write = if let Some(file) = self.spill.as_mut() {
            file
        } else {
            &mut self.data
        };
        out.write_all(&raw.to_le_bytes())?;
        out.write_all(&(data.len() as u32).to_le_bytes())?;
        out.write_all(data)?;
        Ok(())
    }
    fn store(
        &mut self,
        db: &Connection,
        id: &str,
        count: u32,
        mut progress: impl FnMut(u8),
    ) -> Result<()> {
        let mut bytes = self.data.as_slice();
        let mut buf;
        let input: &mut dyn Read = if let Some(file) = self.spill.as_mut() {
            file.rewind()?;
            buf = std::io::BufReader::with_capacity(256 * 1024, file);
            &mut buf
        } else {
            &mut bytes
        };
        let mut stmt = db.prepare_cached(
            "INSERT INTO chapter(book_id, idx, title, byte_len, body) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        let mut data = Vec::new();
        for idx in 0..count {
            let mut header = [0; 8];
            input.read_exact(&mut header)?;
            let raw = u32::from_le_bytes(header[..4].try_into().unwrap());
            let n = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
            if n > 256 * 1024 {
                return Err(Error::Invalid("invalid staged chapter length".into()));
            }
            data.resize(n, 0);
            input.read_exact(&mut data)?;
            stmt.execute(params![id, idx, part_title(idx), raw, &data])?;
            if idx.is_multiple_of(128) {
                progress(80 + (u64::from(idx) * 19 / u64::from(count)) as u8);
            }
        }
        Ok(())
    }
}
fn part_title(index: u32) -> String {
    format!("第{}部分", index + 1)
}

fn hash_part(buf: &mut Vec<u8>, idx: u32, body: &str, paragraphs: usize) {
    let title = part_title(idx);
    buf.extend_from_slice(&(title.len() as u64).to_le_bytes());
    buf.extend_from_slice(title.as_bytes());
    buf.extend_from_slice(&(paragraphs as u64).to_le_bytes());
    for line in body.split('\n') {
        buf.extend_from_slice(&(line.len() as u64).to_le_bytes());
        buf.extend_from_slice(line.as_bytes());
    }
}

fn prepare(
    source: &mut TxtReader,
    directory: Option<std::path::PathBuf>,
    count: u32,
    mut progress: impl FnMut(u8),
) -> Result<(String, Stage)> {
    let mut hash = database::text_hash(source.title(), u64::from(count), BookFormat::Txt);
    let parallelism = thread::available_parallelism().map_or(2, usize::from);
    let workers = parallelism.saturating_sub(2).clamp(1, 6);
    thread::scope(|scope| {
        let (tx, rx) = bounded::<(String, usize)>(12);
        let mut tasks = Vec::new();
        let mut outputs = Vec::new();
        for _ in 0..workers {
            let (send, recv) = bounded::<String>(4);
            let (done, drain) = bounded(4);
            tasks.push(send);
            outputs.push(drain);
            thread::Builder::new()
                .name("velmira-compress".into())
                .spawn_scoped(scope, move || {
                    let mut compressor = zstd::bulk::Compressor::new(1);
                    for body in recv {
                        let result = match &mut compressor {
                            Ok(c) => c.compress(body.as_bytes()).map(|b| (body.len() as u32, b)),
                            Err(e) => Err(std::io::Error::from(e.kind())),
                        };
                        if done.send(result).is_err() {
                            break;
                        }
                    }
                })?;
        }
        let collector = thread::Builder::new()
            .name("velmira-chunks".into())
            .spawn_scoped(scope, move || {
                let mut stage = Stage {
                    directory,
                    ..Stage::default()
                };
                for index in 0..count {
                    let (raw, data) = outputs[index as usize % workers]
                        .recv()
                        .map_err(|_| Error::Unavailable)??;
                    stage.push(raw, &data)?;
                }
                Ok::<_, Error>(stage)
            })?;
        let hasher = thread::Builder::new()
            .name("velmira-book-id".into())
            .spawn_scoped(scope, move || {
                let mut buffer = Vec::with_capacity(256 * 1024);
                for (n, (body, paragraphs)) in rx.into_iter().enumerate() {
                    hash_part(&mut buffer, n as u32, &body, paragraphs);
                    tasks[n % workers]
                        .send(body)
                        .map_err(|_| Error::Unavailable)?;
                    if buffer.len() >= 192 * 1024 {
                        hash.update(&buffer);
                        buffer.clear();
                    }
                }
                hash.update(&buffer);
                Ok::<_, Error>(hash.finalize().to_hex().to_string())
            })?;
        let pass = source.numbered_bodies(
            |p| progress(20 + (u16::from(p) * 3 / 5) as u8),
            |body, n| tx.send((body, n)).map_err(|_| Error::Unavailable),
        );
        drop(tx);
        let id = hasher.join().map_err(|_| Error::Unavailable)?;
        let stage = collector.join().map_err(|_| Error::Unavailable)?;
        if matches!(pass, Err(Error::Unavailable)) {
            return Err(stage.err().unwrap_or(Error::Unavailable));
        }
        pass?;
        Ok((id?, stage?))
    })
}

pub(super) fn insert(
    db: &mut Connection,
    mut source: TxtReader,
    count: u32,
    mut progress: impl FnMut(u8),
) -> Result<(BookSummary, bool)> {
    let directory = db
        .path()
        .and_then(|p| Path::new(p).parent())
        .map(Path::to_owned);
    let (id, mut stage) = prepare(&mut source, directory, count, &mut progress)?;
    // The WAL commit makes every chapter available atomically. Run the
    // expensive copy back to the main database on idle, off the import path.
    let previous: u32 = db.pragma_query_value(None, "wal_autocheckpoint", |r| r.get(0))?;
    db.pragma_update(None, "wal_autocheckpoint", 0)?;
    let result = commit(db, &source, count, &id, &mut stage, &mut progress);
    db.pragma_update(None, "wal_autocheckpoint", previous)?;
    result
}

fn commit(
    db: &mut Connection,
    source: &TxtReader,
    count: u32,
    id: &str,
    stage: &mut Stage,
    mut progress: impl FnMut(u8),
) -> Result<(BookSummary, bool)> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let inserted = tx.execute(
        "INSERT INTO book(id,title,format,encoding,chapter_count,author)
         VALUES (?1,?2,'txt',?3,?4,?5) ON CONFLICT(id) DO NOTHING",
        params![
            id,
            source.title(),
            database::encoding_name(source.encoding()),
            count,
            source.author()
        ],
    )? != 0;
    if inserted {
        tx.execute("INSERT INTO packed_txt(book_id) VALUES (?1)", [id])?;
        tx.execute(
            "INSERT OR REPLACE INTO meta(key,value) VALUES ('numbered:' || ?1,'1')",
            [id],
        )?;
        stage.store(&tx, id, count, &mut progress)?;
    } else {
        database::restore_reimport(&tx, id)?;
    }
    let summary = database::summary(&tx, id)?;
    tx.commit()?;
    Ok((summary, !inserted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipelined_hash_preserves_the_existing_identity() {
        let mut expected = database::text_hash("旧书", 12, BookFormat::Txt);
        let mut actual = expected.clone();
        let mut buffer = Vec::new();
        for index in 0..12 {
            let body = format!("风雨🪷\nchapter {index}\n𠀀e\u{301}");
            let paragraphs: Vec<_> = body.split('\n').map(str::to_owned).collect();
            hash_part(&mut buffer, index, &body, paragraphs.len());
            database::hash_chapter(
                &mut expected,
                &vm_core::ImportedChapter {
                    title: format!("第{}部分", index + 1),
                    paragraphs,
                },
            );
        }
        actual.update(&buffer);
        assert_eq!(expected.finalize(), actual.finalize());
    }

    #[test]
    fn spill_keeps_prefix_order_and_last_chunk_in_an_existing_library() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("old.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA page_size=4096; VACUUM;")
            .unwrap();
        let db = database::open(&path).unwrap();
        let size: u32 = db
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        assert_eq!(size, 4096);
        let id = "f".repeat(64);
        db.execute(
            "INSERT INTO book(id,title,format,encoding,chapter_count,author)
                     VALUES (?1,'旧书','txt','utf-8',3,'')",
            [&id],
        )
        .unwrap();
        db.execute("INSERT INTO packed_txt(book_id) VALUES (?1)", [&id])
            .unwrap();
        let mut stage = Stage {
            directory: Some(tmp.path().to_owned()),
            ..Stage::default()
        };
        let parts = ["起\n中", "云起时，天晴了。", "末尾🌙"];
        for (idx, body) in parts.iter().enumerate() {
            let data = zstd::bulk::compress(body.as_bytes(), 1).unwrap();
            stage.push_with_limit(body.len() as u32, &data, 32).unwrap();
            assert_eq!(stage.spill.is_some(), idx > 0);
        }
        assert!(stage.data.is_empty());
        stage.store(&db, &id, 3, |_| {}).unwrap();
        drop(db);
        let db = database::open(&path).unwrap();
        for (i, part) in parts.into_iter().enumerate() {
            let chapter = database::chapter(&db, &id, i as u32).unwrap();
            assert_eq!(chapter.paragraphs.join("\n"), part);
        }
    }
}

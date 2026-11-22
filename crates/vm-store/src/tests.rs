use std::{fs, io::Write, time::Duration};

use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};
use vm_core::{BookFormat, ImportedChapter, ImportedText, Loc, TxtEncoding};

use crate::{database, legacy, reading_marks, AnnotationColor, Command, Error, Event, Store};
use crate::{CoverSize, ShelfFilter, ShelfSort, ShelfStatus};

fn sample() -> ImportedText {
    ImportedText {
        title: "测试小说".into(),
        encoding: TxtEncoding::Utf8,
        chapters: vec![
            ImportedChapter {
                title: "第一章".into(),
                paragraphs: vec!["月🌕照在山河上".into(), "Literal * and \"quotes\".".into()],
            },
            ImportedChapter {
                title: "第二章".into(),
                paragraphs: Vec::new(),
            },
        ],
    }
}

#[test]
fn synchronization_progress_uses_read_time_and_orders_local_clock_adjustments() {
    use vm_sync::{Change, DeviceId};

    use crate::Replication;

    let older_dir = tempfile::tempdir().unwrap();
    let newer_dir = tempfile::tempdir().unwrap();
    let mut older_db = database::open(&older_dir.path().join("velmira.db")).unwrap();
    let mut newer_db = database::open(&newer_dir.path().join("velmira.db")).unwrap();
    let (book, _) = database::insert_text(&mut older_db, sample(), BookFormat::Txt, None).unwrap();
    database::insert_text(&mut newer_db, sample(), BookFormat::Txt, None).unwrap();
    let mut older = Replication::open(older_dir.path(), DeviceId([1; 16])).unwrap();
    let mut newer = Replication::open(newer_dir.path(), DeviceId([2; 16])).unwrap();
    let further = Loc {
        chapter: 0,
        para: 0,
        off: 4,
    };
    let closer = Loc { off: 2, ..further };
    let earlier = Loc { off: 1, ..further };
    reading_marks::add_bookmark(&mut older_db, &book.id, further, None).unwrap();
    older.snapshot().unwrap();

    let write_progress_at = |db: &Connection, loc: Loc, seconds: i64| {
        database::save_progress(db, &book.id, &loc).unwrap();
        db.execute(
            "UPDATE progress SET updated_at=?1 WHERE book_id=?2",
            params![seconds, book.id],
        )
        .unwrap();
    };
    write_progress_at(&older_db, further, 100);
    write_progress_at(&newer_db, closer, 500);
    let older_log = older.snapshot().unwrap();
    let newer_log = newer.snapshot().unwrap();
    let operations = |log: &vm_sync::OperationLog| log.operations().cloned().collect::<Vec<_>>();
    older.ingest(&operations(&newer_log)).unwrap();
    newer.ingest(&operations(&older_log)).unwrap();
    for db in [&older_db, &newer_db] {
        assert_eq!(
            database::summary(db, &book.id).unwrap().progress,
            Some(closer)
        );
    }

    write_progress_at(&newer_db, earlier, 499);
    let log = newer.snapshot().unwrap();
    assert_eq!(log.reading_state().progress.get(&book.id), Some(&earlier));
    let newer_progress: Vec<_> = log
        .operations()
        .filter(|op| op.id.device == DeviceId([2; 16]))
        .filter(|op| matches!(op.change, Change::Progress { .. }))
        .map(|op| op.clock)
        .collect();
    assert_eq!(newer_progress.len(), 2);
    assert_eq!(newer_progress[0].wall_ms, 500_000);
    assert_eq!(newer_progress[1].wall_ms, 500_000);
    assert!(newer_progress[0] < newer_progress[1]);
}

#[test]
fn synchronization_keeps_oversized_migrated_reading_marks_local() {
    use vm_sync::{Change, DeviceId, OpId, Operation};

    use crate::Replication;

    let profile = tempfile::tempdir().unwrap();
    let mut db = database::open(&profile.path().join("velmira.db")).unwrap();
    let (book, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    let loc = Loc {
        chapter: 0,
        para: 0,
        off: 1,
    };
    let annotation = reading_marks::add_annotation(
        &mut db,
        &book.id,
        loc,
        2,
        Some("Original"),
        AnnotationColor::Yellow,
    )
    .unwrap();
    let mut replication = Replication::open(profile.path(), DeviceId([1; 16])).unwrap();
    let log = replication.snapshot().unwrap();
    let original = log.operations().next().unwrap();
    let mut change = original.change.clone();
    if let Change::Annotation { parents, value, .. } = &mut change {
        parents.push(original.id);
        value.as_mut().unwrap().note = Some("Peer note".into());
    } else {
        panic!("expected an annotation operation");
    }
    let mut clock = original.clock;
    clock.tick(clock.wall_ms, None).unwrap();
    let long_label = "书".repeat(1024);
    let long_note = "字".repeat(16 * 1024);
    db.execute(
        "INSERT INTO bookmark(book_id,chapter,para,off,label) VALUES (?1,0,0,1,?2)",
        params![book.id, long_label],
    )
    .unwrap();
    db.execute(
        "UPDATE annotation SET note=?1 WHERE id=?2",
        params![long_note, annotation.id],
    )
    .unwrap();
    database::save_progress(&db, &book.id, &loc).unwrap();
    replication
        .ingest(&[Operation {
            id: OpId {
                device: DeviceId([2; 16]),
                sequence: 1,
            },
            clock,
            change,
        }])
        .unwrap();
    assert_eq!(
        reading_marks::list_bookmarks(&db, &book.id, 0).unwrap().0[0]
            .label
            .as_deref(),
        Some(long_label.as_str())
    );
    assert_eq!(
        reading_marks::list_annotations(&db, &book.id, 0).unwrap()[0]
            .note
            .as_deref(),
        Some(long_note.as_str())
    );
    assert_eq!(replication.snapshot().unwrap().len(), 3);

    db.execute("DELETE FROM annotation WHERE id=?1", [&annotation.id])
        .unwrap();
    reading_marks::delete_bookmark(&db, &book.id, loc).unwrap();
    let log = replication.snapshot().unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(
        reading_marks::list_annotations(&db, &book.id, 0).unwrap()[0]
            .note
            .as_deref(),
        Some("Peer note")
    );
}

#[test]
fn synchronization_keeps_bookmark_replacements_at_the_same_position() {
    use vm_sync::{BookmarkKey, DeviceId};

    use crate::Replication;

    let profile = tempfile::tempdir().unwrap();
    let mut db = database::open(&profile.path().join("velmira.db")).unwrap();
    let (book, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    let loc = Loc {
        chapter: 0,
        para: 0,
        off: 1,
    };
    reading_marks::add_bookmark(&mut db, &book.id, loc, Some("Imported")).unwrap();
    let mut replication = Replication::open(profile.path(), DeviceId([1; 16])).unwrap();
    replication.snapshot().unwrap();
    reading_marks::delete_bookmark(&db, &book.id, loc).unwrap();
    reading_marks::add_bookmark(&mut db, &book.id, loc, None).unwrap();

    let log = replication.snapshot().unwrap();
    assert_eq!(log.len(), 3);
    assert_eq!(
        log.reading_state()
            .bookmarks
            .get(&BookmarkKey { book: book.id, loc }),
        Some(&None)
    );
}

#[test]
fn worker_persists_book_and_unicode_reading_position() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile").join("velmira.db");
    let store = Store::spawn(path.clone(), || {}).unwrap();
    let next = || store.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Ready));
    for duplicate in [false, true] {
        store.send(Command::InsertBook { book: sample() }).unwrap();
        assert!(
            matches!(next(), Event::BookInserted { duplicate: value, .. } if value == duplicate)
        );
    }
    store.send(Command::ListBooks { offset: 0 }).unwrap();
    let Event::Books {
        mut books,
        has_more: false,
        offset: 0,
    } = next()
    else {
        panic!("expected one shelf page");
    };
    assert_eq!(books.len(), 1);
    let book = books.pop().unwrap();
    let loc = Loc {
        chapter: 0,
        para: 0,
        off: 3,
    };
    store
        .send(Command::SaveProgress {
            book_id: book.id.clone(),
            loc,
        })
        .unwrap();
    assert!(matches!(next(), Event::ProgressSaved { loc: value, .. } if value == loc));
    drop(store);

    let reopened = Store::spawn(path, || {}).unwrap();
    let next = || {
        reopened
            .events()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
    };
    assert!(matches!(next(), Event::Ready));
    reopened
        .send(Command::OpenBook { book_id: book.id })
        .unwrap();
    let Event::BookOpened {
        book,
        toc,
        chapter_index,
        chapter,
    } = next()
    else {
        panic!("expected a chapter");
    };
    assert_eq!(book.progress, Some(loc));
    assert_eq!(chapter_index, 0);
    assert_eq!(toc, ["第一章", "第二章"]);
    assert_eq!(chapter.paragraphs, sample().chapters[0].paragraphs);
}

#[test]
fn wide_and_short_searches_use_scalar_positions_and_literal_quotes() {
    let mut db = database::open(std::path::Path::new(":memory:")).unwrap();
    let (book, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    assert_eq!(
        database::chapter(&db, &book.id, 1)
            .unwrap()
            .paragraphs
            .len(),
        0
    );
    assert_eq!(
        database::search(&db, &book.id, None, "在山河", 20).unwrap()[0]
            .loc
            .off,
        3
    );
    assert_eq!(
        database::search(&db, &book.id, None, "山河", 20).unwrap()[0]
            .loc
            .off,
        4
    );
    assert_eq!(
        database::search(&db, &book.id, Some(0), "🌕", 20).unwrap()[0]
            .loc
            .off,
        1
    );
    assert_eq!(
        database::search(&db, &book.id, None, r#""quotes""#, 20).unwrap()[0]
            .loc
            .para,
        1
    );
    assert_eq!(
        database::search(&db, &book.id, None, "LITERAL", 20).unwrap()[0]
            .loc
            .off,
        0
    );
    assert!(database::search(&db, &book.id, Some(1), "在山河", 20)
        .unwrap()
        .is_empty());
    assert!(database::search(&db, &book.id, None, "河", 20).is_err());
    db.execute("DELETE FROM book WHERE id = ?1", [&book.id])
        .unwrap();
    assert!(database::search(&db, &book.id, None, "山河", 20)
        .unwrap()
        .is_empty());
}

#[test]
fn imports_legacy_text_positions_once_without_writing_source() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("app.db");
    {
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE books(id, title, author, format, sha256, encoding, chapter_count, created_at);
             CREATE TABLE chapters(book_id, idx, title, paras_json);
             CREATE TABLE progress(book_id, chapter, para, offset, updated_at);
             CREATE TABLE bookmarks(id, book_id, chapter, para, offset, label, created_at);
             CREATE TABLE annotations(id, book_id, chapter, para, start_offset, end_offset, text, note, color, created_at, updated_at);
             INSERT INTO books VALUES ('a', '旧书', NULL, 'epub', 'hash-a', NULL, 1, 8);
             INSERT INTO books VALUES ('b', '旧漫画', NULL, 'cbz', 'hash-b', NULL, 3, 9);
             INSERT INTO progress VALUES ('a', 0, 0, 2, 10);
             INSERT INTO bookmarks VALUES ('mark', 'a', 0, 0, 1, '旧书签', 11);
             INSERT INTO bookmarks VALUES ('broken', 'a', 0, 5, 1, NULL, 12);
             INSERT INTO annotations VALUES ('note', 'a', 0, 0, 1, 2, '🌕', '笔记', 'yellow', 13, 14);"
        ).unwrap();
        old.execute(
            "INSERT INTO chapters VALUES ('a', 0, '第一章', ?1)",
            params![r#"["月🌕亮"]"#],
        )
        .unwrap();
    }
    let original = fs::read(&path).unwrap();
    let mut db = database::open(&temp.path().join("velmira.db")).unwrap();
    let blobs = temp.path().join("comic-blobs");
    let report = legacy::migrate(&mut db, &blobs, temp.path()).unwrap();
    assert_eq!(
        report,
        legacy::MigrationReport {
            books: 1,
            bookmarks: 1,
            annotations: 1,
            progress: 1,
            skipped_books: 1,
            skipped_positions: 1,
            pending_comics: 1,
            ..legacy::MigrationReport::default()
        }
    );
    let (books, _) = database::list_books(&db, 0).unwrap();
    assert_eq!(books[0].format, BookFormat::Epub);
    assert_eq!(books[0].progress.unwrap().off, 2);
    assert_eq!(
        database::chapter(&db, &books[0].id, 0).unwrap().paragraphs,
        ["月🌕亮"]
    );
    let repeated = legacy::migrate(&mut db, &blobs, &path).unwrap();
    assert_eq!(repeated.books, 0);
    assert_eq!(repeated.pending_comics, 1);
    assert_eq!(repeated.progress, 0);
    assert_eq!(fs::read(path).unwrap(), original);
}

#[test]
fn invalid_legacy_chapter_rolls_back_completed_inserts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("app.db");
    {
        let old = Connection::open(&path).unwrap();
        old.execute_batch(
            "CREATE TABLE books(id, title, author, format, sha256, encoding, chapter_count, created_at);
             CREATE TABLE chapters(book_id, idx, title, paras_json);
             INSERT INTO books VALUES ('a', 'first', NULL, 'txt', 'hash-a', 'utf-8', 1, 8);
             INSERT INTO books VALUES ('b', 'second', NULL, 'txt', 'hash-b', 'utf-8', 2, 8);"
        ).unwrap();
        old.execute(
            "INSERT INTO chapters VALUES ('a', 0, 'first', ?1)",
            params![r#"["paragraph"]"#],
        )
        .unwrap();
    }
    let mut db = database::open(&temp.path().join("velmira.db")).unwrap();
    assert!(legacy::migrate(&mut db, &temp.path().join("comic-blobs"), &path).is_err());
    assert!(database::list_books(&db, 0).unwrap().0.is_empty());
}

#[test]
fn android_library_migration_preserves_offline_reading_records() {
    let temp = tempfile::tempdir().unwrap();
    let backup = temp.path().join("android-backup");
    fs::create_dir_all(backup.join("databases")).unwrap();
    let source = backup.join("databases/velmira-local-reader.db");
    let old = Connection::open(&source).unwrap();
    old.execute_batch(
        "CREATE TABLE books(id TEXT PRIMARY KEY, sha TEXT UNIQUE, json TEXT NOT NULL, archived INTEGER);
         CREATE TABLE chapters(book TEXT, idx INTEGER, json TEXT NOT NULL, PRIMARY KEY(book, idx));
         CREATE TABLE records(kind TEXT, id TEXT, book TEXT, json TEXT NOT NULL, PRIMARY KEY(kind, id));",
    )
    .unwrap();
    for (id, format, archive) in [
        ("b_text", "txt", None),
        ("b_epub", "epub", Some(50)),
        ("b_comic", "cbz", None),
    ] {
        let book = serde_json::json!({
            "id": id, "format": format, "title": id, "author": "作者",
            "created_at": 20, "encoding": "UTF-8", "chapter_count": 1,
        });
        let chapter = serde_json::json!({
            "book_id": id, "idx": 0, "title": "第一章", "chars": 3,
            "paragraphs": ["月🌕亮"], "illustrations": [],
        });
        old.execute(
            "INSERT INTO books VALUES (?1, ?2, ?3, ?4)",
            params![
                id,
                format!("{:x}", Sha256::digest(id)),
                book.to_string(),
                archive
            ],
        )
        .unwrap();
        if format != "cbz" {
            old.execute(
                "INSERT INTO chapters VALUES (?1, 0, ?2)",
                params![id, chapter.to_string()],
            )
            .unwrap();
        }
    }
    let records = [
        (
            "progress",
            "b_text",
            r#"{"chapter":0,"para":0,"offset":2,"updated_at":34,"percent":0.5}"#,
        ),
        (
            "bookmark",
            "bm_good",
            r#"{"chapter":0,"para":0,"offset":1,"label":"书签","created_at":30}"#,
        ),
        (
            "bookmark",
            "bm_bad",
            r#"{"chapter":0,"para":1,"offset":1,"created_at":30}"#,
        ),
        (
            "annotation",
            "an_good",
            r#"{"chapter":0,"para":0,"start_offset":1,"end_offset":2,"text":"🌕","note":"阅读笔记","color":"blue","created_at":31,"updated_at":32}"#,
        ),
        (
            "annotation",
            "an_bad",
            r#"{"chapter":0,"para":0,"start_offset":1,"end_offset":2,"text":"月","color":"blue","created_at":31,"updated_at":32}"#,
        ),
    ];
    for (kind, id, json) in records {
        old.execute(
            "INSERT INTO records VALUES (?1, ?2, 'b_text', ?3)",
            params![kind, id, json],
        )
        .unwrap();
    }
    drop(old);
    let original = fs::read(&source).unwrap();
    let mut db = database::open(&temp.path().join("velmira.db")).unwrap();
    let blobs = temp.path().join("comic-blobs");
    let report = legacy::migrate(&mut db, &blobs, &backup).unwrap();
    assert_eq!(
        report,
        legacy::MigrationReport {
            books: 2,
            progress: 1,
            bookmarks: 1,
            annotations: 1,
            skipped_books: 1,
            skipped_positions: 2,
            pending_comics: 1,
            ..legacy::MigrationReport::default()
        }
    );
    let (active, _) = database::list_books(&db, 0).unwrap();
    assert_eq!(active.len(), 1);
    let text = &active[0];
    assert_eq!(text.title, "b_text");
    assert_eq!(text.progress.unwrap().off, 2);
    assert_eq!(
        reading_marks::list_bookmarks(&db, &text.id, 0).unwrap().0[0]
            .label
            .as_deref(),
        Some("书签")
    );
    assert_eq!(
        reading_marks::list_annotations(&db, &text.id, 0).unwrap()[0].text,
        "🌕"
    );
    let filter = ShelfFilter {
        status: ShelfStatus::Removed,
        ..ShelfFilter::default()
    };
    let (removed, _) = database::list_shelf(&db, 0, &filter).unwrap();
    assert_eq!(removed.len(), 1);
    assert_eq!(removed[0].format, BookFormat::Epub);
    assert_eq!(
        database::chapter(&db, &removed[0].id, 0)
            .unwrap()
            .paragraphs,
        ["月🌕亮"]
    );
    assert!(
        legacy::migrate(&mut db, &blobs, &source)
            .unwrap()
            .pending_comics
            == 1
    );
    assert_eq!(fs::read(source).unwrap(), original);
}

#[test]
fn legacy_comic_migration_retries_missing_or_changed_archive_after_v1() {
    let temp = tempfile::tempdir().unwrap();
    let legacy_dir = temp.path().join("legacy");
    let exports = legacy_dir.join("exports");
    fs::create_dir_all(&exports).unwrap();
    let source = legacy_dir.join("app.db");
    let archive = exports.join("edition_sample.cbz");
    let bytes = include_bytes!("../../../samples/demo-comic.cbz");
    let mut expected =
        vm_format::CbzReader::new(std::io::Cursor::new(bytes), "sample.cbz").unwrap();
    let digest = format!("{:x}", Sha256::digest(bytes));
    let old = Connection::open(&source).unwrap();
    old.execute_batch(
        "CREATE TABLE books(id, title, author, format, sha256, encoding, chapter_count, created_at, file_path);
         CREATE TABLE chapters(book_id, idx, title, paras_json);
         CREATE TABLE library_state(book_id);
         CREATE TABLE progress(book_id, chapter, para, offset, updated_at);
         INSERT INTO books VALUES ('txt_a','Original',NULL,'txt','legacy-text','utf-8',1,22,NULL);
         INSERT INTO chapters VALUES ('txt_a',0,'First','[\"Text\"]');
         INSERT INTO library_state VALUES ('comic_a');
         INSERT INTO progress VALUES ('comic_a',1,0,0,30);",
    )
    .unwrap();
    old.execute(
        "INSERT INTO books VALUES ('comic_a','Old comic','Old author','cbz',?1,NULL,?2,14,?3)",
        params![
            digest,
            expected.pages().len(),
            r"Q:\\CopiedBooks\\exports\\edition_sample.cbz"
        ],
    )
    .unwrap();
    drop(old);
    let original = fs::read(&source).unwrap();
    let mut db = database::open(&temp.path().join("velmira.db")).unwrap();
    let blobs = temp.path().join("comic-blobs");
    let source_key = fs::canonicalize(&source).unwrap();
    let source_key = source_key.to_str().unwrap();
    // Simulate a native book already linked by the earlier text-only migrator.
    let (text, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    db.execute(
        "INSERT INTO legacy_book VALUES (?1, 'txt_a', ?2)",
        params![source_key, text.id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO meta VALUES (?1, '1')",
        [format!("migrated_from:v1-text:{source_key}")],
    )
    .unwrap();

    for wrong_archive in [None, Some(b"modified contents".as_slice())] {
        if let Some(contents) = wrong_archive {
            fs::write(&archive, contents).unwrap();
        }
        let report = legacy::migrate(&mut db, &blobs, &source).unwrap();
        assert_eq!(report.pending_comics, 1);
        assert_eq!(report.books, 0);
        assert_eq!(
            database::list_books(&db, 0).unwrap().0.as_slice(),
            std::slice::from_ref(&text)
        );
    }

    fs::write(&archive, bytes).unwrap();
    let report = legacy::migrate(&mut db, &blobs, &legacy_dir).unwrap();
    assert_eq!(report.books, 1);
    assert_eq!(report.progress, 1);
    assert_eq!(report.pending_comics, 0);
    assert!(
        legacy::migrate(&mut db, &blobs, &source)
            .unwrap()
            .already_migrated
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read(&archive).unwrap(), bytes);

    let (removed, _) = database::list_shelf(
        &db,
        0,
        &ShelfFilter {
            status: ShelfStatus::Removed,
            ..ShelfFilter::default()
        },
    )
    .unwrap();
    assert_eq!(removed.len(), 1);
    let book = &removed[0];
    assert_eq!(book.title, "Old comic");
    assert_eq!(
        book.progress,
        Some(Loc {
            chapter: 1,
            para: 0,
            off: 0
        })
    );
    let metadata = db
        .query_row(
            "SELECT author, added_at FROM book WHERE id = ?1",
            [&book.id],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
        )
        .unwrap();
    assert_eq!(metadata, ("Old author".into(), 14));
    fs::remove_file(&archive).unwrap();
    let page = crate::comics::ComicReader::default()
        .read_page(&db, &blobs, &book.id, 1)
        .unwrap();
    assert_eq!(page.bytes, expected.read_page(1).unwrap());
    assert!(crate::covers::exists(&db, &book.id).unwrap());
}

#[test]
fn native_marks_use_unicode_locations_and_revision_checks() {
    let mut db = database::open(std::path::Path::new(":memory:")).unwrap();
    let (book, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    let loc = Loc {
        chapter: 0,
        para: 0,
        off: 1,
    };
    let original = reading_marks::add_bookmark(&mut db, &book.id, loc, Some("bookmark")).unwrap();
    let repeated = reading_marks::add_bookmark(&mut db, &book.id, loc, None).unwrap();
    assert_eq!(repeated, original);
    assert_eq!(
        reading_marks::list_bookmarks(&db, &book.id, 0).unwrap().0,
        [original]
    );
    let second =
        reading_marks::add_bookmark(&mut db, &book.id, Loc { off: 2, ..loc }, None).unwrap();
    reading_marks::delete_bookmark(&db, &book.id, loc).unwrap();
    assert_eq!(
        reading_marks::list_bookmarks(&db, &book.id, 0).unwrap().0,
        [second]
    );

    let original = reading_marks::add_annotation(
        &mut db,
        &book.id,
        loc,
        2,
        Some("original note"),
        AnnotationColor::Yellow,
    )
    .unwrap();
    assert_eq!(original.text, "🌕");
    assert_eq!(original.revision, 1);
    assert!(reading_marks::add_annotation(
        &mut db,
        &book.id,
        loc,
        32,
        None,
        AnnotationColor::Yellow
    )
    .is_err());
    let updated = reading_marks::update_annotation(
        &db,
        &book.id,
        &original.id,
        original.revision,
        None,
        AnnotationColor::Blue,
    )
    .unwrap();
    assert!(matches!(
        reading_marks::update_annotation(
            &db,
            &book.id,
            &original.id,
            original.revision,
            Some("stale"),
            AnnotationColor::Pink
        ),
        Err(Error::AnnotationConflict)
    ));
    assert!(matches!(
        reading_marks::delete_annotation(&db, &book.id, &original.id, original.revision),
        Err(Error::AnnotationConflict)
    ));
    assert_eq!(
        reading_marks::list_annotations(&db, &book.id, 0).unwrap(),
        std::slice::from_ref(&updated)
    );
    assert_eq!(
        reading_marks::delete_annotation(&db, &book.id, &updated.id, updated.revision).unwrap(),
        0
    );
    assert!(reading_marks::list_annotations(&db, &book.id, 0)
        .unwrap()
        .is_empty());
}

#[test]
fn import_formats_have_separate_book_identity() {
    let mut db = database::open(std::path::Path::new(":memory:")).unwrap();
    let (txt, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    let (epub, duplicate) = database::insert_text(
        &mut db,
        sample(),
        BookFormat::Epub,
        Some("EPUB author".into()),
    )
    .unwrap();
    assert_ne!(txt.id, epub.id);
    assert_eq!(epub.format, BookFormat::Epub);
    assert!(!duplicate);
    assert!(
        database::insert_text(&mut db, sample(), BookFormat::Epub, None)
            .unwrap()
            .1
    );
}

#[test]
fn comic_reopens_from_library_after_source_is_removed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("velmira.db");
    let source = temp.path().join("comic.cbz");
    fs::write(&source, include_bytes!("../../../samples/demo-comic.cbz")).unwrap();
    let store = Store::spawn(path.clone(), || {}).unwrap();
    let next = || store.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Ready));
    store
        .send(Command::ImportCbz {
            path: source.clone(),
        })
        .unwrap();
    let Event::BookInserted {
        book,
        duplicate: false,
    } = next()
    else {
        panic!("the sample comic must import");
    };
    assert_eq!(book.format, BookFormat::Cbz);
    assert!(book.chapter_count > 1);
    store
        .send(Command::ImportCbz {
            path: source.clone(),
        })
        .unwrap();
    assert!(matches!(
        next(),
        Event::BookInserted {
            duplicate: true,
            ..
        }
    ));
    fs::remove_file(source).unwrap();
    store
        .send(Command::ReadComicPage {
            book_id: book.id.clone(),
            page_index: 1,
        })
        .unwrap();
    let Event::ComicPageRead { page, .. } = next() else {
        panic!("expected comic page");
    };
    assert_eq!(page.index, 1);
    assert!(page.media_type.starts_with("image/") && !page.bytes.is_empty());
    store
        .send(Command::ReadComicPage {
            book_id: book.id.clone(),
            page_index: book.chapter_count,
        })
        .unwrap();
    assert!(matches!(
        next(),
        Event::Error {
            operation: "read_comic_page",
            ..
        }
    ));
    let last = Loc {
        chapter: 1,
        para: 0,
        off: 0,
    };
    store
        .send(Command::SaveProgress {
            book_id: book.id.clone(),
            loc: last,
        })
        .unwrap();
    assert!(matches!(next(), Event::ProgressSaved { loc, .. } if loc == last));
    drop(store);

    let reopened = Store::spawn(path, || {}).unwrap();
    let next = || {
        reopened
            .events()
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
    };
    assert!(matches!(next(), Event::Ready));
    reopened
        .send(Command::OpenBook { book_id: book.id })
        .unwrap();
    let Event::ComicOpened {
        book,
        page: restored,
    } = next()
    else {
        panic!("expected opened comic");
    };
    assert_eq!(book.progress, Some(last));
    assert_eq!(restored.index, page.index);
    assert_eq!(restored.bytes, page.bytes);
    assert_cover_dimensions(&reopened, &book.id, CoverSize::Shelf, (400, 600));
}

fn assert_cover_dimensions(store: &Store, book_id: &str, size: CoverSize, dimensions: (u32, u32)) {
    store
        .send(Command::ReadCover {
            book_id: book_id.to_owned(),
            size,
        })
        .unwrap();
    let Event::CoverRead {
        book_id: id,
        size: found_size,
        bytes: Some(webp),
    } = store.events().recv_timeout(Duration::from_secs(5)).unwrap()
    else {
        panic!("expected persisted cover");
    };
    assert_eq!(id, book_id);
    assert_eq!(size, found_size);
    assert_eq!(&webp[8..12], b"WEBP");
    let decoded = vm_media::decode_page(&webp, vm_media::MAX_OUTPUT_EDGE).unwrap();
    assert_eq!((decoded.width, decoded.height), dimensions);
}

#[test]
fn epub_import_skips_invalid_cover_then_stores_two_webp_sizes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    let epub = temp.path().join("book.epub");
    write_epub_with_cover(&epub);

    let store = Store::spawn(path.clone(), || {}).unwrap();
    let next = || store.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Ready));
    store
        .send(Command::ImportEpub { path: epub.clone() })
        .unwrap();
    let Event::BookInserted {
        book,
        duplicate: false,
    } = next()
    else {
        panic!("expected EPUB");
    };
    assert_eq!(book.format, BookFormat::Epub);
    let book_id = book.id;
    drop(store);
    fs::remove_file(epub).unwrap();

    let reopened = Store::spawn(path, || {}).unwrap();
    assert!(matches!(
        reopened
            .events()
            .recv_timeout(Duration::from_secs(5))
            .unwrap(),
        Event::Ready
    ));
    assert_cover_dimensions(&reopened, &book_id, CoverSize::Shelf, (400, 600));
    assert_cover_dimensions(&reopened, &book_id, CoverSize::Detail, (800, 1200));
}

fn write_epub_with_cover(epub: &std::path::Path) {
    let mut comic = vm_format::CbzReader::new(
        std::io::Cursor::new(include_bytes!("../../../samples/demo-comic.cbz")),
        "comic.cbz",
    )
    .unwrap();
    let image = comic.read_page(0).unwrap();
    {
        let mut zip = zip::ZipWriter::new(fs::File::create(epub).unwrap());
        let members: [(&str, &[u8]); 6] = [
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#),
            ("book.opf", br#"<package>
              <metadata><title>Cover test</title><creator>Author</creator><meta name="cover" content="bad"/></metadata>
              <manifest>
                <item id="bad" href="bad.png" media-type="image/png"/>
                <item id="good" href="cover.png" media-type="image/png" properties="cover-image"/>
                <item id="chapter" href="chapter.xhtml" media-type="application/xhtml+xml"/>
              </manifest><spine><itemref idref="chapter"/></spine></package>"#),
            ("chapter.xhtml", b"<html><body><h1>Chapter</h1><p>Content for reading.</p></body></html>"),
            ("bad.png", b"not an image"),
            ("cover.png", &image),
        ];
        for (member, bytes) in members {
            zip.start_file(member, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }
}

#[test]
fn legacy_epub_migration_recovers_cover_for_original_native_id() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("app.db");
    let books = temp.path().join("books");
    fs::create_dir(&books).unwrap();
    let epub = books.join("b_ebook.epub");
    write_epub_with_cover(&epub);
    let digest = format!("{:x}", Sha256::digest(fs::read(&epub).unwrap()));
    let old = Connection::open(&source).unwrap();
    old.execute_batch(
        "CREATE TABLE books(id, title, author, format, sha256, encoding, chapter_count, created_at, file_path);
         CREATE TABLE chapters(book_id, idx, title, paras_json);",
    )
    .unwrap();
    old.execute(
        "INSERT INTO books VALUES ('b_ebook','Old title',NULL,'epub',?1,NULL,1,21,'/previous/data/books/b_ebook.epub')",
        [&digest],
    )
    .unwrap();
    drop(old);

    let mut db = database::open(&temp.path().join("velmira.db")).unwrap();
    let (native, _) = database::insert_text(&mut db, sample(), BookFormat::Epub, None).unwrap();
    let source_key = fs::canonicalize(&source).unwrap();
    let source_key = source_key.to_str().unwrap();
    db.execute(
        "INSERT INTO legacy_book VALUES (?1,'b_ebook',?2)",
        params![source_key, native.id],
    )
    .unwrap();
    db.execute(
        "INSERT INTO meta VALUES (?1,'1')",
        [format!("migrated_from:v1-text:{source_key}")],
    )
    .unwrap();
    let blobs = temp.path().join("comic-blobs");
    let report = legacy::migrate(&mut db, &blobs, temp.path()).unwrap();
    assert_eq!(report.books, 0);
    assert_eq!(report.covers, 1);
    assert_eq!(database::summary(&db, &native.id).unwrap(), native);
    fs::remove_file(epub).unwrap();
    for size in [CoverSize::Shelf, CoverSize::Detail] {
        assert!(crate::covers::read(&db, &native.id, size)
            .unwrap()
            .is_some());
    }
    assert!(
        legacy::migrate(&mut db, &blobs, &source)
            .unwrap()
            .already_migrated
    );
}

#[test]
fn epub_illustrations_preserve_anchors_and_read_after_reimport() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("illustrated.epub");
    let mut sample = vm_format::CbzReader::new(
        std::io::Cursor::new(include_bytes!("../../../samples/demo-comic.cbz")),
        "sample.cbz",
    )
    .unwrap();
    let image = sample.read_page(0).unwrap();
    let mut zip = zip::ZipWriter::new(fs::File::create(&source).unwrap());
    let members: [(&str, &[u8]); 6] = [
        (
            "META-INF/container.xml",
            br#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            br#"<package><metadata><title>Illustrated</title></metadata>
          <manifest><item id="body" href="one.xhtml" media-type="application/xhtml+xml"/>
          <item id="picture" href="cover.png" media-type="image/png"/>
          <item id="copy" href="copy.png" media-type="image/png"/>
          <item id="bad" href="bad.png" media-type="image/png"/></manifest>
          <spine><itemref idref="body"/></spine></package>"#,
        ),
        (
            "one.xhtml",
            br#"<html><body><h1>Chapter</h1><img src="cover.png" alt="First"/><p>One.</p>
          <img src="bad.png" alt="Broken"/><img src="copy.png" alt="Second"/><p>Two.</p>
          <img src="cover.png" alt="Third"/></body></html>"#,
        ),
        ("cover.png", &image),
        ("copy.png", &image),
        ("bad.png", b"not an image"),
    ];
    for (member, bytes) in members {
        zip.start_file(member, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    zip.finish().unwrap();

    let path = temp.path().join("velmira.db");
    let mut db = database::open(&path).unwrap();
    let parsed = vm_format::read_epub(&source).unwrap();
    let (preview, _) =
        database::insert_text(&mut db, parsed.text, BookFormat::Epub, parsed.author).unwrap();
    assert!(crate::illustrations::list(&db, &preview.id, 0)
        .unwrap()
        .is_empty());
    let (book, duplicate) = crate::covers::import_epub(&mut db, &source).unwrap();
    assert!(duplicate);
    assert_eq!(book.id, preview.id);
    assert!(crate::covers::import_epub(&mut db, &source).unwrap().1);
    let blobs: i64 = db
        .query_row("SELECT count(*) FROM epub_image", [], |row| row.get(0))
        .unwrap();
    assert_eq!(blobs, 1);
    drop(db);
    fs::remove_file(source).unwrap();

    let store = Store::spawn(path, || {}).unwrap();
    let next = || store.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(next(), Event::Ready));
    store
        .send(Command::ListIllustrations {
            book_id: book.id.clone(),
            chapter: 0,
        })
        .unwrap();
    let Event::Illustrations {
        chapter,
        illustrations,
        ..
    } = next()
    else {
        panic!("expected EPUB illustration anchors");
    };
    assert_eq!(chapter, 0);
    assert_eq!(
        illustrations
            .iter()
            .map(|a| (a.ordinal, a.before_para, a.alt.as_str()))
            .collect::<Vec<_>>(),
        [(0, 0, "First"), (1, 1, "Second"), (2, 2, "Third")]
    );
    store
        .send(Command::ReadIllustration {
            book_id: book.id,
            chapter: 0,
            ordinal: 2,
        })
        .unwrap();
    let Event::IllustrationRead {
        ordinal,
        image: read,
        ..
    } = next()
    else {
        panic!("expected stored EPUB illustration");
    };
    assert_eq!(ordinal, 2);
    assert_eq!(read.media_type, "image/png");
    assert_eq!(read.bytes, image);
}

#[test]
fn rename_remove_restore_preserve_marks_and_original_import_identity() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("profile.db");
    let mut db = database::open(&path).unwrap();
    let (book, _) = database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    let loc = Loc {
        chapter: 0,
        para: 0,
        off: 1,
    };
    database::save_progress(&db, &book.id, &loc).unwrap();
    let bookmark = reading_marks::add_bookmark(&mut db, &book.id, loc, Some("旧记号")).unwrap();
    let annotation = reading_marks::add_annotation(
        &mut db,
        &book.id,
        loc,
        2,
        Some("旧批注"),
        AnnotationColor::Green,
    )
    .unwrap();
    assert!(database::rename_book(&mut db, &book.id, "   ").is_err());
    assert!(database::rename_book(&mut db, &book.id, "bad\0title").is_err());
    let (renamed, status) = database::rename_book(&mut db, &book.id, "  星空故事  ").unwrap();
    assert_eq!(status, ShelfStatus::Active);
    assert_eq!(renamed.id, book.id);
    assert_eq!(renamed.title, "星空故事");

    database::set_book_status(&mut db, &book.id, ShelfStatus::Removed).unwrap();
    drop(db);
    let mut db = database::open(&path).unwrap();
    assert!(database::list_books(&db, 0).unwrap().0.is_empty());
    let removed = ShelfFilter {
        status: ShelfStatus::Removed,
        query: "空故事".into(),
        ..ShelfFilter::default()
    };
    assert_eq!(
        database::list_shelf(&db, 0, &removed).unwrap().0,
        std::slice::from_ref(&renamed)
    );
    database::set_book_status(&mut db, &book.id, ShelfStatus::Active).unwrap();
    assert_eq!(
        database::list_books(&db, 0).unwrap().0,
        std::slice::from_ref(&renamed)
    );
    assert!(database::list_shelf(&db, 0, &removed).unwrap().0.is_empty());
    assert_eq!(
        reading_marks::list_bookmarks(&db, &book.id, 0).unwrap().0,
        [bookmark]
    );
    assert_eq!(
        reading_marks::list_annotations(&db, &book.id, 0).unwrap(),
        [annotation]
    );

    database::set_book_status(&mut db, &book.id, ShelfStatus::Removed).unwrap();
    let (returned, duplicate) =
        database::insert_text(&mut db, sample(), BookFormat::Txt, None).unwrap();
    assert!(duplicate);
    assert_eq!(returned, renamed);
    assert_eq!(database::list_books(&db, 0).unwrap().0, [returned]);
}

#[test]
fn shelf_paginates_after_filtering_and_treats_search_as_literal() {
    let mut db = database::open(std::path::Path::new(":memory:")).unwrap();
    for index in 0..62 {
        let mut input = sample();
        input.title = format!("Shelf%_{index:02}");
        database::insert_text(&mut db, input, BookFormat::Txt, None).unwrap();
    }
    database::insert_text(&mut db, sample(), BookFormat::Epub, Some("Author".into())).unwrap();
    let filter = ShelfFilter {
        format: Some(BookFormat::Txt),
        query: "shelf%_".into(),
        sort: ShelfSort::Title,
        ..ShelfFilter::default()
    };
    let (first, more) = database::list_shelf(&db, 0, &filter).unwrap();
    assert!(more);
    assert_eq!(first.len(), 60);
    assert_eq!(first.first().unwrap().title, "Shelf%_00");
    assert_eq!(first.last().unwrap().title, "Shelf%_59");
    let (last, more) = database::list_shelf(&db, 60, &filter).unwrap();
    assert!(!more);
    assert_eq!(
        last.iter()
            .map(|book| book.title.as_str())
            .collect::<Vec<_>>(),
        ["Shelf%_60", "Shelf%_61"]
    );
    let wrong_format = ShelfFilter {
        format: Some(BookFormat::Epub),
        ..filter
    };
    assert!(database::list_shelf(&db, 0, &wrong_format)
        .unwrap()
        .0
        .is_empty());
}

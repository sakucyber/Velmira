use super::*;

#[test]
fn comic_migration_preserves_android_order_and_progress_from_either_backup() {
    let mut demo = CbzReader::new(
        Cursor::new(include_bytes!("../../../../../samples/demo-comic.cbz")),
        "demo-comic.cbz",
    )
    .unwrap();
    let images: Vec<_> = (0..6).map(|index| demo.read_page(index).unwrap()).collect();
    let names = [
        "nested/02.png",
        "nested/2.png",
        "b/1-02.png",
        "b/01-2.png",
        "nested/.trash/1.png",
        "a/!cover.jpeg",
    ];
    let expected = [5, 2, 3, 1, 0];
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, image) in names.iter().zip(&images) {
        archive
            .start_file(*name, SimpleFileOptions::default())
            .unwrap();
        archive.write_all(image).unwrap();
    }
    let source_bytes = archive.finish().unwrap().into_inner();
    let fingerprint = format!("{:x}", Sha256::digest(&source_bytes));

    let temp = tempfile::tempdir().unwrap();
    let backup = temp.path().join("backup");
    let databases = backup.join("databases");
    let comic = backup.join("files/local-books/b_comic");
    let blobs = temp.path().join("blobs");
    fs::create_dir_all(&databases).unwrap();
    fs::create_dir_all(&comic).unwrap();
    let legacy_db = databases.join("velmira-local-reader.db");
    let old = Connection::open(&legacy_db).unwrap();
    old.execute_batch(
        r#"CREATE TABLE books(id TEXT PRIMARY KEY, sha TEXT UNIQUE, json TEXT NOT NULL, archived INTEGER);
         CREATE TABLE chapters(book TEXT, idx INTEGER, json TEXT, PRIMARY KEY(book, idx));
         CREATE TABLE media(book TEXT, id TEXT, type TEXT, file TEXT, width INTEGER, height INTEGER,
                            chapter INTEGER, PRIMARY KEY(book, id));
         CREATE TABLE records(kind TEXT, id TEXT, book TEXT, json TEXT, PRIMARY KEY(kind, id));
         INSERT INTO records VALUES ('progress', 'b_comic', 'b_comic',
                    '{"chapter":3,"para":0,"offset":0,"updated_at":15}');"#,
    )
    .unwrap();
    old.execute(
        "INSERT INTO books VALUES ('b_comic', ?1, ?2, 47)",
        params![
            fingerprint,
            serde_json::json!({
                "title": "漫画", "author": "作者", "chapter_count": expected.len(),
                "created_at": 19, "format": "cbz"
            })
            .to_string()
        ],
    )
    .unwrap();
    drop(old);

    let input = comic.join("source");
    let mut db = database::open(&temp.path().join("original.db")).unwrap();
    for wrong_archive in [false, true] {
        if wrong_archive {
            fs::write(&input, b"wrong file").unwrap();
        }
        let pending = super::super::migrate(&mut db, &blobs, &backup).unwrap();
        assert_eq!(pending.books, 0);
        assert_eq!(pending.pending_comics, 1);
        assert!(!pending.already_migrated);
    }

    fs::write(&input, &source_bytes).unwrap();
    let recovered = super::super::migrate(&mut db, &blobs, &legacy_db).unwrap();
    assert_eq!(recovered.books, 1);
    assert_eq!(recovered.progress, 1);
    assert_eq!(recovered.pending_comics, 0);
    assert_eq!(fs::read(&input).unwrap(), source_bytes);
    let restored_id = assert_book(&db, &blobs, &images, &expected);
    assert!(
        super::super::migrate(&mut db, &blobs, &backup)
            .unwrap()
            .already_migrated
    );

    fs::remove_file(&input).unwrap();
    let old = Connection::open(&legacy_db).unwrap();
    for (index, &image) in expected.iter().enumerate() {
        let file = format!("image_{index}");
        fs::write(comic.join(&file), &images[image]).unwrap();
        old.execute(
            "INSERT INTO media VALUES ('b_comic', ?1, 'image/png', ?2, 100, 100, -1)",
            params![index.to_string(), file],
        )
        .unwrap();
    }
    drop(old);

    let mut db = database::open(&temp.path().join("media.db")).unwrap();
    let recovered = super::super::migrate(&mut db, &blobs, &backup).unwrap();
    assert_eq!(recovered.books, 1);
    assert_eq!(recovered.progress, 1);
    assert_eq!(recovered.pending_comics, 0);
    assert_eq!(assert_book(&db, &blobs, &images, &expected), restored_id);
}

fn assert_book(db: &Connection, blobs: &Path, images: &[Vec<u8>], expected: &[usize]) -> String {
    let (book_id, status, author): (String, String, Option<String>) = db
        .query_row("SELECT id, status, author FROM book", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .unwrap();
    let book = database::summary(db, &book_id).unwrap();
    assert_eq!(book.title, "漫画");
    assert_eq!(author.as_deref(), Some("作者"));
    assert_eq!(status, "removed");
    assert_eq!(book.chapter_count as usize, expected.len());
    assert_eq!(
        book.progress.unwrap(),
        Loc {
            chapter: 3,
            para: 0,
            off: 0
        }
    );
    let mut reader = comics::ComicReader::default();
    for (index, &image) in expected.iter().enumerate() {
        let restored = reader.read_page(db, blobs, &book_id, index as u32).unwrap();
        assert_eq!(restored.media_type, "image/png");
        assert_eq!(restored.bytes, images[image]);
    }
    book_id
}

#[test]
fn source_order_rejects_a_legacy_comparison_cycle() {
    let mut pages = Vec::new();
    for (index, path) in ["0000001.png", "1.pngz.png", "00000001.pnga.png"]
        .into_iter()
        .enumerate()
    {
        let added = AndroidPage::new(index, path)
            .unwrap()
            .insert_in_order(&mut pages);
        assert_eq!(added.is_ok(), index < 2);
    }
}

CREATE TABLE book_fb2_migration (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    author TEXT,
    format TEXT NOT NULL CHECK (format IN ('txt', 'epub', 'cbz', 'fb2')),
    encoding TEXT,
    chapter_count INTEGER NOT NULL CHECK (chapter_count > 0),
    added_at INTEGER NOT NULL DEFAULT (unixepoch()),
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'removed'))
) STRICT;

INSERT INTO book_fb2_migration (id, title, author, format, encoding, chapter_count, added_at, status)
SELECT id, title, author, format, encoding, chapter_count, added_at, status FROM book;

DROP TABLE book;
ALTER TABLE book_fb2_migration RENAME TO book;
CREATE INDEX book_shelf ON book(status, added_at DESC, id);

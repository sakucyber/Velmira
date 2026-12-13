-- Large books keep paragraph boundaries in each compressed chapter. Only
-- paragraphs referenced by reading marks need individual foreign key rows.
CREATE TABLE packed_txt (
    book_id TEXT PRIMARY KEY REFERENCES book(id) ON DELETE CASCADE
) STRICT;

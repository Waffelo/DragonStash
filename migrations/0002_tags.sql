-- Imported metadata is separate from any user-authored tags and notes.
CREATE TABLE tags (
    id INTEGER PRIMARY KEY,
    category TEXT NOT NULL,
    name TEXT NOT NULL,
    UNIQUE (name, category)
);

CREATE TABLE media_tags (
    media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    tag_id INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
    PRIMARY KEY (media_id, tag_id)
) WITHOUT ROWID;
CREATE INDEX media_tags_by_tag ON media_tags(tag_id, media_id);

CREATE TRIGGER invalidate_imported_tags AFTER UPDATE OF sha256 ON media
WHEN OLD.sha256 <> NEW.sha256
BEGIN
    DELETE FROM media_tags WHERE media_id = NEW.id;
END;

-- Fingerprint of the tag block last written into the file. Empty if none.
ALTER TABLE media ADD COLUMN embedded TEXT NOT NULL DEFAULT '';

-- Content changes drop old tags, except when only our tag block was written.
DROP TRIGGER invalidate_imported_tags;
CREATE TRIGGER invalidate_imported_tags AFTER UPDATE OF sha256 ON media
WHEN OLD.sha256 <> NEW.sha256 AND OLD.embedded = NEW.embedded
BEGIN
    DELETE FROM media_tags WHERE media_id = NEW.id;
END;

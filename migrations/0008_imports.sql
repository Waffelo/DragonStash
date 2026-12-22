-- Import method is independent of a provider link discovered later.
ALTER TABLE media ADD COLUMN manual INTEGER NOT NULL DEFAULT 0;
UPDATE media SET manual = 1
WHERE NOT EXISTS (SELECT 1 FROM transfers t WHERE t.local_hash = media.sha256);

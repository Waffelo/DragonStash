-- Bind provider metadata to verified bytes, never to a reused filename.
ALTER TABLE transfers ADD COLUMN local_hash BLOB;
CREATE INDEX transferred_content ON transfers(account,post_id,local_hash);

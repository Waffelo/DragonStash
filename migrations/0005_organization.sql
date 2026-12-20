-- Local edits live in their own tables. Provider refreshes never write here.
ALTER TABLE media ADD COLUMN added INTEGER NOT NULL DEFAULT 0;

CREATE TABLE stars(
    media_id INTEGER PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE
);
CREATE TABLE personal_tags(
    media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    name TEXT NOT NULL CHECK(length(name) > 0),
    PRIMARY KEY(media_id, name)
) WITHOUT ROWID;
CREATE TABLE notes(
    media_id INTEGER PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE,
    body TEXT NOT NULL
);
CREATE TABLE collections(
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK(length(name) > 0)
);
CREATE TABLE collection_media(
    collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
    media_id INTEGER NOT NULL REFERENCES media(id) ON DELETE CASCADE,
    PRIMARY KEY(collection_id, media_id)
) WITHOUT ROWID;
CREATE INDEX collections_by_media ON collection_media(media_id);
CREATE TABLE saved_searches(
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE CHECK(length(name) > 0),
    query TEXT NOT NULL
);

-- Connection settings only. API keys belong in Secret Service.
CREATE TABLE accounts(
    account TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK(kind IN ('fixture', 'e621')),
    source TEXT NOT NULL,
    automatic INTEGER NOT NULL DEFAULT 0,
    on_launch INTEGER NOT NULL DEFAULT 0,
    interval INTEGER NOT NULL DEFAULT 86400 CHECK(interval >= 900),
    options TEXT NOT NULL DEFAULT '{}',
    last_attempt INTEGER NOT NULL DEFAULT 0,
    last_success INTEGER NOT NULL DEFAULT 0,
    last_full INTEGER NOT NULL DEFAULT 0
);
ALTER TABLE sync_runs ADD COLUMN quick INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_runs ADD COLUMN fresh INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_runs ADD COLUMN updated INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_runs ADD COLUMN saved INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sync_runs ADD COLUMN detail TEXT NOT NULL DEFAULT '';

ALTER TABLE transfers ADD COLUMN priority INTEGER NOT NULL DEFAULT 0;
ALTER TABLE transfers ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0;
-- Hide finished rows from the list while keeping their provider link.
ALTER TABLE transfers ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0;
CREATE INDEX transfers_by_content ON transfers(local_hash);

-- Intent journal for file moves, replayed when the stash opens.
CREATE TABLE moves(
    media_id INTEGER PRIMARY KEY REFERENCES media(id) ON DELETE CASCADE,
    source TEXT NOT NULL,
    target TEXT NOT NULL
);

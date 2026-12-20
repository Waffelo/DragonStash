-- Posts downloaded on request without being a favorite.
ALTER TABLE favorites ADD COLUMN wanted INTEGER NOT NULL DEFAULT 0;

-- Reading order of downloaded pools.
CREATE TABLE pools(
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL
);
CREATE TABLE pool_posts(
    pool_id INTEGER NOT NULL REFERENCES pools(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    post_id INTEGER NOT NULL,
    PRIMARY KEY(pool_id, position)
) WITHOUT ROWID;

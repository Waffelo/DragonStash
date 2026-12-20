CREATE TABLE sync_runs(
 id INTEGER PRIMARY KEY,
 account TEXT NOT NULL,
 started TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP,
 status TEXT NOT NULL DEFAULT 'running',
 page INTEGER NOT NULL DEFAULT 0,
 seen INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE favorites(
 account TEXT NOT NULL,
 post_id INTEGER NOT NULL,
 record TEXT NOT NULL,
 last_seen INTEGER NOT NULL REFERENCES sync_runs(id),
 active INTEGER NOT NULL DEFAULT 1,
 PRIMARY KEY(account,post_id)
);
CREATE TABLE transfers(
 id INTEGER PRIMARY KEY,
 account TEXT NOT NULL,
 post_id INTEGER NOT NULL,
 variant TEXT NOT NULL,
 filename TEXT NOT NULL,
 size INTEGER NOT NULL,
 digest TEXT NOT NULL,
 status TEXT NOT NULL DEFAULT 'queued',
 detail TEXT NOT NULL DEFAULT '',
 UNIQUE(account,post_id,variant,digest),
 FOREIGN KEY(account,post_id) REFERENCES favorites(account,post_id)
);
CREATE INDEX transfers_queue ON transfers(account,status,id);
CREATE INDEX favorite_scan ON favorites(account,last_seen);

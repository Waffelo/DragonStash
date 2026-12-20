CREATE TABLE media (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE CHECK(length(path) > 0 AND substr(path,1,1) <> '/'),
    sha256 BLOB NOT NULL UNIQUE CHECK(length(sha256) = 32)
);

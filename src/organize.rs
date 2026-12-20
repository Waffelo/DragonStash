//! Personal metadata, portable backups and journaled file moves.
use super::{
    Library, fingerprint, online, open, present,
    sync::{Options, Post, ensure_folder},
    valid_relative,
};
use anyhow::{Context, Result, bail, ensure};
use sqlx::{ConnectOptions, Connection, sqlite::SqliteConnectOptions};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, PartialEq)]
pub struct Named {
    pub id: i64,
    pub name: String,
    /// Saved query, empty for collections.
    pub query: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Move {
    media: i64,
    pub from: String,
    pub to: String,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

pub fn clean_tag(text: &str) -> Option<String> {
    let name = text.trim().to_lowercase().replace(' ', "_");
    (!name.is_empty()
        && name.len() <= 256
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace()))
    .then_some(name)
}

fn ids(media: &[i64]) -> Result<String> {
    Ok(serde_json::to_string(media)?)
}

// Rename without ever replacing an existing file.
pub fn rename(from: &Path, to: &Path) -> Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)
        .with_context(|| format!("Cannot move to {}", to.display()))
}

impl Library {
    pub async fn star(&self, media: &[i64], on: bool) -> Result<()> {
        self.writable()?;
        sqlx::query(if on {
            "INSERT OR IGNORE INTO stars SELECT value FROM json_each(?)"
        } else {
            "DELETE FROM stars WHERE media_id IN (SELECT value FROM json_each(?))"
        })
        .bind(ids(media)?)
        .execute(&self.db)
        .await?;
        Ok(())
    }
    pub async fn tag(&self, media: &[i64], name: &str, on: bool) -> Result<()> {
        self.writable()?;
        let name = clean_tag(name).context("Enter a tag without control characters")?;
        sqlx::query(if on {
            "INSERT OR IGNORE INTO personal_tags(name,media_id) SELECT ?,value FROM json_each(?)"
        } else {
            "DELETE FROM personal_tags WHERE name=? AND media_id IN (SELECT value FROM json_each(?))"
        })
        .bind(name)
        .bind(ids(media)?)
        .execute(&self.db)
        .await?;
        Ok(())
    }
    pub async fn note(&self, media: i64, body: &str) -> Result<()> {
        self.writable()?;
        let body = body.trim();
        ensure!(body.len() <= 64 << 10, "Notes are limited to 64 KiB");
        if body.is_empty() {
            sqlx::query("DELETE FROM notes WHERE media_id=?").bind(media)
        } else {
            sqlx::query("INSERT INTO notes(media_id,body) VALUES(?,?) ON CONFLICT DO UPDATE SET body=excluded.body")
                .bind(media)
                .bind(body)
        }
        .execute(&self.db)
        .await?;
        Ok(())
    }

    pub async fn collections(&self) -> Result<Vec<Named>> {
        self.named("SELECT id,name,'' FROM collections ORDER BY name COLLATE NOCASE")
            .await
    }
    pub async fn searches(&self) -> Result<Vec<Named>> {
        self.named("SELECT id,name,query FROM saved_searches ORDER BY name COLLATE NOCASE")
            .await
    }
    async fn named(&self, sql: &'static str) -> Result<Vec<Named>> {
        if !self.organized {
            return Ok(vec![]);
        }
        let rows: Vec<(i64, String, String)> = sqlx::query_as(sql).fetch_all(&self.db).await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, query)| Named { id, name, query })
            .collect())
    }
    pub async fn add_collection(&self, name: &str) -> Result<i64> {
        self.writable()?;
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.len() <= 120,
            "Enter a collection name"
        );
        sqlx::query("INSERT INTO collections(name) VALUES(?)")
            .bind(name)
            .execute(&self.db)
            .await
            .map(|r| r.last_insert_rowid())
            .context("A collection with this name already exists")
    }
    pub async fn remove_collection(&self, id: i64) -> Result<()> {
        self.writable()?;
        sqlx::query("DELETE FROM collections WHERE id=?")
            .bind(id)
            .execute(&self.db)
            .await?;
        Ok(())
    }
    pub async fn collect(&self, collection: i64, media: &[i64], on: bool) -> Result<()> {
        self.writable()?;
        sqlx::query(if on {
            "INSERT OR IGNORE INTO collection_media(collection_id,media_id) SELECT ?,value FROM json_each(?)"
        } else {
            "DELETE FROM collection_media WHERE collection_id=? AND media_id IN (SELECT value FROM json_each(?))"
        })
        .bind(collection)
        .bind(ids(media)?)
        .execute(&self.db)
        .await?;
        Ok(())
    }
    pub async fn save_search(&self, name: &str, query: &str) -> Result<()> {
        self.writable()?;
        let (name, query) = (name.trim(), query.trim());
        ensure!(
            !name.is_empty() && name.len() <= 120 && !query.is_empty(),
            "Enter a name for the current search"
        );
        sqlx::query("INSERT INTO saved_searches(name,query) VALUES(?,?) ON CONFLICT DO UPDATE SET query=excluded.query")
            .bind(name)
            .bind(query)
            .execute(&self.db)
            .await?;
        Ok(())
    }
    pub async fn remove_search(&self, id: i64) -> Result<()> {
        self.writable()?;
        sqlx::query("DELETE FROM saved_searches WHERE id=?")
            .bind(id)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// Snapshot of the index. Media stay in the stash folder and API keys are
    /// never part of the database.
    pub async fn backup(&self, dest: &Path) -> Result<()> {
        ensure!(
            !dest.try_exists()?,
            "Choose a new file name for this backup"
        );
        sqlx::query("VACUUM INTO ?")
            .bind(dest.to_str().context("Backup paths must be UTF-8")?)
            .execute(&self.db)
            .await
            .context("Backup failed")?;
        fs::File::open(dest)?.sync_all()?;
        Ok(())
    }

    /// Files with provider details whose names differ from the current rules.
    pub async fn plan_moves(&self, o: &Options) -> Result<(Vec<Move>, usize)> {
        let rows: Vec<(i64, String, String, String)> = sqlx::query_as(
            "SELECT m.id,m.path,t.variant,f.record FROM media m
             JOIN transfers t ON t.id=(SELECT max(id) FROM transfers WHERE local_hash=m.sha256)
             JOIN favorites f ON f.account=t.account AND f.post_id=t.post_id ORDER BY m.id",
        )
        .fetch_all(&self.db)
        .await?;
        let mut used: HashSet<String> = sqlx::query_scalar("SELECT path FROM media")
            .fetch_all(&self.db)
            .await?
            .into_iter()
            .collect();
        let (mut plan, mut skipped) = (vec![], 0);
        for (media, from, variant, record) in rows {
            let post: Post = serde_json::from_str(&record)?;
            let to = post.filename(&Options {
                sample: variant == "sample",
                ..o.clone()
            })?;
            if to == from {
                continue;
            }
            if !present(&self.root.join(&from))
                || self.root.join(&to).symlink_metadata().is_ok()
                || !used.insert(to.clone())
            {
                skipped += 1;
                continue;
            }
            plan.push(Move { media, from, to });
        }
        Ok((plan, skipped))
    }

    pub async fn apply_moves(&self, plan: &[Move], stop: &AtomicBool) -> Result<usize> {
        for (done, m) in plan.iter().enumerate() {
            if stop.load(Ordering::Relaxed) {
                return Ok(done);
            }
            self.writable()?;
            ensure!(
                valid_relative(Path::new(&m.from)) && valid_relative(Path::new(&m.to)),
                "Invalid move"
            );
            sqlx::query("INSERT OR REPLACE INTO moves(media_id,source,target) SELECT id,path,? FROM media WHERE id=? AND path=?")
                .bind(&m.to)
                .bind(m.media)
                .bind(&m.from)
                .execute(&self.db)
                .await?;
            let (from, to) = (self.root.join(&m.from), self.root.join(&m.to));
            let moved = ensure_folder(&self.root, Path::new(&m.to)).and_then(|_| {
                ensure!(present(&from), "{} changed. Preview again.", m.from);
                rename(&from, &to)
            });
            if let Err(e) = moved {
                sqlx::query("DELETE FROM moves WHERE media_id=?")
                    .bind(m.media)
                    .execute(&self.db)
                    .await?;
                return Err(e);
            }
            self.finish_move(m).await?;
        }
        Ok(plan.len())
    }

    async fn finish_move(&self, m: &Move) -> Result<()> {
        let mut tx = self.db.begin().await?;
        sqlx::query(
            "UPDATE transfers SET filename=? WHERE local_hash=(SELECT sha256 FROM media WHERE id=?)",
        )
        .bind(&m.to)
        .bind(m.media)
        .execute(&mut *tx)
        .await?;
        sqlx::query("UPDATE media SET path=? WHERE id=?")
            .bind(&m.to)
            .bind(m.media)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM moves WHERE media_id=?")
            .bind(m.media)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        // Metadata next to the file follows it. Both steps are best effort.
        let (from, to) = (self.root.join(&m.from), self.root.join(&m.to));
        let _ = rename(&from.with_extension("json"), &to.with_extension("json"));
        if let Some(dir) = from.parent()
            && dir != self.root
        {
            let _ = fs::remove_dir(dir);
        }
        Ok(())
    }

    /// Finish or forget moves interrupted by a crash.
    pub(super) async fn replay_moves(&self) -> Result<()> {
        let rows: Vec<(i64, String, String, Vec<u8>)> = sqlx::query_as(
            "SELECT media_id,source,target,sha256 FROM moves JOIN media ON media.id=media_id",
        )
        .fetch_all(&self.db)
        .await?;
        for (media, from, to, hash) in rows {
            if !online(&self.root, self.remote) {
                break;
            }
            let target = self.root.join(&to);
            if !present(&self.root.join(&from))
                && valid_relative(Path::new(&to))
                && present(&target)
                && fingerprint(&target)? == hash
            {
                self.finish_move(&Move { media, from, to }).await?;
            } else {
                sqlx::query("DELETE FROM moves WHERE media_id=?")
                    .bind(media)
                    .execute(&self.db)
                    .await?;
            }
        }
        Ok(())
    }
}

/// Replace the index with a verified backup. The previous index is kept.
pub async fn restore(root: &Path, backup: &Path) -> Result<PathBuf> {
    let mut source = SqliteConnectOptions::new()
        .filename(backup)
        .read_only(true)
        .connect()
        .await
        .context("Cannot open this backup")?;
    let check: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut source)
        .await
        .context("This file is not a DragonStash backup")?;
    ensure!(check == "ok", "The backup is damaged");
    let version: i64 = sqlx::query_scalar("SELECT max(version) FROM _sqlx_migrations")
        .fetch_one(&mut source)
        .await
        .context("This file is not a DragonStash backup")?;
    ensure!(
        version
            <= super::MIGRATIONS
                .iter()
                .map(|m| m.version)
                .max()
                .unwrap_or(0),
        "This backup needs a newer DragonStash version"
    );
    let paths: Vec<String> = sqlx::query_scalar("SELECT path FROM media")
        .fetch_all(&mut source)
        .await?;
    ensure!(
        paths.iter().all(|p| valid_relative(Path::new(p))),
        "The backup contains unsafe paths"
    );
    let library = open(root).await?;
    library.writable()?;
    let dir = library.file.parent().context("Missing index folder")?;
    let staged = tempfile::tempdir_in(dir)?;
    let fresh = staged.path().join("stash.sqlite");
    sqlx::query("VACUUM INTO ?")
        .bind(fresh.to_str().context("Stash paths must be UTF-8")?)
        .execute(&mut source)
        .await?;
    source.close().await?;
    let mut stamp = now();
    let previous = loop {
        let path = dir.join(format!("stash-before-restore-{stamp}.sqlite"));
        if !path.try_exists()? {
            break path;
        }
        stamp += 1;
    };
    library.backup(&previous).await?;
    library.db.close().await;
    fs::rename(&fresh, &library.file)?;
    match open(root).await {
        Ok(db) => db.db.close().await,
        Err(e) => {
            fs::copy(&previous, &library.file)?;
            bail!("Restore failed and the previous index was put back: {e:#}");
        }
    }
    Ok(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn stash() -> Result<(tempfile::TempDir, Library, i64)> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("a.png");
        fs::write(&file, b"original")?;
        let db = open(dir.path()).await?;
        db.import(vec![file]).await?;
        let id = db.list().await?[0].id;
        Ok((dir, db, id))
    }

    #[tokio::test]
    async fn personal_metadata_survives_edits_to_the_file() -> Result<()> {
        let (dir, db, id) = stash().await?;
        db.star(&[id], true).await?;
        db.tag(&[id], "My Pick", true).await?;
        db.note(id, " keep ").await?;
        let c = db.add_collection("Dragons").await?;
        assert!(db.add_collection("dragons").await.is_err());
        db.collect(c, &[id], true).await?;
        db.save_search("Picks", "tag:my_pick").await?;
        let file = dir.path().join("a.png");
        fs::write(&file, b"changed")?;
        fs::write(
            file.with_extension("json"),
            r#"{"tags":{"general":["sky"]}}"#,
        )?;
        db.import(vec![file]).await?;
        let row = &db.list().await?[0];
        assert!(row.starred && row.added > 0);
        assert_eq!(
            (row.note.as_str(), &row.collections[..]),
            ("keep", &[c][..])
        );
        assert_eq!(
            row.tags,
            vec![
                ("general".into(), "sky".into()),
                ("personal".into(), "my_pick".into())
            ]
        );
        assert_eq!(db.searches().await?[0].query, "tag:my_pick");
        db.tag(&[id], "my pick", false).await?;
        db.note(id, "").await?;
        db.star(&[id], false).await?;
        db.remove_collection(c).await?;
        let row = &db.list().await?[0];
        assert!(!row.starred && row.note.is_empty() && row.collections.is_empty());
        assert_eq!(row.tags.len(), 1);
        assert!(db.tag(&[id], "-x", true).await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn backup_and_restore_round_trip_without_touching_media() -> Result<()> {
        let (dir, db, id) = stash().await?;
        db.note(id, "before").await?;
        let out = tempfile::tempdir()?;
        let file = out.path().join("backup.sqlite");
        db.backup(&file).await?;
        assert!(db.backup(&file).await.is_err());
        db.note(id, "after").await?;
        db.db.close().await;
        let previous = restore(dir.path(), &file).await?;
        assert!(previous.is_file());
        let db = open(dir.path()).await?;
        assert_eq!(db.list().await?[0].note, "before");
        assert_eq!(fs::read(dir.path().join("a.png"))?, b"original");
        db.db.close().await;
        let junk = out.path().join("junk.sqlite");
        fs::write(&junk, b"not a database, just bytes")?;
        assert!(restore(dir.path(), &junk).await.is_err());
        assert_eq!(open(dir.path()).await?.list().await?[0].note, "before");
        Ok(())
    }

    #[tokio::test]
    async fn interrupted_move_finishes_on_reopen() -> Result<()> {
        let (dir, db, id) = stash().await?;
        db.note(id, "kept").await?;
        sqlx::query("INSERT INTO moves VALUES(?,'a.png','art/b.png')")
            .bind(id)
            .execute(&db.db)
            .await?;
        fs::create_dir(dir.path().join("art"))?;
        fs::rename(dir.path().join("a.png"), dir.path().join("art/b.png"))?;
        db.db.close().await;
        let db = open(dir.path()).await?;
        let row = &db.list().await?[0];
        assert_eq!((row.id, row.path.as_path()), (id, Path::new("art/b.png")));
        assert!(!row.missing && row.note == "kept");
        // A journal entry whose rename never happened is simply dropped.
        sqlx::query("INSERT INTO moves VALUES(?,'art/b.png','c.png')")
            .bind(id)
            .execute(&db.db)
            .await?;
        db.db.close().await;
        let db = open(dir.path()).await?;
        assert_eq!(db.list().await?[0].path, Path::new("art/b.png"));
        Ok(())
    }

    #[tokio::test]
    async fn stash_folder_can_move_to_another_place() -> Result<()> {
        let (dir, db, id) = stash().await?;
        db.note(id, "travels").await?;
        db.star(&[id], true).await?;
        db.db.close().await;
        let other = tempfile::tempdir()?;
        let moved = other.path().join("New home");
        let copied = std::process::Command::new("cp")
            .arg("-r")
            .args([dir.path(), moved.as_path()])
            .status()?;
        assert!(copied.success());
        drop(dir);
        let row = &open(&moved).await?.list().await?[0];
        assert!(!row.missing && row.starred && row.note == "travels");
        Ok(())
    }
}

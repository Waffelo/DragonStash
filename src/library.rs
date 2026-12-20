#[path = "accounts.rs"]
pub mod accounts;
#[path = "organize.rs"]
pub mod organize;
#[path = "sync.rs"]
pub mod sync;
// Local library. File work is sequential per import and never runs on GTK.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{
    env,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;
use tokio::task::spawn_blocking;

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Provider details linked to verified local bytes.
#[derive(Clone, Debug, Default, serde::Deserialize, PartialEq)]
pub struct PostInfo {
    pub id: i64,
    pub account: String,
    pub rating: Option<String>,
    pub score: Option<i64>,
    /// SQLite booleans arrive as integers.
    pub active: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Image,
    Gif,
    Video,
}
pub fn kind(path: &Path) -> Kind {
    match path.extension().and_then(|e| e.to_str()) {
        Some(e) if e.eq_ignore_ascii_case("gif") => Kind::Gif,
        _ if crate::media::is_video(path) => Kind::Video,
        _ => Kind::Image,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: i64,
    pub path: PathBuf,
    pub missing: bool,
    pub revision: Revision,
    /// Provider categories followed by the separate `personal` group.
    pub tags: Vec<(String, String)>,
    pub size: u64,
    pub added: i64,
    pub starred: bool,
    pub note: String,
    pub collections: Vec<i64>,
    pub post: Option<PostInfo>,
}

impl Item {
    pub fn kind(&self) -> Kind {
        kind(&self.path)
    }
}

/// Inode and nanosecond change time also cover same-length replacements.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Revision(u64, u64, i64, i64);

pub fn revision(path: &Path) -> Option<Revision> {
    use std::os::unix::fs::MetadataExt;
    if !present(path) {
        return None;
    }
    let m = path.metadata().ok()?;
    Some(Revision(m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

pub struct Library {
    root: PathBuf,
    db: SqlitePool,
    has_tags: bool,
    remote: bool,
    offline: bool,
    file: PathBuf,
    /// False only for an older offline index that cannot be migrated yet.
    organized: bool,
}

type MediaRow = (
    i64,
    String,
    i64,
    bool,
    String,
    Option<String>,
    Option<String>,
);

// Prefer a local database for unidentified filesystems too (including FUSE).
fn local_mount(path: &Path, mounts: &str) -> bool {
    mounts
        .lines()
        .filter_map(|line| {
            let (fields, info) = line.split_once(" - ")?;
            let mount = fields
                .split_whitespace()
                .nth(4)?
                .replace(r"\040", " ")
                .replace(r"\011", "\t")
                .replace(r"\012", "\n")
                .replace(r"\134", "\\");
            path.starts_with(&mount)
                .then_some((mount.len(), info.split_whitespace().next()?))
        })
        .max_by_key(|(len, _)| *len)
        .is_some_and(|(_, kind)| {
            matches!(
                kind,
                "btrfs"
                    | "ext2"
                    | "ext3"
                    | "ext4"
                    | "xfs"
                    | "f2fs"
                    | "tmpfs"
                    | "overlay"
                    | "zfs"
                    | "vfat"
                    | "exfat"
                    | "ntfs3"
            )
        })
}

fn remote_db(base: &Path, root: &Path) -> PathBuf {
    let key = Sha256::digest(root.as_os_str().as_encoded_bytes());
    base.join("dragonstash/stashes")
        .join(format!("{key:x}"))
        .join("stash.sqlite")
}

struct Location {
    root: PathBuf,
    file: PathBuf,
    remote: bool,
    offline: bool,
}

fn locations(path: PathBuf, base: &Path, mounts: &str) -> Result<Location> {
    // Look up an existing remote index before creating anything on an exposed mountpoint.
    let mut root = path.canonicalize().unwrap_or(std::path::absolute(&path)?);
    let mut cache = remote_db(base, &root);
    let offline = cache.try_exists()? && (local_mount(&root, mounts) || !root.is_dir());
    if !offline {
        fs::create_dir_all(&root)?;
        root = root.canonicalize()?;
        cache = remote_db(base, &root);
    }
    let remote = offline || !local_mount(&root, mounts);
    let file = if remote {
        cache
    } else {
        root.join(".dragonstash/stash.sqlite")
    };
    let dir = file.parent().context("Missing database directory")?;
    if !offline {
        fs::create_dir_all(dir)?;
    }
    ensure!(
        !dir.is_symlink() && local_mount(&dir.canonicalize()?, mounts),
        "Database requires a local directory"
    );
    ensure!(!file.is_symlink(), "Refusing database symlink");
    Ok(Location {
        root,
        file,
        remote,
        offline,
    })
}

pub async fn open(root: &Path) -> Result<Library> {
    let path = root.to_owned();
    let location = spawn_blocking(move || {
        let base = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
            .context("No local data directory configured")?;
        locations(path, &base, &fs::read_to_string("/proc/self/mountinfo")?)
    })
    .await??;
    connect(location).await
}

async fn connect(
    Location {
        root,
        file,
        remote,
        offline,
    }: Location,
) -> Result<Library> {
    let options = SqliteConnectOptions::new()
        .filename(&file)
        .read_only(offline)
        .create_if_missing(!offline);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    if !offline {
        MIGRATIONS.run(&db).await?;
    }
    // Older indexes may be read-only until their share is remounted.
    let has_tags = !offline || sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'media_tags' AND type = 'table')")
        .fetch_one(&db).await?;
    let organized = !offline
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name = 'moves')",
        )
        .fetch_one(&db)
        .await?;
    let library = Library {
        has_tags,
        root,
        db,
        remote,
        offline,
        file,
        organized,
    };
    if !offline {
        library.replay_moves().await?;
    }
    Ok(library)
}

fn present(location: &Path) -> bool {
    location.canonicalize().is_ok_and(|p| p == location) && location.is_file()
}

fn online(root: &Path, remote: bool) -> bool {
    !remote
        || (fs::read_to_string("/proc/self/mountinfo")
            .is_ok_and(|mounts| !local_mount(root, &mounts))
            && root.is_dir())
}

fn valid_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.starts_with(".dragonstash")
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn fingerprint(path: &Path) -> Result<Vec<u8>> {
    ensure!(path.is_file(), "Expected a regular file");
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(digest.finalize().to_vec())
}

// Files already under the stash stay in place. Never replace unrelated data.
fn media_name(root: &Path, source: &Path) -> Result<String> {
    let relative = source.strip_prefix(root).ok();
    let path = relative.unwrap_or_else(|| Path::new(source.file_name().unwrap()));
    ensure!(valid_relative(path), "Invalid or reserved media path");
    let name = path.to_str().context("Media filenames must be UTF-8")?;
    Ok(name.to_owned())
}

fn place(root: PathBuf, source: PathBuf, hash: Vec<u8>, remote: bool) -> Result<()> {
    ensure!(online(&root, remote), "Stash is offline");
    if !source.starts_with(&root) {
        let name = media_name(&root, &source)?;
        let path = Path::new(&name);
        let destination = root.join(path);
        if destination.try_exists()? {
            ensure!(
                present(&destination) && fingerprint(&destination)? == hash,
                "A different file already exists at {name}"
            );
        } else {
            let mut temp = NamedTempFile::new_in(&root)?;
            io::copy(&mut File::open(&source)?, &mut temp)?;
            temp.as_file().sync_all()?;
            ensure!(
                fingerprint(temp.path())? == hash,
                "File changed during import"
            );
            temp.persist_noclobber(destination)?;
        }
    }
    Ok(())
}

// Treat sidecars as optional, untrusted metadata. Never follow paths from JSON.
fn sidecar(source: &Path) -> Option<String> {
    use rustix::fs::{Mode, OFlags, open};
    use std::io::Read;
    const MAX_BYTES: u64 = 1 << 20;
    let mut appended = source.as_os_str().to_owned();
    appended.push(".json");
    let path = [source.with_extension("json"), PathBuf::from(appended)]
        .into_iter()
        .find(|p| p != source && present(p))?;
    let file = File::from(
        open(
            &path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )
        .ok()?,
    );
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = vec![];
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let groups = json.get("post").unwrap_or(&json).get("tags")?.as_object()?;
    let mut tags = vec![];
    let mut recognized = false;
    for (category, names) in groups {
        if !matches!(
            category.as_str(),
            "artist"
                | "contributor"
                | "general"
                | "species"
                | "character"
                | "copyright"
                | "meta"
                | "lore"
                | "invalid"
        ) {
            continue;
        }
        recognized = true;
        for value in names.as_array()? {
            let name = value.as_str()?.trim();
            if name.is_empty()
                || name.len() > 256
                || name.chars().any(char::is_control)
                || tags.len() >= 2048
            {
                return None;
            }
            let canonical = name.to_lowercase().replace(' ', "_");
            if canonical.len() > 256 {
                return None;
            }
            tags.push((category, canonical));
        }
    }
    if !recognized {
        return None;
    }
    serde_json::to_string(&tags).ok()
}

// Bulk operations avoid a SQL round trip for each tag.
async fn refresh_tags(
    db: &mut sqlx::SqliteConnection,
    hash: &[u8],
    tags: Option<String>,
) -> Result<()> {
    let Some(tags) = tags else { return Ok(()) };
    let id: i64 = sqlx::query_scalar("SELECT id FROM media WHERE sha256 = ?")
        .bind(hash)
        .fetch_one(&mut *db)
        .await?;
    sqlx::query("DELETE FROM media_tags WHERE media_id = ?")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO tags(category, name)
                 SELECT json_extract(value, '$[0]'), json_extract(value, '$[1]') FROM json_each(?)",
    )
    .bind(&tags)
    .execute(&mut *db)
    .await?;
    sqlx::query(
        "INSERT OR IGNORE INTO media_tags(media_id, tag_id)
                 SELECT ?, tags.id FROM json_each(?) AS incoming JOIN tags
                 ON tags.name = json_extract(incoming.value, '$[1]')
                 AND tags.category = json_extract(incoming.value, '$[0]')",
    )
    .bind(id)
    .bind(tags)
    .execute(&mut *db)
    .await?;
    Ok(())
}

impl Library {
    pub async fn import(&self, files: Vec<PathBuf>) -> Result<()> {
        ensure!(!self.offline, "Stash is offline and read-only");
        for file in files {
            let label = file.display().to_string();
            self.import_one(file)
                .await
                .with_context(|| format!("Import failed for {label}"))?;
        }
        Ok(())
    }

    async fn import_one(&self, file: PathBuf) -> Result<()> {
        let root = self.root.clone();
        let remote = self.remote;
        let (source, hash, tags) = spawn_blocking(move || {
            ensure!(online(&root, remote), "Stash is offline");
            let source = file.canonicalize()?;
            let hash = fingerprint(&source)?;
            let tags = sidecar(&source);
            Ok::<_, anyhow::Error>((source, hash, tags))
        })
        .await??;
        let path = media_name(&self.root, &source)?;
        let mut tx = self.db.begin().await?;
        let matches: Vec<(String, Vec<u8>)> =
            sqlx::query_as("SELECT path, sha256 FROM media WHERE sha256 = ? OR path = ?")
                .bind(&hash)
                .bind(&path)
                .fetch_all(&mut *tx)
                .await?;
        ensure!(
            matches.len() < 2,
            "Path and content belong to different library entries"
        );
        if let Some((stored, digest)) = matches.first() {
            ensure!(valid_relative(Path::new(stored)), "Invalid stored path");
            if *digest == hash {
                let previous = self.root.join(stored);
                let current = spawn_blocking(move || {
                    present(&previous)
                        .then(|| fingerprint(&previous))
                        .transpose()
                })
                .await??;
                if let Some(actual) = current {
                    if actual == hash {
                        refresh_tags(&mut tx, &hash, tags).await?;
                        tx.commit().await?;
                        return Ok(());
                    }
                    // Keep the modified file indexed under its own ID.
                    let changed =
                        sqlx::query("UPDATE OR IGNORE media SET sha256 = ? WHERE path = ?")
                            .bind(actual)
                            .bind(stored)
                            .execute(&mut *tx)
                            .await?;
                    ensure!(
                        changed.rows_affected() == 1,
                        "Changed file duplicates another library entry"
                    );
                }
            }
        }
        let root = self.root.clone();
        let expected = hash.clone();
        spawn_blocking(move || place(root, source, expected, remote)).await??;
        sqlx::query(
            "INSERT INTO media(path, sha256, added) VALUES (?, ?, unixepoch())
           ON CONFLICT(sha256) DO UPDATE SET path = excluded.path
           ON CONFLICT(path) DO UPDATE SET sha256 = excluded.sha256",
        )
        .bind(path)
        .bind(&hash)
        .execute(&mut *tx)
        .await?;
        refresh_tags(&mut tx, &hash, tags).await?;
        tx.commit().await?;
        Ok(())
    }

    #[cfg(test)]
    pub async fn list(&self) -> Result<Vec<Item>> {
        self.page(0, i64::MAX).await
    }

    pub async fn page(&self, after: i64, limit: i64) -> Result<Vec<Item>> {
        let mut tx = self.db.begin().await?;
        let rows: Vec<MediaRow> = sqlx::query_as(if self.organized {
            "SELECT m.id,m.path,m.added,s.media_id IS NOT NULL,coalesce(n.body,''),
             (SELECT group_concat(collection_id) FROM collection_media c WHERE c.media_id=m.id),
             (SELECT json_object('id',f.post_id,'account',f.account,'active',f.active,
                'rating',json_extract(f.record,'$.rating'),'score',json_extract(f.record,'$.score'))
              FROM transfers t JOIN favorites f ON f.account=t.account AND f.post_id=t.post_id
              WHERE t.local_hash=m.sha256 ORDER BY f.active DESC,t.id DESC LIMIT 1)
             FROM media m LEFT JOIN stars s ON s.media_id=m.id LEFT JOIN notes n ON n.media_id=m.id
             WHERE m.id>? ORDER BY m.id LIMIT ?"
        } else {
            "SELECT id,path,0,0,'',NULL,NULL FROM media WHERE id>? ORDER BY id LIMIT ?"
        })
        .bind(after)
        .bind(limit)
        .fetch_all(&mut *tx)
        .await?;
        let mut tags = std::collections::HashMap::<i64, Vec<(String, String)>>::new();
        if self.has_tags
            && let Some((last, ..)) = rows.last()
        {
            let grouped: Vec<(i64, String, String)> = sqlx::query_as(
                "SELECT mt.media_id, t.category, t.name FROM media_tags mt
                 JOIN tags t ON mt.tag_id = t.id
                 WHERE mt.media_id > ? AND mt.media_id <= ?
                 ORDER BY mt.media_id, t.category, t.name",
            )
            .bind(after)
            .bind(*last)
            .fetch_all(&mut *tx)
            .await?;
            for (id, category, name) in grouped {
                tags.entry(id).or_default().push((category, name));
            }
        }
        if self.organized
            && let Some((last, ..)) = rows.last()
        {
            let personal: Vec<(i64, String)> = sqlx::query_as(
                "SELECT media_id,name FROM personal_tags WHERE media_id>? AND media_id<=? ORDER BY media_id,name",
            )
            .bind(after)
            .bind(*last)
            .fetch_all(&mut *tx)
            .await?;
            for (id, name) in personal {
                tags.entry(id).or_default().push(("personal".into(), name));
            }
        }
        tx.commit().await?;
        let root = self.root.clone();
        let (offline, remote) = (self.offline, self.remote);
        spawn_blocking(move || {
            let available = !offline && online(&root, remote);
            rows.into_iter()
                .map(|(id, name, added, starred, note, groups, post)| {
                    let path = PathBuf::from(name);
                    ensure!(valid_relative(&path), "Invalid stored path");
                    let full = root.join(&path);
                    let rev = available.then(|| revision(&full)).flatten();
                    Ok(Item {
                        id,
                        path,
                        missing: rev.is_none(),
                        revision: rev.unwrap_or_default(),
                        tags: tags.remove(&id).unwrap_or_default(),
                        size: rev
                            .and_then(|_| full.metadata().ok())
                            .map_or(0, |m| m.len()),
                        added,
                        starred,
                        note,
                        collections: groups
                            .iter()
                            .flat_map(|g| g.split(','))
                            .filter_map(|g| g.parse().ok())
                            .collect(),
                        post: post.and_then(|p| serde_json::from_str(&p).ok()),
                    })
                })
                .collect()
        })
        .await?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sidecars_persist_by_page_and_refresh_on_duplicate() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let a = temp.path().join("a.png");
        let b = temp.path().join("b.png");
        fs::write(&a, b"first")?;
        fs::write(&b, b"second")?;
        fs::write(
            a.with_extension("json"),
            r#"{"tags":{"artist":["Main Artist"],"general":["Red","red"],"personal":["private"]}}"#,
        )?;
        fs::write(
            temp.path().join("b.png.json"),
            r#"{"post":{"tags":{"species":["Dragon"]}}}"#,
        )?;
        let library = open(temp.path()).await?;
        library.import(vec![a.clone(), b.clone()]).await?;
        library.db.close().await;
        let library = open(temp.path()).await?;
        let page = library.page(0, 1).await?;
        assert_eq!(
            page[0].tags,
            vec![
                ("artist".into(), "main_artist".into()),
                ("general".into(), "red".into())
            ]
        );
        fs::remove_file(b)?;
        let next = library.page(page[0].id, 1).await?;
        assert!(next[0].missing);
        assert_eq!(next[0].tags, vec![("species".into(), "dragon".into())]);
        fs::write(a.with_extension("json"), r#"{"tags":{"general":["blue"]}}"#)?;
        library.import(vec![a.clone()]).await?;
        fs::write(a.with_extension("json"), b"broken")?;
        library.import(vec![a.clone()]).await?;
        assert_eq!(
            library.list().await?[0].tags,
            vec![("general".into(), "blue".into())]
        );
        fs::write(&a, b"replacement")?;
        library.import(vec![a]).await?;
        assert!(library.list().await?[0].tags.is_empty());
        Ok(())
    }

    #[test]
    fn sidecar_ignores_links_and_oversized_input() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("a.png");
        let path = source.with_extension("json");
        let target = temp.path().join("notes");
        fs::write(&target, r#"{"tags":{"general":["secret"]}}"#)?;
        std::os::unix::fs::symlink(&target, &path)?;
        assert!(sidecar(&source).is_none());
        fs::remove_file(&path)?;
        let mut data = fs::read(&target)?;
        data.resize((1 << 20) + 1, b' ');
        fs::write(path, data)?;
        assert!(sidecar(&source).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn offline_reopen_dedup_missing_and_restore() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("stash");
        let first = temp.path().join("one.png");
        let second = temp.path().join("two.png");
        fs::write(&first, b"fixture")?;
        fs::copy(&first, &second)?;
        let library = open(&root).await?;
        assert!(root.join(".dragonstash/stash.sqlite").is_file());
        library
            .import(vec![first.clone(), first.clone(), second])
            .await?;
        let items = library.list().await?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, Path::new("one.png"));
        assert!(!items[0].missing);
        library.db.close().await;
        fs::remove_file(root.join("one.png"))?;
        let reopened = open(&root).await?;
        let missing = reopened.list().await?;
        assert_eq!(missing[0].id, items[0].id);
        assert!(missing[0].missing);
        reopened.import(vec![first]).await?;
        let restored = reopened.list().await?;
        assert_eq!(restored[0].id, items[0].id);
        assert!(!restored[0].missing);
        Ok(())
    }

    #[tokio::test]
    async fn preserve_nested_files_and_reject_collision() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let library = open(temp.path()).await?;
        let nested = temp.path().join("art/a.png");
        fs::create_dir(temp.path().join("art"))?;
        fs::write(&nested, b"a")?;
        library.import(vec![nested]).await?;
        assert_eq!(library.list().await?[0].path, Path::new("art/a.png"));
        let external = tempfile::tempdir()?;
        let source = external.path().join("cover.png");
        fs::write(&source, b"new")?;
        let destination = temp.path().join("cover.png");
        fs::write(&destination, b"original")?;
        assert!(library.import(vec![source]).await.is_err());
        assert_eq!(fs::read(destination)?, b"original");
        Ok(())
    }

    #[tokio::test]
    async fn exposed_mountpoint_is_read_only() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let root = base.join("share");
        let mounts = "1 0 1:1 / / rw - ext4 dev rw";
        let network = format!("{mounts}\n2 1 1:2 / {} rw - nfs4 dev rw", root.display());
        let index = connect(locations(root.clone(), &base, &network)?).await?;
        sqlx::query("INSERT INTO media(path, sha256) VALUES ('a.png', zeroblob(32))")
            .execute(&index.db)
            .await?;
        index.db.close().await;
        fs::remove_dir(&root)?;
        let offline = connect(locations(root.clone(), &base, mounts)?).await?;
        assert!(!root.exists());
        assert!(offline.list().await?[0].missing);
        assert!(
            sqlx::query("DELETE FROM media")
                .execute(&offline.db)
                .await
                .is_err()
        );
        fs::create_dir(&root)?;
        fs::write(root.join("a.png"), b"local")?;
        let exposed = connect(locations(root.clone(), &base, mounts)?).await?;
        assert!(exposed.list().await?[0].missing);
        assert!(exposed.import(vec![root.join("a.png")]).await.is_err());
        assert!(!root.join(".dragonstash").exists());
        Ok(())
    }

    #[tokio::test]
    async fn changed_file_and_conflicting_rows() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let library = open(temp.path()).await?;
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::write(&first, b"old")?;
        library.import(vec![first.clone()]).await?;
        fs::write(&first, b"new")?;
        fs::write(&second, b"old")?;
        library.import(vec![second.clone()]).await?;
        assert_eq!(library.list().await?.len(), 2);
        fs::write(&second, b"new")?;
        let error = library.import(vec![second]).await.unwrap_err();
        assert!(format!("{error:#}").contains("different library entries"));
        Ok(())
    }

    #[tokio::test]
    async fn symlink_does_not_count_as_present() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let library = open(temp.path()).await?;
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::write(&first, b"data")?;
        library.import(vec![first.clone()]).await?;
        fs::rename(&first, &second)?;
        std::os::unix::fs::symlink(&second, &first)?;
        assert!(library.list().await?[0].missing);
        library.import(vec![second]).await?;
        assert_eq!(library.list().await?[0].path, Path::new("second"));
        Ok(())
    }

    #[test]
    fn prefer_most_specific_mount() {
        let mounts = "1 0 1:1 / / rw - ext4 dev rw\n2 1 1:2 / /net\\040drive rw - nfs4 dev rw";
        assert!(local_mount(Path::new("/stash"), mounts));
        assert!(!local_mount(Path::new("/net drive/stash"), mounts));
        assert!(!local_mount(Path::new("/stash"), ""));
    }

    #[test]
    fn reject_unsafe_paths() {
        for name in [
            "",
            "/tmp/file",
            "../file",
            ".dragonstash/stash.sqlite",
            "nested/../../file",
        ] {
            assert!(!valid_relative(Path::new(name)));
        }
    }
}

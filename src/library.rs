#[path = "accounts.rs"]
pub mod accounts;
#[path = "organize.rs"]
pub mod organize;
#[path = "sync.rs"]
pub mod sync;
// Local library. File work is sequential per import and never runs on GTK.
use crate::tags::{self, Tags};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::{
    collections::HashMap,
    env,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};
use tempfile::NamedTempFile;
use tokio::task::spawn_blocking;

static MIGRATIONS: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Provider details linked to verified local bytes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PostInfo {
    pub id: i64,
    pub account: &'static str,
    pub rating: Option<&'static str>,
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
    /// Provider categories and the separate `personal` group.
    pub tags: Tags,
    pub size: u64,
    pub added: i64,
    pub starred: bool,
    pub note: String,
    pub collections: Vec<i64>,
    pub post: Option<PostInfo>,
    pub manually_imported: bool,
}

impl Item {
    pub fn kind(&self) -> Kind {
        kind(&self.path)
    }
    pub fn source(&self) -> &str {
        self.post.as_ref().map_or("local", |p| {
            p.account.split(':').next().unwrap_or(p.account)
        })
    }
}

#[derive(Default, Debug)]
pub struct ImportReport {
    pub added: usize,
    pub existing: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

impl ImportReport {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "Import: {} added, {} already in stash, {} failed",
            self.added, self.existing, self.failed
        );
        if let Some(error) = &self.first_error {
            text.push_str(&format!(". {error}"));
        }
        text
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
/// Same answer as `revision`, with the size. Checks each folder for links only
/// once per page, which saves many calls to a slow disk.
fn inspect(path: &Path, folders: &mut HashMap<PathBuf, bool>) -> Option<(Revision, u64)> {
    use std::os::unix::fs::MetadataExt;
    let folder = path.parent()?;
    let direct = match folders.get(folder) {
        Some(direct) => *direct,
        None => {
            let direct = folder.canonicalize().is_ok_and(|p| p == folder);
            folders.insert(folder.to_owned(), direct);
            direct
        }
    };
    let m = path.symlink_metadata().ok()?;
    (direct && m.is_file()).then(|| {
        (
            Revision(m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
            m.len(),
        )
    })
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
    imports: bool,
    /// Tag rows already read through this connection.
    names: Mutex<HashMap<i64, u32>>,
}

type MediaRow = (i64, String, i64, bool, String, Option<String>, Option<bool>);
type PostRow = (i64, i64, String, i64, Option<String>, Option<i64>);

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
    let imports = !offline
        || sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('media') WHERE name='manual')",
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
        imports,
        names: Default::default(),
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
    #[cfg(test)]
    pub async fn import(&self, files: Vec<PathBuf>) -> Result<()> {
        ensure!(!self.offline, "Stash is offline and read-only");
        for file in files {
            let label = file.display().to_string();
            self.import_one(file, true, None)
                .await
                .with_context(|| format!("Import failed for {label}"))?;
        }
        Ok(())
    }

    /// UI imports keep going after a bad file. Collection membership and manual
    /// provenance are committed together, including for duplicate content.
    pub async fn import_into(
        &self,
        files: Vec<PathBuf>,
        collection: Option<i64>,
    ) -> Result<ImportReport> {
        self.writable()?;
        if let Some(id) = collection {
            ensure!(
                sqlx::query_scalar::<_, bool>(
                    "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?)"
                )
                .bind(id)
                .fetch_one(&self.db)
                .await?,
                "The destination collection no longer exists"
            );
        }
        let mut report = ImportReport::default();
        for file in files {
            let label = file.display().to_string();
            let result = async {
                let path = file.clone();
                let media =
                    spawn_blocking(move || path.is_file() && crate::media::size(&path).is_some())
                        .await?;
                ensure!(media, "Not a supported image or video");
                self.import_one(file, true, collection).await
            }
            .await;
            match result {
                Ok((_, true)) => report.existing += 1,
                Ok((_, false)) => report.added += 1,
                Err(e) => {
                    report.failed += 1;
                    if report.first_error.is_none() {
                        report.first_error = Some(format!("{label}: {e:#}"));
                    }
                }
            }
        }
        Ok(report)
    }

    async fn import_one(
        &self,
        file: PathBuf,
        manual: bool,
        collection: Option<i64>,
    ) -> Result<(i64, bool)> {
        ensure!(!self.offline, "Stash is offline and read-only");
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
        let mut existing = false;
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
                        existing = true;
                    } else {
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
        }
        if !existing {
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
        }
        refresh_tags(&mut tx, &hash, tags).await?;
        let id: i64 =
            sqlx::query_scalar("UPDATE media SET manual=manual OR ? WHERE sha256=? RETURNING id")
                .bind(manual)
                .bind(&hash)
                .fetch_one(&mut *tx)
                .await?;
        if let Some(collection) = collection {
            sqlx::query(
                "INSERT OR IGNORE INTO collection_media(collection_id,media_id) VALUES(?,?)",
            )
            .bind(collection)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok((id, existing))
    }

    #[cfg(test)]
    pub async fn list(&self) -> Result<Vec<Item>> {
        self.page(0, i64::MAX).await
    }

    /// Files after an ID, oldest first.
    pub async fn page(&self, after: i64, limit: i64) -> Result<Vec<Item>> {
        self.rows("m.id>? ORDER BY m.id", after, limit).await
    }
    /// Files before an ID, newest first.
    pub async fn newest(&self, before: i64, limit: i64) -> Result<Vec<Item>> {
        self.rows("m.id<? ORDER BY m.id DESC", before, limit).await
    }

    async fn rows(&self, range: &str, from: i64, limit: i64) -> Result<Vec<Item>> {
        let mut tx = self.db.begin().await?;
        let (columns, joins) = if self.organized {
            (
                "m.id,m.path,m.added,s.media_id IS NOT NULL,coalesce(n.body,''),
             (SELECT group_concat(collection_id) FROM collection_media c WHERE c.media_id=m.id)",
                "LEFT JOIN stars s ON s.media_id=m.id LEFT JOIN notes n ON n.media_id=m.id",
            )
        } else {
            ("m.id,m.path,0,0,'',NULL", "")
        };
        let manual = if self.imports { "m.manual" } else { "NULL" };
        let query = format!("SELECT {columns},{manual} FROM media m {joins} WHERE {range} LIMIT ?");
        let rows: Vec<MediaRow> = sqlx::query_as(&query)
            .bind(from)
            .bind(limit)
            .fetch_all(&mut *tx)
            .await?;
        let (Some(first), Some(last)) = (
            rows.iter().map(|r| r.0).min(),
            rows.iter().map(|r| r.0).max(),
        ) else {
            return Ok(vec![]);
        };
        let mut tags = HashMap::<i64, Vec<u32>>::new();
        if self.has_tags {
            // One row per file. Millions of single tags would take seconds.
            let grouped: Vec<(i64, String)> = sqlx::query_as(
                "SELECT media_id,group_concat(tag_id) FROM media_tags
                 WHERE media_id BETWEEN ? AND ? GROUP BY media_id",
            )
            .bind(first)
            .bind(last)
            .fetch_all(&mut *tx)
            .await?;
            let mut lists = Vec::with_capacity(grouped.len());
            for (id, list) in grouped {
                let ids: Result<Vec<i64>, _> = list.split(',').map(str::parse).collect();
                lists.push((id, ids?));
            }
            let known = self.names(&mut tx, &lists).await?;
            for (id, list) in lists {
                let ids = list.iter().filter_map(|t| known.get(t).copied());
                tags.insert(id, ids.collect());
            }
        }
        let mut posts = HashMap::<i64, PostInfo>::new();
        if self.organized {
            let personal: Vec<(i64, String)> = sqlx::query_as(
                "SELECT media_id,name FROM personal_tags WHERE media_id BETWEEN ? AND ?",
            )
            .bind(first)
            .bind(last)
            .fetch_all(&mut *tx)
            .await?;
            for (id, name) in personal {
                let tag = tags::intern("personal", &name);
                tags.entry(id).or_default().push(tag);
            }
            // CROSS JOIN keeps this order, so only files in range are visited.
            let linked: Vec<PostRow> = sqlx::query_as(
                "SELECT m.id,f.post_id,f.account,f.active,
                 CAST(json_extract(f.record,'$.rating') AS TEXT),
                 CAST(json_extract(f.record,'$.score') AS INTEGER)
                 FROM media m CROSS JOIN transfers t ON t.local_hash=m.sha256
                 CROSS JOIN favorites f ON f.account=t.account AND f.post_id=t.post_id
                 WHERE m.id BETWEEN ? AND ? ORDER BY m.id,f.active DESC,t.id DESC",
            )
            .bind(first)
            .bind(last)
            .fetch_all(&mut *tx)
            .await?;
            for (media, id, account, active, rating, score) in linked {
                // The first one is preferred.
                posts.entry(media).or_insert_with(|| PostInfo {
                    id,
                    account: tags::word(&account),
                    rating: rating.map(|r| tags::word(&r)),
                    score,
                    active,
                });
            }
        }
        tx.commit().await?;
        let root = self.root.clone();
        let (offline, remote) = (self.offline, self.remote);
        spawn_blocking(move || {
            let available = !offline && online(&root, remote);
            let mut folders = HashMap::new();
            rows.into_iter()
                .map(|(id, name, added, starred, note, groups, manual)| {
                    let path = PathBuf::from(name);
                    ensure!(valid_relative(&path), "Invalid stored path");
                    let found = available
                        .then(|| inspect(&root.join(&path), &mut folders))
                        .flatten();
                    Ok(Item {
                        id,
                        path,
                        missing: found.is_none(),
                        revision: found.map(|f| f.0).unwrap_or_default(),
                        tags: Tags::new(tags.remove(&id).unwrap_or_default()),
                        size: found.map_or(0, |f| f.1),
                        added,
                        starred,
                        note,
                        collections: groups
                            .iter()
                            .flat_map(|g| g.split(','))
                            .filter_map(|g| g.parse().ok())
                            .collect(),
                        manually_imported: manual.unwrap_or(!posts.contains_key(&id)),
                        post: posts.remove(&id),
                    })
                })
                .collect()
        })
        .await?
    }

    /// Shared numbers for the tags in these lists. Names are read once.
    async fn names(
        &self,
        db: &mut sqlx::SqliteConnection,
        lists: &[(i64, Vec<i64>)],
    ) -> Result<HashMap<i64, u32>> {
        let mut known = std::mem::take(&mut *self.names.lock().unwrap());
        let mut new: Vec<_> = lists.iter().flat_map(|l| &l.1).copied().collect();
        new.retain(|id| !known.contains_key(id));
        new.sort_unstable();
        new.dedup();
        if !new.is_empty() {
            let rows: Vec<(i64, String, String)> = sqlx::query_as(
                "SELECT id,category,name FROM tags WHERE id IN (SELECT value FROM json_each(?))",
            )
            .bind(serde_json::to_string(&new)?)
            .fetch_all(db)
            .await?;
            for (id, category, name) in rows {
                known.insert(id, tags::intern(&category, &name));
            }
        }
        // The caller needs only its own page.
        let page = lists
            .iter()
            .flat_map(|l| &l.1)
            .filter_map(|id| Some((*id, *known.get(id)?)))
            .collect();
        *self.names.lock().unwrap() = known;
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn manual_imports_collect_duplicates_and_preserve_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("custom.png");
        let root = temp.path().join("stash");
        let image =
            gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 24, 24)
                .context("Test image")?;
        image.fill(0x584a27ff);
        image.savev(&source, "png", &[])?;
        let bad = temp.path().join("broken.png");
        fs::write(&bad, b"not an image")?;
        let db = open(&root).await?;
        let collection = db.add_collection("Custom").await?;
        let report = db
            .import_into(vec![bad, source.clone(), source.clone()], Some(collection))
            .await?;
        assert_eq!((report.added, report.existing, report.failed), (1, 1, 1));
        assert!(
            report
                .first_error
                .as_ref()
                .is_some_and(|e| e.contains("broken.png"))
        );
        let row = db.list().await?.remove(0);
        assert!(row.manually_imported);
        assert_eq!(row.source(), "local");
        assert_eq!(row.collections, [collection]);
        assert_eq!(fs::read(&source)?, fs::read(root.join(&row.path))?);
        db.tag(&[row.id], "My artwork", true).await?;
        db.note(row.id, "Commission details").await?;
        // A provider discovering the same bytes must not erase manual history.
        db.import_one(source.clone(), false, None).await?;
        assert!(
            db.import_into(vec![source.clone()], Some(-1))
                .await
                .is_err()
        );
        db.db.close().await;
        let db = open(&root).await?;
        let rows = db.list().await?;
        assert_eq!(rows.len(), 1);
        assert!(rows[0].manually_imported);
        assert_eq!(rows[0].collections, [collection]);
        assert_eq!(rows[0].note, "Commission details");
        assert_eq!(rows[0].tags.list(), [("personal", "my_artwork")]);
        let other = db.add_collection("Existing files").await?;
        let report = db.import_into(vec![source], Some(other)).await?;
        assert_eq!((report.added, report.existing, report.failed), (0, 1, 0));
        assert!(db.list().await?[0].collections.contains(&other));
        Ok(())
    }

    #[tokio::test]
    async fn import_migration_recognizes_existing_provider_links() -> Result<()> {
        let db = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        for migration in MIGRATIONS.iter().filter(|m| m.version < 8) {
            sqlx::raw_sql(&migration.sql).execute(&db).await?;
        }
        sqlx::raw_sql(
            "INSERT INTO media(path,sha256) VALUES('local.png',zeroblob(32)),('synced.png',randomblob(32));
             INSERT INTO sync_runs(id,account) VALUES(1,'e621:fixture');
             INSERT INTO favorites(account,post_id,record,last_seen) VALUES('e621:fixture',1,'{}',1);
             INSERT INTO transfers(account,post_id,variant,filename,size,digest,local_hash,status)
             SELECT 'e621:fixture',1,'original',path,0,'',sha256,'done' FROM media WHERE path='synced.png';"
        ).execute(&db).await?;
        sqlx::raw_sql(include_str!("../migrations/0008_imports.sql"))
            .execute(&db)
            .await?;
        let manual: Vec<(String, bool)> =
            sqlx::query_as("SELECT path,manual FROM media ORDER BY id")
                .fetch_all(&db)
                .await?;
        assert_eq!(
            manual,
            [("local.png".into(), true), ("synced.png".into(), false)]
        );
        Ok(())
    }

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
            page[0].tags.list(),
            [("artist", "main_artist"), ("general", "red")]
        );
        fs::remove_file(b)?;
        let next = library.page(page[0].id, 1).await?;
        assert!(next[0].missing);
        assert_eq!(next[0].tags.list(), [("species", "dragon")]);
        fs::write(a.with_extension("json"), r#"{"tags":{"general":["blue"]}}"#)?;
        library.import(vec![a.clone()]).await?;
        fs::write(a.with_extension("json"), b"broken")?;
        library.import(vec![a.clone()]).await?;
        assert_eq!(library.list().await?[0].tags.list(), [("general", "blue")]);
        fs::write(&a, b"replacement")?;
        library.import(vec![a]).await?;
        assert!(library.list().await?[0].tags.list().is_empty());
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
        // An older network index must still open while its share is offline.
        sqlx::raw_sql(
            "ALTER TABLE media DROP COLUMN manual; DELETE FROM _sqlx_migrations WHERE version=8;",
        )
        .execute(&index.db)
        .await?;
        index.db.close().await;
        fs::remove_dir(&root)?;
        let offline = connect(locations(root.clone(), &base, mounts)?).await?;
        assert!(!root.exists());
        assert!(offline.list().await?[0].missing);
        assert!(offline.list().await?[0].manually_imported);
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

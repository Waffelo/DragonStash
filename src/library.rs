//! Local library. File work is sequential per import and never runs on GTK.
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

#[derive(Clone, Debug)]
pub struct Item {
    pub id: i64,
    pub path: PathBuf,
    pub missing: bool,
}

pub struct Library {
    root: PathBuf,
    db: SqlitePool,
    remote: bool,
    offline: bool,
}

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
        .filename(file)
        .read_only(offline)
        .create_if_missing(!offline);
    let db = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    if !offline {
        sqlx::migrate!("./migrations").run(&db).await?;
    }
    Ok(Library {
        root,
        db,
        remote,
        offline,
    })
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
        let (source, hash) = spawn_blocking(move || {
            ensure!(online(&root, remote), "Stash is offline");
            let source = file.canonicalize()?;
            let hash = fingerprint(&source)?;
            Ok::<_, anyhow::Error>((source, hash))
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
            "INSERT INTO media(path, sha256) VALUES (?, ?)
           ON CONFLICT(sha256) DO UPDATE SET path = excluded.path
           ON CONFLICT(path) DO UPDATE SET sha256 = excluded.sha256",
        )
        .bind(path)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn list(&self) -> Result<Vec<Item>> {
        let rows: Vec<(i64, String)> = sqlx::query_as("SELECT id, path FROM media ORDER BY id")
            .fetch_all(&self.db)
            .await?;
        let root = self.root.clone();
        let (offline, remote) = (self.offline, self.remote);
        spawn_blocking(move || {
            let available = !offline && online(&root, remote);
            rows.into_iter()
                .map(|(id, name)| {
                    let path = PathBuf::from(name);
                    ensure!(valid_relative(&path), "Invalid stored path");
                    let location = root.join(&path);
                    let missing = !available || !present(&location);
                    Ok(Item { id, path, missing })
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

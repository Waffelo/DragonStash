//! Offline provider adapter and durable favorite reconciliation.
//! All file and provider operations run on the transfer worker.
#[path = "provider.rs"]
mod provider;
use super::{Library, fingerprint, online, present, refresh_tags, valid_relative};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::NamedTempFile;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Asset {
    name: String,
    size: u64,
    #[serde(alias = "sha256")]
    checksum: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Post {
    id: i64,
    rating: String,
    tags: BTreeMap<String, Vec<String>>,
    original: Asset,
    #[serde(default)]
    sample: Option<Asset>,
}
#[derive(Deserialize)]
struct Manifest {
    account: String,
    posts: Vec<Post>,
}
pub struct Provider {
    root: PathBuf,
    data: Manifest,
    session: Option<provider::ClientSession>,
}
#[derive(Default, Clone)]
pub struct Options {
    pub sample: bool,
    pub rating: String,
    pub tags: String,
    pub ext: String,
    pub max_bytes: u64,
    pub template: String,
}

fn safe(text: &str) -> String {
    let mut name = String::new();
    for c in text.chars() {
        if name.len() + c.len_utf8() > 90 {
            break;
        }
        name.push(if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') {
            c
        } else {
            '_'
        });
    }
    let name = name.trim();
    if name.is_empty() {
        "unknown".into()
    } else {
        name.into()
    }
}
impl Post {
    fn normalized_tags(&self) -> Result<String> {
        let tags: Vec<_> = self
            .tags
            .iter()
            .flat_map(|(category, tags)| {
                tags.iter()
                    .map(move |t| (category, t.to_lowercase().replace(' ', "_")))
            })
            .collect();
        Ok(serde_json::to_string(&tags)?)
    }
    fn asset(&self, sample: bool) -> (&str, &Asset) {
        if sample && let Some(s) = &self.sample {
            return ("sample", s);
        }
        ("original", &self.original)
    }
    fn matches(&self, o: &Options) -> bool {
        let (_, a) = self.asset(o.sample);
        (o.max_bytes == 0 || a.size <= o.max_bytes)
            && (o.rating.is_empty() || self.rating == o.rating)
            && (o.ext.is_empty()
                || Path::new(&a.name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(&o.ext)))
            && o.tags.split_whitespace().all(|word| {
                let tag = word.trim_start_matches('-');
                self.tags
                    .values()
                    .flatten()
                    .any(|t| t.eq_ignore_ascii_case(tag))
                    != word.starts_with('-')
            })
    }
    fn filename(&self, o: &Options) -> Result<String> {
        let (_, asset) = self.asset(o.sample);
        let ext = Path::new(&asset.name)
            .extension()
            .and_then(|e| e.to_str())
            .context("Missing extension")?
            .to_ascii_lowercase();
        ensure!(
            matches!(
                ext.as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "mp4" | "webm" | "avif"
            ),
            "Unsupported media extension"
        );
        let artist = safe(
            &self
                .tags
                .get("artist")
                .map(|v| v.join(", "))
                .unwrap_or_default(),
        );
        let tags = safe(
            &self
                .tags
                .get("general")
                .map(|v| v.join("_"))
                .unwrap_or_default(),
        );
        let template = if o.template.is_empty() {
            "{id} - {artist}.{ext}"
        } else {
            &o.template
        };
        let name = template
            .replace("{id}", &self.id.to_string())
            .replace("{artist}", &artist)
            .replace("{tags}", &tags)
            .replace("{ext}", &ext);
        ensure!(
            name.ends_with(&format!(".{ext}"))
                && !name.contains(['{', '}', '\\'])
                && !name.chars().any(char::is_control)
                && name
                    .split('/')
                    .all(|c| !c.starts_with('.') && !c.trim().is_empty() && c.len() <= 240)
                && valid_relative(Path::new(&name)),
            "Use a relative template ending in .{{ext}} with safe folder names"
        );
        Ok(name)
    }
}

impl Provider {
    pub fn open(root: &Path) -> Result<Self> {
        let root = root.canonicalize()?;
        let path = root.join("favorites.json");
        ensure!(
            present(&path) && path.metadata()?.len() < 64 << 20,
            "Choose a fixture folder containing favorites.json"
        );
        let data: Manifest = serde_json::from_reader(File::open(path)?.take(64 << 20))?;
        ensure!(
            !data.account.is_empty()
                && data.account.len() < 96
                && !data.account.starts_with("e621:"),
            "Invalid account"
        );
        let mut ids = HashSet::new();
        for post in &data.posts {
            ensure!(
                post.id > 0 && ids.insert(post.id),
                "Invalid or repeated post ID"
            );
            for asset in std::iter::once(&post.original).chain(post.sample.iter()) {
                ensure!(
                    valid_relative(Path::new(&asset.name))
                        && asset.size > 0
                        && asset.size <= i64::MAX as u64
                        && asset.checksum.len() == 64
                        && asset.checksum.bytes().all(|b| b.is_ascii_hexdigit()),
                    "Invalid file record"
                );
            }
        }
        Ok(Self {
            root,
            data,
            session: None,
        })
    }
    pub fn preview(&self, o: &Options) -> Result<String> {
        let mut paths = Vec::new();
        let mut bytes = 0u64;
        let mut total = 0;
        for post in self.data.posts.iter().filter(|p| p.matches(o)) {
            total += 1;
            bytes = bytes.saturating_add(post.asset(o.sample).1.size);
            let name = post.filename(o)?;
            if paths.len() < 6 {
                paths.push(name);
            }
        }
        Ok(format!(
            "{}    ·    {total} files    ·    {:.2} MiB\n{}",
            self.data.account,
            bytes as f64 / 1048576.,
            paths.join("\n")
        ))
    }
    pub fn export(&self, dest: &Path, o: &Options) -> Result<()> {
        let mut tmp = NamedTempFile::new_in(dest.parent().context("Choose an export directory")?)?;
        let posts: Vec<_> = self.data.posts.iter().filter(|p| p.matches(o)).collect();
        serde_json::to_writer_pretty(tmp.as_file_mut(), &posts)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(dest)?;
        Ok(())
    }
}

type JobRow = (i64, String, String, String, i64, String);
impl Library {
    fn writable(&self) -> Result<()> {
        ensure!(
            !self.offline && online(&self.root, self.remote),
            "Stash offline. Reconnect before syncing."
        );
        Ok(())
    }
    pub async fn reconcile(
        &self,
        provider: &Provider,
        o: &Options,
        stop: &AtomicBool,
    ) -> Result<()> {
        self.writable()?;
        let account = &provider.data.account;
        let run = sqlx::query("INSERT INTO sync_runs(account) VALUES(?)")
            .bind(account)
            .execute(&self.db)
            .await?
            .last_insert_rowid();
        let result = self.scan_pages(provider, o, stop, run).await;
        if result.is_err() {
            sqlx::query("UPDATE sync_runs SET status='incomplete' WHERE id=?")
                .bind(run)
                .execute(&self.db)
                .await?;
        }
        result
    }
    async fn scan_pages(
        &self,
        p: &Provider,
        o: &Options,
        stop: &AtomicBool,
        run: i64,
    ) -> Result<()> {
        let account = &p.data.account;
        for (page, posts) in p.data.posts.chunks(100).enumerate() {
            self.writable()?;
            let mut tx = self.db.begin().await?;
            let latest: i64 = sqlx::query_scalar("SELECT max(id) FROM sync_runs WHERE account=?")
                .bind(account)
                .fetch_one(&mut *tx)
                .await?;
            ensure!(latest == run, "A newer scan has started");
            for post in posts {
                ensure!(
                    !stop.load(Ordering::Relaxed),
                    "Scan paused. Files retained."
                );
                sqlx::query("INSERT INTO favorites(account,post_id,record,last_seen) VALUES(?,?,?,?) ON CONFLICT(account,post_id) DO UPDATE SET active=1,record=excluded.record,last_seen=excluded.last_seen")
                    .bind(account).bind(post.id).bind(serde_json::to_string(post)?).bind(run).execute(&mut *tx).await?;
                let hashes:Vec<Vec<u8>>=sqlx::query_scalar("SELECT DISTINCT local_hash FROM transfers JOIN media ON media.sha256=transfers.local_hash WHERE account=? AND post_id=? AND status='done' AND digest IN (?,?)")
                    .bind(account).bind(post.id).bind(&post.original.checksum).bind(post.sample.as_ref().map(|s|&s.checksum)).fetch_all(&mut *tx).await?;
                for hash in hashes {
                    refresh_tags(&mut tx, &hash, Some(post.normalized_tags()?)).await?;
                }
                if !post.matches(o) {
                    continue;
                }
                let (variant, asset) = post.asset(o.sample);
                sqlx::query("INSERT INTO transfers(account,post_id,variant,filename,size,digest) VALUES(?,?,?,?,?,?) ON CONFLICT(account,post_id,variant,digest) DO NOTHING")
                    .bind(account).bind(post.id).bind(variant).bind(post.filename(o)?).bind(asset.size as i64).bind(&asset.checksum).execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE sync_runs SET page=?,seen=seen+? WHERE id=?")
                .bind(page as i64 + 1)
                .bind(posts.len() as i64)
                .bind(run)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
        }
        self.writable()?;
        ensure!(!stop.load(Ordering::Relaxed), "Scan paused");
        let mut tx = self.db.begin().await?;
        let latest: i64 = sqlx::query_scalar("SELECT max(id) FROM sync_runs WHERE account=?")
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
        ensure!(latest == run, "Newer scan started");
        sqlx::query("UPDATE favorites SET active=0 WHERE account=? AND last_seen<?")
            .bind(account)
            .bind(run)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE sync_runs SET status='complete' WHERE id=?")
            .bind(run)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
    pub async fn summary(&self) -> Result<String> {
        let jobs: Vec<(String, i64)> =
            sqlx::query_as("SELECT status,count(*) FROM transfers GROUP BY status")
                .fetch_all(&self.db)
                .await?;
        let recent: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT filename,status,detail FROM transfers ORDER BY status='done',id DESC LIMIT 25",
        )
        .fetch_all(&self.db)
        .await?;
        let history: Vec<(String, String, String, i64)> = sqlx::query_as(
            "SELECT account,started,status,seen FROM sync_runs ORDER BY id DESC LIMIT 5",
        )
        .fetch_all(&self.db)
        .await?;
        let mut lines = vec![
            jobs.iter()
                .map(|(s, n)| format!("{n} {s}"))
                .collect::<Vec<_>>()
                .join("   ·   "),
        ];
        lines.extend(
            recent
                .into_iter()
                .map(|(name, state, error)| format!("{state}    {name}   {error}")),
        );
        lines.push("\nScan history (UTC)".into());
        lines.extend(
            history
                .into_iter()
                .map(|(a, t, s, n)| format!("{t}    {a}    {s}    {n} posts")),
        );
        Ok(lines.join("\n"))
    }

    pub async fn repair(&self, p: &Provider, stop: &AtomicBool) -> Result<()> {
        self.writable()?;
        let completed: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT id,filename,digest FROM transfers WHERE status='done' AND account=?",
        )
        .bind(&p.data.account)
        .fetch_all(&self.db)
        .await?;
        for (id, name, digest) in completed {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            self.writable()?;
            ensure!(valid_relative(Path::new(&name)), "Invalid stored path");
            let path = self.root.join(&name);
            let (next, msg) = if !path.try_exists()? {
                (name, "Missing file queued for recovery")
            } else if present(&path) && hex_digest(&path, p.session.is_some())? == digest {
                continue;
            } else {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .context("Unsupported name")?;
                ensure!(
                    ext.bytes().all(|c| c.is_ascii_alphanumeric()),
                    "Invalid extension"
                );
                (
                    format!("recovered-{id}.{ext}"),
                    "Existing file differs. Recovery will use a separate path.",
                )
            };
            sqlx::query("UPDATE transfers SET status='queued',filename=?,detail=? WHERE id=?")
                .bind(next)
                .bind(msg)
                .bind(id)
                .execute(&self.db)
                .await?;
        }
        Ok(())
    }

    pub async fn transfer(
        &self,
        p: &Provider,
        stop: &AtomicBool,
        notify: impl Fn(String),
    ) -> Result<()> {
        self.writable()?;
        let mut after = 0;
        loop {
            let job:Option<JobRow>=sqlx::query_as("SELECT t.id,t.filename,t.digest,t.variant,t.size,f.record FROM transfers t JOIN favorites f USING(account,post_id) WHERE t.account=? AND t.id>? AND t.status!='done' AND f.active=1 ORDER BY t.id LIMIT 1").bind(&p.data.account).bind(after).fetch_optional(&self.db).await?;
            let Some((id, mut name, digest, variant, size, record)) = job else {
                break;
            };
            let post: Post = serde_json::from_str(&record)?;
            let (kind, asset) = post.asset(variant == "sample");
            after = id;
            if asset.checksum != digest || kind != variant || asset.size != size as u64 {
                continue;
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            self.writable()?;
            let result = async {
                let existing: Option<String> = if p.session.is_some() {
                    sqlx::query_scalar(
                        "SELECT filename FROM transfers WHERE digest=? AND status='done' LIMIT 1",
                    )
                    .bind(&digest)
                    .fetch_optional(&self.db)
                    .await?
                } else {
                    sqlx::query_scalar("SELECT path FROM media WHERE lower(hex(sha256))=?")
                        .bind(&digest)
                        .fetch_optional(&self.db)
                        .await?
                };
                if let Some(other) = existing
                    && valid_relative(Path::new(&other))
                {
                    let path = self.root.join(&other);
                    if present(&path) && hex_digest(&path, p.session.is_some())? == digest {
                        name = other;
                    }
                }
                let path = copy_verified(&self.root, p, asset, &name, stop, &notify).await?;
                self.import(vec![path.clone()]).await?;
                let hash = fingerprint(&path)?;
                let mut tx = self.db.begin().await?;
                refresh_tags(&mut tx,&hash,Some(post.normalized_tags()?)).await?;
                sqlx::query("UPDATE transfers SET local_hash=?,status='done',detail='',filename=? WHERE id=?")
                    .bind(hash).bind(&name).bind(id).execute(&mut *tx).await?;
                tx.commit().await?;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if result.is_ok() {
                continue;
            }
            let state = transfer_state(&result, stop);
            let detail = result
                .as_ref()
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_default();
            sqlx::query("UPDATE transfers SET status=?,detail=?,filename=? WHERE id=?")
                .bind(state)
                .bind(detail)
                .bind(name)
                .bind(id)
                .execute(&self.db)
                .await?;
            if state == "paused" {
                return result;
            }
        }
        Ok(())
    }
}

fn transfer_state(result: &Result<()>, stop: &AtomicBool) -> &'static str {
    if result.is_ok() {
        "done"
    } else if stop.load(Ordering::Relaxed)
        || result.as_ref().is_err_and(|e| {
            e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.raw_os_error() == Some(28))
        })
    {
        "paused"
    } else {
        "failed"
    }
}
async fn copy_verified(
    root: &Path,
    provider: &Provider,
    a: &Asset,
    name: &str,
    stop: &AtomicBool,
    progress: &impl Fn(String),
) -> Result<PathBuf> {
    let relative = Path::new(name);
    ensure!(valid_relative(relative), "Invalid output path");
    let source = provider.root.join(&a.name);
    if provider.session.is_none() {
        ensure!(
            valid_relative(Path::new(&a.name))
                && present(&source)
                && source.metadata()?.len() == a.size,
            "Source missing or changed"
        );
    }
    let dest = root.join(relative);
    let matches = |path: &Path| -> Result<bool> {
        Ok(present(path)
            && path.metadata()?.len() == a.size
            && hex_digest(path, provider.session.is_some())? == a.checksum)
    };
    if dest.try_exists()? {
        ensure!(matches(&dest)?, "Destination exists with different content");
        return Ok(dest);
    }
    let mut folder = root.to_owned();
    for part in relative.parent().context("Missing parent")?.components() {
        folder.push(part);
        if !folder.try_exists()? {
            fs::create_dir(&folder)?;
        }
        ensure!(
            folder.canonicalize()? == folder && folder.is_dir(),
            "Invalid destination directory"
        );
    }
    let mut tmp = NamedTempFile::new_in(&folder)?;
    if let Some(session) = &provider.session {
        session.save(a, tmp.as_file_mut(), stop, progress).await?;
    } else {
        let mut file = File::open(source)?;
        let mut buffer = [0; 65536];
        let start = std::time::Instant::now();
        loop {
            if stop.load(Ordering::Relaxed) {
                bail!("Transfer paused");
            }
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            write_chunk(&mut tmp, &buffer[..n])?;
            let bytes = tmp.stream_position()?;
            ensure!(bytes <= a.size, "Source changed");
            progress(format!(
                "{name}    {}%    {:.1} MiB/s",
                bytes.saturating_mul(100) / a.size,
                bytes as f64 / start.elapsed().as_secs_f64().max(0.001) / 1048576.
            ));
        }
    }
    tmp.as_file().sync_all()?;
    ensure!(matches(tmp.path())?, "Size or checksum mismatch");
    tmp.persist_noclobber(&dest)?;
    Ok(dest)
}

fn write_chunk(file: &mut impl Write, bytes: &[u8]) -> Result<()> {
    file.write_all(bytes)
        .context("Failed to write temporary media")
}

fn hex_digest(path: &Path, remote: bool) -> Result<String> {
    use sha2::{Digest, Sha256};
    if remote {
        let mut digest = md5::Md5::new();
        std::io::copy(&mut File::open(path)?, &mut digest)?;
        return Ok(format!("{:x}", digest.finalize()));
    }
    let mut digest = Sha256::new();
    std::io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Result<(tempfile::TempDir, Provider)> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("one.png");
        fs::write(&path, vec![42u8; 160000])?;
        let post = Post {
            id: 6,
            rating: "s".into(),
            tags: BTreeMap::from([
                ("artist".into(), vec!["A/B".into()]),
                ("general".into(), vec!["sky".into()]),
            ]),
            original: Asset {
                name: "one.png".into(),
                size: 160000,
                checksum: hex_digest(&path, false)?,
            },
            sample: None,
        };
        let p = Provider {
            session: None,
            root: dir.path().into(),
            data: Manifest {
                account: "test".into(),
                posts: vec![post],
            },
        };
        Ok((dir, p))
    }
    #[tokio::test]
    async fn pause_restart_verify_repair_and_retain() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let stop = AtomicBool::new(false);
        let opts = Options::default();
        db.reconcile(&p, &opts, &stop).await?;
        assert!(
            db.transfer(&p, &stop, |_| stop.store(true, Ordering::Relaxed))
                .await
                .is_err()
        );
        let target = dir.path().join("6 - A_B.png");
        assert!(!target.exists());
        stop.store(false, Ordering::Relaxed);
        db.db.close().await;
        let db = super::super::open(dir.path()).await?;
        fs::write(p.root.join("one.png"), vec![1u8; 160000])?;
        db.transfer(&p, &stop, |_| {}).await?;
        assert!(db.summary().await?.contains("checksum mismatch"));
        assert!(!target.exists());
        fs::write(p.root.join("one.png"), vec![42u8; 160000])?;
        db.transfer(&p, &stop, |_| {}).await?;
        assert!(target.exists());
        assert_eq!(db.list().await?[0].tags.len(), 2);
        p.data.posts[0]
            .tags
            .insert("general".into(), vec!["Changed Tag".into()]);
        db.reconcile(&p, &opts, &stop).await?;
        assert!(
            db.list().await?[0]
                .tags
                .contains(&("general".into(), "changed_tag".into()))
        );
        assert_eq!(fs::read(&target)?, vec![42u8; 160000]);
        fs::remove_file(&target)?;
        db.repair(&p, &stop).await?;
        db.transfer(&p, &stop, |_| {}).await?;
        assert!(target.exists());
        let mut old = p.data.posts[0].clone();
        old.id = 1;
        p.data.posts = vec![old];
        stop.store(true, Ordering::Relaxed);
        assert!(db.reconcile(&p, &opts, &stop).await.is_err());
        let active = || {
            sqlx::query_scalar::<_, i64>("SELECT post_id FROM favorites WHERE active=1")
                .fetch_all(&db.db)
        };
        assert_eq!(active().await?, vec![6]);
        stop.store(false, Ordering::Relaxed);
        db.reconcile(&p, &opts, &stop).await?;
        assert_eq!(active().await?, vec![1]);
        assert!(target.exists());
        Ok(())
    }
    #[test]
    fn short_write_then_disk_full_pauses_the_job() -> Result<()> {
        struct FullDisk(bool);
        impl Write for FullDisk {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.0 {
                    return Err(std::io::Error::from_raw_os_error(28));
                }
                self.0 = true;
                Ok(buf.len().min(7))
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let disk_full = write_chunk(&mut FullDisk(false), &[0; 256]);
        assert_eq!(
            transfer_state(&disk_full, &AtomicBool::new(false)),
            "paused"
        );
        let mut original = std::io::Cursor::new(Vec::new());
        write_chunk(&mut original, b"unchanged")?;
        assert_eq!(original.into_inner(), b"unchanged");
        Ok(())
    }

    #[test]
    fn filter_safe_names_and_export() -> Result<()> {
        let disk_full = Err(std::io::Error::from_raw_os_error(28).into());
        assert_eq!(
            transfer_state(&disk_full, &AtomicBool::new(false)),
            "paused"
        );
        let (dir, p) = fixture()?;
        let mut o = Options {
            tags: "sky -sea".into(),
            ext: "png".into(),
            template: "{artist}/{id}.{ext}".into(),
            ..Default::default()
        };
        assert!(p.preview(&o)?.contains("A_B/6.png"));
        let dest = dir.path().join("export.json");
        p.export(&dest, &o)?;
        assert!(p.export(&dest, &o).is_err());
        o.template = "../{id}.{ext}".into();
        assert!(p.preview(&o).is_err());
        o.max_bytes = 500;
        assert!(p.preview(&o)?.contains("0 files"));
        Ok(())
    }
    #[tokio::test]
    async fn interrupted_second_page_never_infers_removal() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let stop = AtomicBool::new(false);
        db.reconcile(&p, &Options::default(), &stop).await?;
        let post = p.data.posts[0].clone();
        p.data.posts = (7..108).map(|id| Post { id, ..post.clone() }).collect();
        p.data.posts.last_mut().unwrap().original.name = "bad.xyz".into();
        assert!(db.reconcile(&p, &Options::default(), &stop).await.is_err());
        let row:(i64,i64,i64)=sqlx::query_as("SELECT page,(SELECT count(*) FROM transfers),(SELECT active FROM favorites WHERE post_id=6) FROM sync_runs ORDER BY id DESC LIMIT 1").fetch_one(&db.db).await?;
        assert_eq!(row, (1, 101, 1));
        Ok(())
    }
}

//! Offline provider adapter and durable favorite reconciliation.
//! All file and provider operations run on the transfer worker.
#[path = "provider.rs"]
mod provider;
use super::{Library, fingerprint, online, present, refresh_tags, valid_relative};
use anyhow::{Context, Result, bail, ensure};
pub use provider::remote;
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
fn no(b: &bool) -> bool {
    !b
}
/// Remote tag groups that credit a process rather than a person.
const NOT_ARTISTS: [&str; 5] = [
    "avoid_posting",
    "conditional_dnp",
    "epilepsy_warning",
    "sound_warning",
    "third-party_edit",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Post {
    id: i64,
    rating: String,
    tags: BTreeMap<String, Vec<String>>,
    original: Asset,
    #[serde(default)]
    sample: Option<Asset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    score: Option<i64>,
    /// ISO date of the post.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    /// Still a favorite, with no file offered by the provider.
    #[serde(default, skip_serializing_if = "no")]
    unavailable: bool,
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
    /// Newest favorites only. Absent posts say nothing about removals.
    pub quick: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Sidecar {
    #[default]
    Off,
    Beside,
    Folder,
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Options {
    pub skip_images: bool,
    pub skip_gifs: bool,
    pub skip_videos: bool,
    /// Leave provider tags as first downloaded.
    pub keep_tags: bool,
    pub sidecar: Sidecar,
    /// Write tags into downloaded images.
    pub embed: bool,
    pub sample: bool,
    pub rating: String,
    pub tags: String,
    pub ext: String,
    pub max_bytes: u64,
    pub template: String,
}

/// Show what a template produces without touching any file.
pub fn example(template: &str) -> Result<String> {
    Post {
        id: 4821930,
        rating: "s".into(),
        tags: BTreeMap::from([
            ("artist".into(), vec!["emberfall".into()]),
            ("general".into(), vec!["horns".into(), "sunset".into()]),
        ]),
        original: Asset {
            name: "example.png".into(),
            size: 1,
            checksum: String::new(),
        },
        sample: None,
        score: None,
        created: Some("2026-04-18".into()),
        unavailable: false,
    }
    .filename(&Options {
        template: template.into(),
        ..Default::default()
    })
}

pub const PART: &str = ".dragonstash-part-";
/// Named by checksum so a later run continues the same bytes.
const RESUME: &str = ".dragonstash-resume-";

#[derive(Clone, Debug)]
pub struct Transfer {
    pub id: i64,
    pub name: String,
    pub size: u64,
    pub status: String,
    pub detail: String,
}
#[derive(Clone, Debug)]
pub struct Run {
    pub account: String,
    pub started: String,
    pub status: String,
    pub seen: i64,
    pub quick: bool,
    pub fresh: i64,
    pub updated: i64,
    pub saved: i64,
    pub detail: String,
}
#[derive(Clone, Debug)]
pub struct Progress {
    pub id: i64,
    /// Path inside the stash.
    pub name: String,
    pub bytes: u64,
    pub total: u64,
    /// Position in this run.
    pub file: i64,
    pub files: i64,
    pub speed: f64,
}

fn supported(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "gif" | "mp4" | "webm" | "avif"
            )
        })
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
        let skip = match super::kind(Path::new(&a.name)) {
            super::Kind::Image => o.skip_images,
            super::Kind::Gif => o.skip_gifs,
            super::Kind::Video => o.skip_videos,
        };
        !self.unavailable
            && !skip
            && (o.max_bytes == 0 || a.size <= o.max_bytes)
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
    pub fn filename(&self, o: &Options) -> Result<String> {
        let (_, asset) = self.asset(o.sample);
        let ext = Path::new(&asset.name)
            .extension()
            .and_then(|e| e.to_str())
            .context("Missing extension")?
            .to_ascii_lowercase();
        ensure!(supported(&asset.name), "Unsupported media extension");
        let artist = safe(
            &self
                .tags
                .get("artist")
                .map(|v| {
                    v.iter()
                        .filter(|a| !NOT_ARTISTS.contains(&a.as_str()))
                        .map(String::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "unknown_artist".into()),
        );
        let date = |range: std::ops::Range<usize>| {
            self.created
                .as_deref()
                .and_then(|d| d.get(range))
                .filter(|d| d.bytes().all(|b| b.is_ascii_digit()))
                .unwrap_or("undated")
        };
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
            .replace("{year}", date(0..4))
            .replace("{month}", date(5..7))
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
    pub fn account(&self) -> &str {
        &self.data.account
    }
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
            quick: false,
        })
    }
    #[cfg(test)]
    fn preview(&self, o: &Options) -> Result<String> {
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
}

type JobRow = (i64, String, String, String, i64, String);
impl Library {
    pub fn writable(&self) -> Result<()> {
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
        // Only one scan per account can advance, so older ones have died.
        sqlx::query(
            "UPDATE sync_runs SET status='interrupted' WHERE account=? AND status='running'",
        )
        .bind(account)
        .execute(&self.db)
        .await?;
        let run = sqlx::query("INSERT INTO sync_runs(account,quick) VALUES(?,?)")
            .bind(account)
            .bind(provider.quick)
            .execute(&self.db)
            .await?
            .last_insert_rowid();
        let result = self.scan_pages(provider, o, stop, run).await;
        if let Err(e) = &result {
            sqlx::query("UPDATE sync_runs SET status='incomplete',detail=? WHERE id=?")
                .bind(format!("{e:#}"))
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
            let (mut fresh, mut updated, mut saved) = (0, 0, 0);
            for post in posts {
                ensure!(
                    !stop.load(Ordering::Relaxed),
                    "Scan paused. Files retained."
                );
                let record = serde_json::to_string(post)?;
                let known: Option<(String, bool)> = sqlx::query_as(
                    "SELECT record,active FROM favorites WHERE account=? AND post_id=?",
                )
                .bind(account)
                .bind(post.id)
                .fetch_optional(&mut *tx)
                .await?;
                match &known {
                    Some((old, true)) => updated += (*old != record && !post.unavailable) as i64,
                    _ => fresh += 1,
                }
                // A withdrawn file must not erase the record of a local copy.
                sqlx::query("INSERT INTO favorites(account,post_id,record,last_seen) VALUES(?,?,?,?) ON CONFLICT(account,post_id) DO UPDATE SET active=1,record=CASE WHEN ? THEN record ELSE excluded.record END,last_seen=excluded.last_seen")
                    .bind(account).bind(post.id).bind(record).bind(run).bind(post.unavailable).execute(&mut *tx).await?;
                let hashes:Vec<Vec<u8>>=sqlx::query_scalar("SELECT DISTINCT local_hash FROM transfers JOIN media ON media.sha256=transfers.local_hash WHERE account=? AND post_id=? AND status='done' AND digest IN (?,?)")
                    .bind(account).bind(post.id).bind(&post.original.checksum).bind(post.sample.as_ref().map(|s|&s.checksum)).fetch_all(&mut *tx).await?;
                saved += !hashes.is_empty() as i64;
                for hash in hashes.iter().filter(|_| !o.keep_tags) {
                    refresh_tags(&mut tx, hash, Some(post.normalized_tags()?)).await?;
                }
                if !post.matches(o) {
                    continue;
                }
                let (variant, asset) = post.asset(o.sample);
                sqlx::query("INSERT INTO transfers(account,post_id,variant,filename,size,digest) VALUES(?,?,?,?,?,?) ON CONFLICT(account,post_id,variant,digest) DO NOTHING")
                    .bind(account).bind(post.id).bind(variant).bind(post.filename(o)?).bind(asset.size as i64).bind(&asset.checksum).execute(&mut *tx).await?;
            }
            sqlx::query("UPDATE sync_runs SET page=?,seen=seen+?,fresh=fresh+?,updated=updated+?,saved=saved+? WHERE id=?")
                .bind(page as i64 + 1)
                .bind(posts.len() as i64)
                .bind(fresh)
                .bind(updated)
                .bind(saved)
                .bind(run)
                .execute(&mut *tx)
                .await?;
            tx.commit().await?;
            if p.quick && fresh == 0 {
                break;
            }
        }
        self.writable()?;
        ensure!(!stop.load(Ordering::Relaxed), "Scan paused");
        let mut tx = self.db.begin().await?;
        let latest: i64 = sqlx::query_scalar("SELECT max(id) FROM sync_runs WHERE account=?")
            .bind(account)
            .fetch_one(&mut *tx)
            .await?;
        ensure!(latest == run, "Newer scan started");
        if !p.quick {
            sqlx::query("UPDATE favorites SET active=0 WHERE account=? AND last_seen<?")
                .bind(account)
                .bind(run)
                .execute(&mut *tx)
                .await?;
        }
        sqlx::query("UPDATE sync_runs SET status='complete' WHERE id=?")
            .bind(run)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }
    async fn recorded(&self, account: &str, o: &Options) -> Result<Vec<Post>> {
        let rows: Vec<String> = sqlx::query_scalar(
            "SELECT record FROM favorites WHERE account=? AND active=1 ORDER BY post_id",
        )
        .bind(account)
        .fetch_all(&self.db)
        .await?;
        let mut posts: Vec<Post> = rows
            .iter()
            .map(|r| serde_json::from_str(r))
            .collect::<Result<_, _>>()?;
        posts.retain(|p| p.matches(o));
        Ok(posts)
    }
    /// Files and bytes the current filters would archive in total.
    pub async fn estimate(&self, account: &str, o: &Options) -> Result<(usize, u64)> {
        let posts = self.recorded(account, o).await?;
        Ok((
            posts.len(),
            posts.iter().map(|p| p.asset(o.sample).1.size).sum(),
        ))
    }
    pub async fn export(&self, account: &str, dest: &Path, o: &Options) -> Result<usize> {
        let posts = self.recorded(account, o).await?;
        let mut tmp = NamedTempFile::new_in(dest.parent().context("Choose an export directory")?)?;
        serde_json::to_writer_pretty(tmp.as_file_mut(), &posts)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(dest)
            .context("Choose a new file name for this export")?;
        Ok(posts.len())
    }
    /// Posts already recorded, so a quick scan knows where to stop.
    pub async fn known(&self, account: &str) -> Result<HashSet<i64>> {
        Ok(
            sqlx::query_scalar("SELECT post_id FROM favorites WHERE account=? AND active=1")
                .bind(account)
                .fetch_all(&self.db)
                .await?
                .into_iter()
                .collect(),
        )
    }
    /// Known files that are gone and waiting to be downloaded again.
    pub async fn returning(&self) -> Result<HashSet<PathBuf>> {
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT m.path FROM transfers t JOIN media m ON m.path=t.filename
             WHERE t.status NOT IN ('done','held')",
        )
        .fetch_all(&self.db)
        .await?;
        Ok(names.into_iter().map(PathBuf::from).collect())
    }
    pub async fn counts(&self) -> Result<Vec<(String, i64)>> {
        if !self.organized {
            return Ok(vec![]);
        }
        Ok(sqlx::query_as(
            "SELECT status,count(*) FROM transfers WHERE hidden=0 GROUP BY status ORDER BY status",
        )
        .fetch_all(&self.db)
        .await?)
    }
    pub async fn queue(&self, status: &str, limit: i64) -> Result<Vec<Transfer>> {
        if !self.organized {
            return Ok(vec![]);
        }
        let rows: Vec<(i64, String, i64, String, String)> = sqlx::query_as(
            "SELECT id,filename,size,status,detail FROM transfers WHERE hidden=0 AND (?1='' OR status=?1)
             ORDER BY status='done',priority DESC,CASE WHEN status='done' THEN -id ELSE id END LIMIT ?2",
        )
        .bind(status)
        .bind(limit)
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, size, status, detail)| Transfer {
                id,
                name,
                size: size as u64,
                status,
                detail,
            })
            .collect())
    }
    pub async fn history(&self, limit: i64) -> Result<Vec<Run>> {
        if !self.organized {
            return Ok(vec![]);
        }
        type Row = (String, String, String, i64, bool, i64, i64, i64, String);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT account,started,status,seen,quick,fresh,updated,saved,detail FROM sync_runs WHERE status<>'browser' ORDER BY id DESC LIMIT ?",
        )
        .bind(limit)
        .fetch_all(&self.db)
        .await?;
        Ok(rows
            .into_iter()
            .map(|r| Run {
                account: r.0,
                started: r.1,
                status: r.2,
                seen: r.3,
                quick: r.4,
                fresh: r.5,
                updated: r.6,
                saved: r.7,
                detail: r.8,
            })
            .collect())
    }
    /// Held jobs stay out of automatic runs until resumed.
    pub async fn hold(&self, id: i64) -> Result<()> {
        self.writable()?;
        sqlx::query("UPDATE transfers SET status='held',detail='' WHERE id=? AND status<>'done'")
            .bind(id)
            .execute(&self.db)
            .await?;
        Ok(())
    }
    /// Queue one job at the front, or every failed job.
    pub async fn retry(&self, id: Option<i64>) -> Result<()> {
        self.writable()?;
        if let Some(id) = id {
            sqlx::query("UPDATE transfers SET status='queued',detail='',priority=(SELECT max(priority)+1 FROM transfers) WHERE id=? AND status<>'done'").bind(id)
        } else {
            sqlx::query("UPDATE transfers SET status='queued',detail='' WHERE status='failed'")
        }
        .execute(&self.db)
        .await?;
        Ok(())
    }
    pub async fn clear_done(&self) -> Result<()> {
        self.writable()?;
        sqlx::query("UPDATE transfers SET hidden=1 WHERE status='done'")
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// Priority that puts a job before everything already waiting.
    async fn front(&self) -> Result<i64> {
        Ok(
            sqlx::query_scalar("SELECT coalesce(max(priority),0)+1 FROM transfers")
                .fetch_one(&self.db)
                .await?,
        )
    }
    /// Queue downloaded favorites whose file is gone, ahead of new ones.
    /// Looks only at whether files exist, so it is cheap enough for every sync.
    pub async fn restore_missing(&self, account: &str, stop: &AtomicBool) -> Result<usize> {
        self.writable()?;
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT t.id,t.filename FROM transfers t JOIN favorites f USING(account,post_id)
             WHERE t.account=? AND t.status='done' AND f.active=1",
        )
        .bind(account)
        .fetch_all(&self.db)
        .await?;
        let mut lost = vec![];
        for (id, name) in rows {
            if stop.load(Ordering::Relaxed) {
                return Ok(0);
            }
            ensure!(valid_relative(Path::new(&name)), "Invalid stored path");
            if !self.root.join(&name).try_exists()? {
                lost.push(id);
            }
        }
        // A share that vanished during the check looks like missing files.
        self.writable()?;
        let front = self.front().await?;
        let mut tx = self.db.begin().await?;
        for id in &lost {
            sqlx::query("UPDATE transfers SET status='queued',hidden=0,priority=?,detail='Missing file queued for recovery' WHERE id=? AND status='done'")
                .bind(front)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(lost.len())
    }
    pub async fn repair(&self, p: &Provider, stop: &AtomicBool) -> Result<()> {
        self.writable()?;
        let completed: Vec<(i64, String, String, Option<Vec<u8>>)> = sqlx::query_as(
            "SELECT id,filename,digest,local_hash FROM transfers WHERE status='done' AND account=?",
        )
        .bind(&p.data.account)
        .fetch_all(&self.db)
        .await?;
        let front = self.front().await?;
        for (id, name, digest, local) in completed {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            self.writable()?;
            ensure!(valid_relative(Path::new(&name)), "Invalid stored path");
            let path = self.root.join(&name);
            let (next, msg) = if !path.try_exists()? {
                (name, "Missing file queued for recovery")
            } else if intact(&path, &digest, local.as_deref(), p.session.is_some())? {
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
            sqlx::query(
                "UPDATE transfers SET status='queued',hidden=0,priority=?,filename=?,detail=? WHERE id=?",
            )
            .bind(front)
            .bind(next)
            .bind(msg)
            .bind(id)
            .execute(&self.db)
            .await?;
        }
        Ok(())
    }

    /// Write current tags into downloaded images whose block is missing or old.
    /// Imported files change only when listed in `only`, which also writes
    /// files again that seem up to date. Returns written and skipped files.
    pub async fn embed(
        &self,
        stop: &AtomicBool,
        only: Option<&[i64]>,
        report: impl Fn((usize, usize)),
    ) -> Result<(usize, usize, Option<String>)> {
        use sha2::{Digest, Sha256};
        type Row = (
            i64,
            String,
            Vec<u8>,
            String,
            Option<String>,
            Option<i64>,
            Option<String>,
            String,
        );
        self.writable()?;
        let list = only.map(serde_json::to_string).transpose()?;
        // Keep single-download writes indexed by media ID, even in a large stash.
        let filter = if only.is_some() {
            "m.id IN (SELECT value FROM json_each(?2))"
        } else {
            "?2 IS NULL AND t.id IS NOT NULL"
        };
        let total = match only {
            Some(ids) => ids.len(),
            None => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT count(*) FROM media m WHERE EXISTS
                 (SELECT 1 FROM transfers WHERE local_hash=m.sha256 AND status='done')",
                )
                .fetch_one(&self.db)
                .await? as usize
            }
        };
        let mut processed = 0;
        let query = format!(
            "SELECT m.id,m.path,m.sha256,m.embedded,t.account,t.post_id,t.digest,
             (SELECT coalesce(json_group_array(json_array(category,name)),'[]') FROM
              (SELECT category,name FROM media_tags JOIN tags ON tags.id=tag_id
               WHERE media_id=m.id AND category<>'personal' ORDER BY category,name))
             FROM media m LEFT JOIN transfers t ON t.id=
              (SELECT max(id) FROM transfers WHERE local_hash=m.sha256 AND status='done')
             WHERE m.id>?1 AND {filter} ORDER BY m.id LIMIT 256"
        );
        let (mut after, mut written, mut skipped) = (0, 0, 0);
        let mut first_skip = None;
        loop {
            let rows: Vec<Row> = sqlx::query_as(&query)
                .bind(after)
                .bind(&list)
                .fetch_all(&self.db)
                .await?;
            let Some(last) = rows.last() else {
                report((processed, total));
                return Ok((written, skipped, first_skip));
            };
            after = last.0;
            for (id, name, hash, mark, account, post, checksum, tags) in rows {
                if stop.load(Ordering::Relaxed) {
                    return Ok((written, skipped, first_skip));
                }
                report((processed, total));
                processed += 1;
                let facts = crate::embed::Facts {
                    tags: serde_json::from_str(&tags)?,
                    post,
                    link: account
                        .filter(|a| a.starts_with("e621:"))
                        .zip(post)
                        .map(|(_, post)| format!("https://e621.net/posts/{post}")),
                    checksum,
                };
                // Legacy video marks could mean "skipped" rather than "written".
                let version = if super::kind(Path::new(&name)) == super::Kind::Video {
                    "v1:"
                } else {
                    ""
                };
                let next = format!("{version}{:x}", Sha256::digest(facts.block(true)));
                if next == mark && only.is_none() {
                    continue;
                }
                self.writable()?;
                ensure!(valid_relative(Path::new(&name)), "Invalid stored path");
                let path = self.root.join(&name);
                let new = match rewrite(&path, &facts, &hash)? {
                    Rewrite::Written(hash) => hash,
                    Rewrite::Skipped(reason) => {
                        skipped += 1;
                        first_skip.get_or_insert_with(|| format!("{reason} ({name})"));
                        continue;
                    }
                };
                let mut tx = self.db.begin().await?;
                if next == mark {
                    // The trigger keeps tags only while this value changes.
                    sqlx::query("UPDATE media SET embedded='' WHERE id=?")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                }
                sqlx::query("UPDATE transfers SET local_hash=? WHERE local_hash=?")
                    .bind(&new)
                    .bind(&hash)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE media SET sha256=?,embedded=? WHERE id=?")
                    .bind(&new)
                    .bind(next)
                    .bind(id)
                    .execute(&mut *tx)
                    .await?;
                tx.commit().await?;
                written += 1;
            }
        }
    }

    pub async fn transfer(
        &self,
        p: &Provider,
        o: &Options,
        stop: &AtomicBool,
        notify: impl Fn(Progress),
    ) -> Result<()> {
        self.writable()?;
        let attempt: i64 = sqlx::query_scalar("SELECT coalesce(max(attempt),0)+1 FROM transfers")
            .fetch_one(&self.db)
            .await?;
        let files: i64 = sqlx::query_scalar("SELECT count(*) FROM transfers t JOIN favorites f USING(account,post_id) WHERE t.account=? AND t.status NOT IN ('done','held') AND (f.active=1 OR f.wanted=1)")
            .bind(&p.data.account)
            .fetch_one(&self.db)
            .await?;
        let mut file = 0;
        let mut swept = HashSet::new();
        loop {
            let job:Option<JobRow>=sqlx::query_as("SELECT t.id,t.filename,t.digest,t.variant,t.size,f.record FROM transfers t JOIN favorites f USING(account,post_id) WHERE t.account=? AND t.attempt<? AND t.status NOT IN ('done','held') AND (f.active=1 OR f.wanted=1) ORDER BY t.priority DESC,t.id LIMIT 1").bind(&p.data.account).bind(attempt).fetch_optional(&self.db).await?;
            let Some((id, mut name, digest, variant, size, record)) = job else {
                break;
            };
            let post: Post = serde_json::from_str(&record)?;
            let (kind, asset) = post.asset(variant == "sample");
            file += 1;
            sqlx::query("UPDATE transfers SET attempt=? WHERE id=?")
                .bind(attempt)
                .bind(id)
                .execute(&self.db)
                .await?;
            if asset.checksum != digest || kind != variant || asset.size != size as u64 {
                continue;
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            self.writable()?;
            let result = async {
                let existing: Option<(String, Option<Vec<u8>>)> = if p.session.is_some() {
                    sqlx::query_as(
                        "SELECT filename,local_hash FROM transfers WHERE digest=? AND status='done' LIMIT 1",
                    )
                    .bind(&digest)
                    .fetch_optional(&self.db)
                    .await?
                } else {
                    sqlx::query_as("SELECT path,sha256 FROM media WHERE lower(hex(sha256))=?1 OR sha256=(SELECT local_hash FROM transfers WHERE digest=?1 AND status='done' LIMIT 1) LIMIT 1")
                        .bind(&digest)
                        .fetch_optional(&self.db)
                        .await?
                };
                let mut ready = None;
                if let Some((other, local)) = existing
                    && valid_relative(Path::new(&other))
                {
                    let path = self.root.join(&other);
                    if intact(&path, &digest, local.as_deref(), p.session.is_some())? {
                        name = other;
                        ready = Some(path);
                    }
                }
                let folder = ensure_folder(&self.root, Path::new(&name))?;
                if swept.insert(folder.clone()) {
                    sweep(&folder);
                }
                let start = std::time::Instant::now();
                let report = |bytes: u64| {
                    notify(Progress {
                        id,
                        name: name.clone(),
                        bytes,
                        total: asset.size,
                        file,
                        files: files.max(file),
                        speed: bytes as f64 / start.elapsed().as_secs_f64().max(0.001),
                    })
                };
                let path = match ready {
                    Some(path) => path,
                    None => copy_verified(&self.root, p, asset, &name, stop, &report).await?,
                };
                self.import_one(path.clone(), false, None).await?;
                let hash = fingerprint(&path)?;
                let mut tx = self.db.begin().await?;
                refresh_tags(&mut tx,&hash,Some(post.normalized_tags()?)).await?;
                // A fresh copy has no tag block yet.
                sqlx::query("UPDATE media SET embedded='' WHERE sha256=?")
                    .bind(&hash)
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("UPDATE transfers SET local_hash=?,status='done',detail='',filename=? WHERE id=?")
                    .bind(hash).bind(&name).bind(id).execute(&mut *tx).await?;
                tx.commit().await?;
                write_sidecar(&self.root, &name, &post, o.sidecar)
            }
            .await;
            if result.is_ok() {
                if o.embed {
                    let media: Option<i64> = sqlx::query_scalar(
                        "SELECT m.id FROM media m JOIN transfers t ON m.sha256=t.local_hash WHERE t.id=?",
                    ).bind(id).fetch_optional(&self.db).await?;
                    if let Some(media) = media {
                        self.embed(stop, Some(&[media]), |_| {}).await?;
                    }
                }
                continue;
            }
            let state = transfer_state(&result, stop);
            let detail = result
                .as_ref()
                .err()
                .map(|e| format!("{e:#}"))
                .unwrap_or_default();
            sqlx::query("UPDATE transfers SET status=CASE WHEN status='held' THEN status ELSE ? END,detail=?,filename=? WHERE id=?")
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

/// True if the file is what was downloaded, with or without our tag block.
fn intact(path: &Path, digest: &str, local: Option<&[u8]>, remote: bool) -> Result<bool> {
    if !present(path) {
        return Ok(false);
    }
    if let Some(local) = local
        && fingerprint(path)? == local
    {
        return Ok(true);
    }
    Ok(hex_digest(path, remote)? == digest)
}
/// Replace a file in one step and return its new hash. None leaves it alone,
/// because it was edited, is damaged, or has a format without tags.
enum Rewrite {
    Written(Vec<u8>),
    Skipped(String),
}

fn rewrite(path: &Path, facts: &crate::embed::Facts, hash: &[u8]) -> Result<Rewrite> {
    const LIMIT: u64 = 128 << 20;
    if !present(path) {
        return Ok(Rewrite::Skipped("Missing file".into()));
    }
    if facts.tags.is_empty() {
        return Ok(Rewrite::Skipped("No non-personal tags".into()));
    }
    let mut head = vec![];
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    (&mut file).take(12).read_to_end(&mut head)?;
    if meta.len() > LIMIT {
        return Ok(Rewrite::Skipped("Over 128 MiB".into()));
    }
    if crate::embed::kind(&head).is_none() {
        return Ok(Rewrite::Skipped("Unrecognized file format".into()));
    }
    let mut data = head;
    file.take(LIMIT).read_to_end(&mut data)?;
    if fingerprint(path)? != hash {
        // A crash after the last replacement leaves only the index behind.
        return Ok(if facts.written_in(&data) {
            Rewrite::Written(fingerprint(path)?)
        } else {
            Rewrite::Skipped("File changed outside DragonStash".into())
        });
    }
    let new = match facts.write(&data) {
        Ok(data) => data,
        Err(e) => return Ok(Rewrite::Skipped(format!("{e:#}"))),
    };
    let mut tmp = part(path.parent().context("Invalid output path")?)?;
    tmp.write_all(&new)?;
    let out = tmp.as_file();
    out.set_permissions(meta.permissions())?;
    out.set_modified(meta.modified()?)?;
    out.sync_all()?;
    let hash = fingerprint(tmp.path())?;
    tmp.persist(path)?;
    Ok(Rewrite::Written(hash))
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
// Metadata is a convenience copy. Never replace a file already there.
fn write_sidecar(root: &Path, name: &str, post: &Post, mode: Sidecar) -> Result<()> {
    let relative = match mode {
        Sidecar::Off => return Ok(()),
        Sidecar::Beside => Path::new(name).with_extension("json"),
        Sidecar::Folder => PathBuf::from(format!("metadata/{}.json", post.id)),
    };
    let dest = root.join(&relative);
    if dest.symlink_metadata().is_ok() {
        return Ok(());
    }
    let mut tmp = part(&ensure_folder(root, &relative)?)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), post)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(dest)
        .context("Cannot save JSON metadata")?;
    Ok(())
}
fn part(folder: &Path) -> std::io::Result<NamedTempFile> {
    tempfile::Builder::new().prefix(PART).tempfile_in(folder)
}
/// Remove partial files left by a crash. Recent ones may belong to another window.
fn sweep(folder: &Path) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let keep = if name.starts_with(PART) {
            3600
        } else if name.starts_with(RESUME) {
            7 * 86400
        } else {
            continue;
        };
        let old = entry
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok()?.elapsed().ok())
            .is_some_and(|age| age.as_secs() > keep);
        if old {
            let _ = fs::remove_file(entry.path());
        }
    }
}
/// Create missing parents one by one so links cannot lead outside the stash.
pub fn ensure_folder(root: &Path, relative: &Path) -> Result<PathBuf> {
    ensure!(valid_relative(relative), "Invalid output path");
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
    Ok(folder)
}

async fn copy_verified(
    root: &Path,
    provider: &Provider,
    a: &Asset,
    name: &str,
    stop: &AtomicBool,
    progress: &impl Fn(u64),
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
    let folder = ensure_folder(root, relative)?;
    if let Some(session) = &provider.session {
        use rustix::fs::{Mode, OFlags, open};
        let partial = folder.join(format!("{RESUME}{}", a.checksum));
        let mut file = File::from(open(
            &partial,
            OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        file.try_lock()
            .ok()
            .context("Another window is downloading this file")?;
        let saved = session.save(a, &mut file, stop, progress).await;
        if saved.is_err() && file.metadata()?.len() == 0 {
            fs::remove_file(&partial)?;
        }
        saved?;
        file.sync_all()?;
        if !matches(&partial)? {
            fs::remove_file(&partial)?;
            bail!("Size or checksum mismatch");
        }
        super::organize::rename(&partial, &dest)?;
        return Ok(dest);
    }
    let mut tmp = part(&folder)?;
    {
        let mut file = File::open(source)?;
        let mut buffer = [0; 65536];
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
            progress(bytes);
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
            score: Some(7),
            created: Some("2026-04-18T09:00:00".into()),
            unavailable: false,
        };
        let p = Provider {
            session: None,
            quick: false,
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
            db.transfer(&p, &opts, &stop, |_| stop.store(true, Ordering::Relaxed))
                .await
                .is_err()
        );
        let target = dir.path().join("6 - A_B.png");
        assert!(!target.exists());
        stop.store(false, Ordering::Relaxed);
        db.db.close().await;
        let db = super::super::open(dir.path()).await?;
        fs::write(p.root.join("one.png"), vec![1u8; 160000])?;
        db.transfer(&p, &opts, &stop, |_| {}).await?;
        assert!(
            db.queue("failed", 9).await?[0]
                .detail
                .contains("checksum mismatch")
        );
        assert!(!target.exists());
        fs::write(p.root.join("one.png"), vec![42u8; 160000])?;
        db.transfer(&p, &opts, &stop, |_| {}).await?;
        assert!(target.exists());
        assert_eq!(db.list().await?[0].tags.list().len(), 2);
        p.data.posts[0]
            .tags
            .insert("general".into(), vec!["Changed Tag".into()]);
        db.reconcile(&p, &opts, &stop).await?;
        assert!(
            db.list().await?[0]
                .tags
                .list()
                .contains(&("general", "changed_tag"))
        );
        assert_eq!(fs::read(&target)?, vec![42u8; 160000]);
        fs::remove_file(&target)?;
        db.repair(&p, &stop).await?;
        db.transfer(&p, &opts, &stop, |_| {}).await?;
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
        let (_dir, p) = fixture()?;
        let mut o = Options {
            tags: "sky -sea".into(),
            ext: "png".into(),
            template: "{artist}/{id}.{ext}".into(),
            ..Default::default()
        };
        assert!(p.preview(&o)?.contains("A_B/6.png"));
        o.template = "{year}/{month}/{id}.{ext}".into();
        assert!(p.preview(&o)?.contains("2026/04/6.png"));
        o.skip_images = true;
        assert!(p.preview(&o)?.contains("0 files"));
        o.skip_images = false;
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

    async fn child(dir: &str, source: &str) -> Result<()> {
        let db = super::super::open(Path::new(dir)).await?;
        let p = Provider::open(Path::new(source))?;
        let o = Options::default();
        let stop = AtomicBool::new(false);
        db.reconcile(&p, &o, &stop).await?;
        sqlx::query("INSERT INTO sync_runs(account) VALUES('test')")
            .execute(&db.db)
            .await?;
        // Die between writes, with no destructors or clean shutdown.
        db.transfer(&p, &o, &stop, |_| std::process::abort()).await
    }
    #[tokio::test]
    async fn killed_process_resumes_from_the_saved_queue() -> Result<()> {
        if let Ok(dir) = std::env::var("DRAGONSTASH_CRASH_STASH") {
            return child(&dir, &std::env::var("DRAGONSTASH_CRASH_SOURCE")?).await;
        }
        let (source, p) = fixture()?;
        fs::write(
            source.path().join("favorites.json"),
            serde_json::to_vec(&serde_json::json!({"account":"test","posts":p.data.posts}))?,
        )?;
        let dir = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "library::sync::tests::killed_process_resumes_from_the_saved_queue",
            ])
            .env("DRAGONSTASH_CRASH_STASH", dir.path())
            .env("DRAGONSTASH_CRASH_SOURCE", source.path())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()?;
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(6));
        let parts = || -> Result<Vec<PathBuf>> {
            Ok(fs::read_dir(dir.path())?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(PART))
                .collect())
        };
        let left = parts()?;
        assert_eq!(left.len(), 1);
        File::open(&left[0])?
            .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7200))?;
        let db = super::super::open(dir.path()).await?;
        assert!(db.list().await?.is_empty());
        assert_eq!(db.queue("queued", 9).await?.len(), 1);
        let stop = AtomicBool::new(false);
        let p = Provider::open(source.path())?;
        db.reconcile(&p, &Options::default(), &stop).await?;
        assert_eq!(db.history(9).await?[1].status, "interrupted");
        db.transfer(&p, &Options::default(), &stop, |_| {}).await?;
        assert!(parts()?.is_empty());
        let item = &db.list().await?[0];
        assert!(!item.missing);
        assert_eq!(
            item.post.as_ref().map(|p| (p.id, p.score)),
            Some((6, Some(7)))
        );
        Ok(())
    }

    #[tokio::test]
    async fn quick_scan_unavailable_posts_and_personal_data() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let stop = AtomicBool::new(false);
        let o = Options {
            sidecar: Sidecar::Folder,
            ..Default::default()
        };
        db.reconcile(&p, &o, &stop).await?;
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert!(dir.path().join("metadata/6.json").is_file());
        let id = db.list().await?[0].id;
        assert!(!db.list().await?[0].manually_imported);
        db.tag(&[id], "mine", true).await?;
        db.note(id, "note").await?;
        // Quick scans add posts and never conclude that others vanished.
        let first = p.data.posts[0].clone();
        p.data.posts = vec![Post {
            id: 2,
            ..first.clone()
        }];
        p.quick = true;
        db.reconcile(&p, &o, &stop).await?;
        assert_eq!(db.known("test").await?, HashSet::from([2, 6]));
        let run = &db.history(1).await?[0];
        assert!(run.quick && run.status == "complete" && run.fresh == 1);
        // A withdrawn file is still a favorite and keeps its saved record.
        p.quick = false;
        p.data.posts = vec![Post {
            unavailable: true,
            tags: BTreeMap::from([("general".into(), vec!["new".into()])]),
            ..first
        }];
        db.reconcile(&p, &o, &stop).await?;
        assert_eq!(db.known("test").await?, HashSet::from([6]));
        let item = &db.list().await?[0];
        assert!(!item.missing && item.note == "note");
        assert!(item.tags.list().contains(&("general", "new")));
        assert!(item.tags.list().contains(&("personal", "mine")));
        Ok(())
    }

    #[tokio::test]
    async fn reorganize_previews_then_moves_without_loss() -> Result<()> {
        let (_source, p) = fixture()?;
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let stop = AtomicBool::new(false);
        let mut o = Options {
            sidecar: Sidecar::Beside,
            ..Default::default()
        };
        db.reconcile(&p, &o, &stop).await?;
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert!(db.plan_moves(&o).await?.0.is_empty());
        o.template = "{artist}/{id}.{ext}".into();
        fs::create_dir(dir.path().join("A_B"))?;
        fs::write(dir.path().join("A_B/6.png"), b"unrelated")?;
        let (plan, skipped) = db.plan_moves(&o).await?;
        assert_eq!((plan.len(), skipped), (0, 1));
        fs::remove_file(dir.path().join("A_B/6.png"))?;
        let (plan, _) = db.plan_moves(&o).await?;
        assert!(dir.path().join("6 - A_B.png").exists());
        assert_eq!(db.apply_moves(&plan, &stop).await?, 1);
        assert_eq!(fs::read(dir.path().join("A_B/6.png"))?, vec![42u8; 160000]);
        assert!(dir.path().join("A_B/6.json").is_file());
        let item = &db.list().await?[0];
        assert!(!item.missing && item.path == Path::new("A_B/6.png"));
        db.repair(&p, &stop).await?;
        assert_eq!(db.queue("done", 9).await?.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn videos_receive_tags_during_transfer() -> Result<()> {
        for ext in ["mp4", "webm"] {
            let (_source, mut p) = fixture()?;
            let name = format!("movie.{ext}");
            let path = p.root.join(&name);
            let result = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-f", "lavfi", "-i", "color=s=64x64:d=0.2"])
                .arg(&path)
                .status();
            if result
                .as_ref()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return Ok(());
            }
            assert!(result?.success());
            p.data.posts[0].original = Asset {
                name,
                size: path.metadata()?.len(),
                checksum: hex_digest(&path, false)?,
            };
            let dir = tempfile::tempdir()?;
            let db = super::super::open(dir.path()).await?;
            let stop = AtomicBool::new(false);
            let opts = Options {
                embed: true,
                ..Options::default()
            };
            db.reconcile(&p, &opts, &stop).await?;
            db.transfer(&p, &opts, &stop, |_| {}).await?;
            let row = db.list().await?.remove(0);
            let target = dir.path().join(row.path);
            let found = crate::embed::read(&fs::read(&target)?)?.context("missing video XMP")?;
            assert!(found.keywords.iter().any(|tag| tag == "sky"));
            db.repair(&p, &stop).await?;
            assert!(db.queue("queued", 9).await?.is_empty());
            File::options()
                .write(true)
                .open(&target)?
                .set_len((128 << 20) + 1)?;
            let (written, skipped, reason) = db.embed(&stop, Some(&[row.id]), |_| {}).await?;
            assert_eq!((written, skipped), (0, 1));
            assert!(reason.unwrap().contains("128 MiB"));
        }
        Ok(())
    }

    #[tokio::test]
    async fn embedded_tags_follow_changes_and_pass_verification() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let file = p.root.join("one.png");
        let image =
            gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 40, 30)
                .unwrap();
        image.fill(0x123456ff);
        image.savev(&file, "png", &[])?;
        p.data.posts[0].original.size = file.metadata()?.len();
        p.data.posts[0].original.checksum = hex_digest(&file, false)?;
        // The same picture under a second post.
        p.data.posts.push(Post {
            id: 7,
            ..p.data.posts[0].clone()
        });
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let (stop, o) = (AtomicBool::new(false), Options::default());
        db.reconcile(&p, &o, &stop).await?;
        let jobs = db.queue("", 9).await?;
        db.hold(jobs[1].id).await?;
        db.transfer(
            &p,
            &Options {
                embed: true,
                ..o.clone()
            },
            &stop,
            |_| {},
        )
        .await?;
        let own = dir.path().join("own.png");
        image.fill(0x654321ff);
        image.savev(&own, "png", &[])?;
        let untouched = fs::read(&own)?;
        fs::write(
            own.with_extension("json"),
            r#"{"tags":{"general":["mine"]}}"#,
        )?;
        db.import(vec![own.clone()]).await?;
        assert!(
            db.list()
                .await?
                .iter()
                .find(|r| r.path == Path::new("own.png"))
                .unwrap()
                .manually_imported
        );

        let target = dir.path().join("6 - A_B.png");
        let id = db.list().await?[0].id;
        let tags = db.list().await?[0].tags.clone();
        assert!(crate::embed::read(&fs::read(&target)?)?.is_some());
        let progress = std::cell::RefCell::new(Vec::new());
        assert_eq!(
            db.embed(&stop, None, |p| progress.borrow_mut().push(p))
                .await?
                .0,
            0
        );
        assert_eq!(progress.into_inner(), [(0, 1), (1, 1)]);
        assert!(tags.list().len() == 2 && db.list().await?[0].tags == tags);
        let text = String::from_utf8_lossy(&fs::read(&target)?).into_owned();
        assert!(text.contains("<dragonstash:Program>DragonStash<"));
        assert!(text.contains("<rdf:li>sky</rdf:li>"));
        assert_eq!(fs::read(&own)?, untouched);
        assert_eq!(db.embed(&stop, None, |_| {}).await?.0, 0);
        // Neither a check nor a second post downloads it again.
        db.repair(&p, &stop).await?;
        assert!(db.queue("queued", 9).await?.is_empty());
        db.retry(Some(jobs[1].id)).await?;
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert_eq!(db.list().await?.len(), 2);
        // New tags are written again, and the entry keeps its ID.
        for post in &mut p.data.posts {
            post.tags.insert("general".into(), vec!["sunset".into()]);
        }
        db.reconcile(&p, &o, &stop).await?;
        assert_eq!(db.embed(&stop, None, |_| {}).await?.0, 1);
        let text = String::from_utf8_lossy(&fs::read(&target)?).into_owned();
        assert!(text.contains(">sunset<") && !text.contains(">sky<"));
        let row = db.list().await?.remove(0);
        assert!(row.id == id && !row.missing && row.post.is_some());
        // A lost file comes back and gets its tags again.
        fs::remove_file(&target)?;
        assert!(db.restore_missing("test", &stop).await? > 0);
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert_eq!(db.embed(&stop, None, |_| {}).await?.0, 1);
        assert_eq!(db.list().await?[0].id, id);
        // Asking for a file writes it whatever its origin, and again if needed.
        let find = || async {
            let rows = db.list().await?;
            let row = rows.into_iter().find(|r| r.path.ends_with("own.png"));
            row.context("own.png")
        };
        let one = [find().await?.id];
        for _ in 0..2 {
            assert_eq!(db.embed(&stop, Some(&one), |_| {}).await?, (1, 0, None));
            let found = crate::embed::read(&fs::read(&own)?)?.unwrap();
            assert_eq!(found.program.as_deref(), Some("DragonStash"));
            assert_eq!(found.tags, [("general".to_owned(), "mine".to_owned())]);
            assert_eq!(found.keywords, ["mine"]);
            assert_eq!(find().await?.tags, found.tags.iter().cloned().collect());
        }
        // Damage is still noticed.
        let mut bytes = fs::read(&target)?;
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&target, bytes)?;
        db.repair(&p, &stop).await?;
        assert!(!db.queue("queued", 9).await?.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn requested_posts_download_without_being_favorites() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let (stop, o) = (AtomicBool::new(false), Options::default());
        let post = p.data.posts.remove(0);
        let ask = [(post.clone(), false)];
        assert_eq!(db.request("test", &ask, &o).await?, 1);
        db.transfer(&p, &o, &stop, |_| {}).await?;
        let file = dir.path().join("6 - A_B.png");
        assert!(file.exists() && db.history(9).await?.is_empty());
        let row = db.list().await?.remove(0);
        assert_eq!(row.post.map(|p| p.active), Some(0));
        assert_eq!(db.request("test", &ask, &o).await?, 0);
        // It is not a favorite, so deleting it by hand is final until asked.
        fs::remove_file(&file)?;
        assert_eq!(db.restore_missing("test", &stop).await?, 0);
        assert_eq!(db.request("test", &ask, &o).await?, 1);
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert!(file.exists());
        db.mark_favorite("test", 6, true).await?;
        assert_eq!(db.known("test").await?, HashSet::from([6]));
        db.save_pool(7, "Comic", &[9, 6]).await?;
        db.save_pool(7, "Comic", &[6, 8]).await?;
        assert_eq!(db.pools().await?[0].post_ids, [6, 8]);
        db.remove_pool(7).await?;
        assert!(db.pools().await?.is_empty() && file.exists());
        Ok(())
    }

    #[tokio::test]
    async fn missing_files_download_before_new_favorites() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let first = p.data.posts[0].clone();
        let bytes = vec![7u8; 1000];
        fs::write(p.root.join("two.png"), &bytes)?;
        let mut second = Post { id: 7, ..first };
        second.original = Asset {
            name: "two.png".into(),
            size: 1000,
            checksum: hex_digest(&p.root.join("two.png"), false)?,
        };
        p.data.posts.push(second);
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let (stop, o) = (AtomicBool::new(false), Options::default());
        db.reconcile(&p, &o, &stop).await?;
        // The older job waits while the newer one finishes and is then deleted.
        let jobs = db.queue("", 9).await?;
        db.hold(jobs[0].id).await?;
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert_eq!(db.restore_missing("test", &stop).await?, 0);
        db.retry(Some(jobs[0].id)).await?;
        let lost = dir.path().join("7 - A_B.png");
        fs::remove_file(&lost)?;
        assert_eq!(db.restore_missing("test", &stop).await?, 1);
        let order = std::cell::RefCell::new(vec![]);
        db.transfer(&p, &o, &stop, |x| {
            let mut order = order.borrow_mut();
            if order.last() != Some(&x.id) {
                order.push(x.id);
            }
        })
        .await?;
        assert_eq!(*order.borrow(), [jobs[1].id, jobs[0].id]);
        assert_eq!(fs::read(lost)?, bytes);
        // Posts that are no longer favorites stay gone.
        p.data.posts.pop();
        db.reconcile(&p, &o, &stop).await?;
        fs::remove_file(dir.path().join("7 - A_B.png"))?;
        assert_eq!(db.restore_missing("test", &stop).await?, 0);
        Ok(())
    }

    #[tokio::test]
    async fn hold_prioritize_and_hide() -> Result<()> {
        let (_source, mut p) = fixture()?;
        let first = p.data.posts[0].clone();
        p.data.posts.push(Post { id: 7, ..first });
        let dir = tempfile::tempdir()?;
        let db = super::super::open(dir.path()).await?;
        let stop = AtomicBool::new(false);
        let o = Options::default();
        db.reconcile(&p, &o, &stop).await?;
        assert_eq!(db.estimate("test", &o).await?, (2, 320000));
        let file = dir.path().join("export.json");
        assert_eq!(db.export("test", &file, &o).await?, 2);
        assert!(db.export("test", &file, &o).await.is_err());
        let jobs = db.queue("", 9).await?;
        db.hold(jobs[0].id).await?;
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert_eq!(db.queue("held", 9).await?[0].id, jobs[0].id);
        db.retry(Some(jobs[0].id)).await?;
        assert_eq!(db.queue("", 9).await?[0].id, jobs[0].id);
        db.transfer(&p, &o, &stop, |_| {}).await?;
        assert_eq!(db.counts().await?, vec![("done".to_owned(), 2)]);
        db.clear_done().await?;
        assert!(db.queue("", 9).await?.is_empty());
        assert!(db.list().await?[0].post.is_some());
        Ok(())
    }

    #[tokio::test]
    async fn unmounted_stash_keeps_favorites_and_queue() -> Result<()> {
        use super::super::{connect, locations};
        let (_source, mut p) = fixture()?;
        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let root = base.join("share");
        let local = "1 0 1:1 / / rw - ext4 dev rw";
        let network = format!("{local}\n2 1 1:2 / {} rw - nfs4 dev rw", root.display());
        let db = connect(locations(root.clone(), &base, &network)?).await?;
        for sql in [
            "INSERT INTO sync_runs(account,status) VALUES('test','complete')",
            "INSERT INTO favorites(account,post_id,record,last_seen) VALUES('test',99,'{}',1)",
            "INSERT INTO transfers(account,post_id,variant,filename,size,digest) VALUES('test',99,'original','a.png',1,'x')",
        ] {
            sqlx::query(sql).execute(&db.db).await?;
        }
        p.data.posts.clear();
        let (o, stop) = (Options::default(), AtomicBool::new(false));
        // The share vanished while the stash was open, then before a restart.
        assert!(db.reconcile(&p, &o, &stop).await.is_err());
        assert!(db.repair(&p, &stop).await.is_err());
        db.db.close().await;
        let db = connect(locations(root, &base, local)?).await?;
        assert!(db.reconcile(&p, &o, &stop).await.is_err());
        assert!(db.transfer(&p, &o, &stop, |_| {}).await.is_err());
        assert_eq!(db.known("test").await?, HashSet::from([99]));
        assert_eq!(db.queue("queued", 9).await?.len(), 1);
        assert_eq!(db.history(9).await?.len(), 1);
        Ok(())
    }
}

//! One background sync or transfer run. No GTK objects enter this module.
use crate::library::{
    self, Library,
    accounts::{Account, secrets},
    organize::now,
    sync::{Options, Progress, Provider},
};
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

#[derive(Clone, Debug)]
pub enum Task {
    /// Accounts whose schedule has come up. `launch` includes startup syncs.
    Due { launch: bool },
    /// Check favorites now, then download.
    Sync { account: Option<String>, full: bool },
    /// Continue queued downloads without contacting the favorites API.
    Transfer,
    /// Queue missing or damaged files again, then download.
    Repair,
    /// Write tags into these files, or into every downloaded one.
    Embed(Option<Vec<i64>>),
}

pub enum Event {
    Embedding(usize, usize),
    /// A result worth telling the user.
    Note(String),
    Stage(String),
    Progress(Progress),
    /// Favorites read so far, with the total when a full scan knows it.
    Scan(usize, Option<usize>),
    /// The queue or history changed.
    Changed,
    /// True if media may have changed.
    Done(Result<bool, String>),
}

/// Combine per-account filters with the file rules from Preferences.
pub fn rules(filters: &Options, files: &Options) -> Options {
    Options {
        template: files.template.clone(),
        sample: files.sample,
        sidecar: files.sidecar,
        embed: files.embed,
        ..filters.clone()
    }
}

async fn provider(
    db: &Library,
    a: &Account,
    scan: bool,
    full: bool,
    stop: &AtomicBool,
    send: &impl Fn(Event),
) -> Result<Provider> {
    if !a.remote {
        let mut p = Provider::open(Path::new(&a.source))
            .with_context(|| format!("{} is unavailable", a.source))?;
        ensure!(
            p.account() == a.name,
            "This folder now belongs to another account"
        );
        p.quick = !full;
        return Ok(p);
    }
    let (dir, prefix) = db.avatar_slot(&a.name);
    let slot = (dir.as_path(), prefix.as_str());
    let report = |n, total| send(Event::Scan(n, total));
    if !scan {
        return Provider::connect(&a.source, None, None, stop, slot, &report).await;
    }
    let name = a.name.clone();
    let key = tokio::task::spawn_blocking(move || secrets::load(&name)).await??;
    let known = if full {
        None
    } else {
        Some(db.known(&a.name).await?)
    };
    Provider::connect(&a.source, Some(&key), known.as_ref(), stop, slot, &report).await
}

async fn embed(
    db: &Library,
    stop: &AtomicBool,
    only: Option<&[i64]>,
    send: &impl Fn(Event),
) -> Result<(usize, usize)> {
    send(Event::Stage("Checking tags in files".into()));
    let last = std::cell::Cell::new(std::time::Instant::now());
    db.embed(stop, only, |(n, total)| {
        if n == 0 || n == total || last.get().elapsed().as_millis() > 100 {
            last.set(std::time::Instant::now());
            send(Event::Embedding(n, total));
        }
    })
    .await
}

async fn run(
    root: &Path,
    task: Task,
    files: &Options,
    stop: &AtomicBool,
    send: &impl Fn(Event),
) -> Result<bool> {
    let db = library::open(root).await?;
    if let Task::Embed(only) = &task {
        let (written, skipped) = embed(&db, stop, only.as_deref(), send).await?;
        let files = |n: usize| match n {
            1 => "1 file".to_owned(),
            n => format!("{} files", crate::widgets::thousands(n)),
        };
        let mut text = format!("Tags written into {}", files(written));
        if skipped > 0 {
            text += &format!(
                ". {} skipped (missing, changed, unsupported or untagged)",
                files(skipped)
            );
        }
        send(Event::Note(text));
        return Ok(written > 0);
    }
    let mut accounts = db.accounts().await?;
    if let Task::Due { launch } = task {
        let at = now();
        accounts.retain(|a| a.due(at, launch));
        if accounts.is_empty() {
            return Ok(false);
        }
    }
    if let Task::Sync {
        account: Some(name),
        ..
    } = &task
    {
        accounts.retain(|a| &a.name == name);
    }
    ensure!(!accounts.is_empty(), "Add an account first");
    db.writable()?;
    let mut failure = None;
    let mut changed = false;
    for a in &accounts {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let one = async {
            let o = rules(&a.options, files);
            let scan = matches!(task, Task::Due { .. } | Task::Sync { .. });
            let full = a.needs_full(now()) || matches!(task, Task::Sync { full: true, .. });
            if scan && !db.claim(a, now()).await? {
                return Ok(());
            }
            if scan {
                send(Event::Stage(format!("Checking favorites for {}", a.source)));
            }
            let p = provider(&db, a, scan, full, stop, send).await?;
            if scan {
                db.reconcile(&p, &o, stop).await?;
                db.synced(&a.name, now(), full).await?;
                db.restore_missing(&a.name, stop).await?;
                // A scan can refresh tags even if nothing is downloaded.
                changed = true;
                send(Event::Changed);
            }
            if matches!(task, Task::Repair) {
                send(Event::Stage("Verifying downloaded files".into()));
                db.repair(&p, stop).await?;
                send(Event::Changed);
            }
            send(Event::Stage("Downloading".into()));
            changed = true;
            let last = std::cell::Cell::new((0, std::time::Instant::now()));
            db.transfer(&p, &o, stop, |progress| {
                let (id, at) = last.get();
                if id != progress.id || at.elapsed().as_millis() > 100 {
                    last.set((progress.id, std::time::Instant::now()));
                    send(Event::Progress(progress));
                }
            })
            .await
        }
        .await;
        if let Err(e) = one
            && !stop.load(Ordering::Relaxed)
        {
            failure.get_or_insert(e.context(a.source.clone()));
        }
        send(Event::Changed);
    }
    if files.embed && !stop.load(Ordering::Relaxed) {
        let done = embed(&db, stop, None, send).await;
        match done {
            Ok((n, skipped)) => {
                changed |= n > 0;
                if skipped > 0 {
                    send(Event::Note(format!(
                        "Metadata skipped for {skipped} file(s)"
                    )));
                }
            }
            Err(e) => {
                failure.get_or_insert(e.context("Tags could not be written"));
            }
        }
    }
    match failure {
        Some(e) => Err(e),
        None => Ok(changed),
    }
}

pub fn start(
    root: PathBuf,
    task: Task,
    files: Options,
    stop: Arc<AtomicBool>,
) -> async_channel::Receiver<Event> {
    let (tx, rx) = async_channel::bounded(16);
    thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(2)
            .build()
            .map_err(anyhow::Error::from)
            .and_then(|rt| {
                rt.block_on(run(&root, task, &files, &stop, &|e| {
                    // Drop progress rather than stall a transfer on a busy UI.
                    if matches!(e, Event::Progress(_) | Event::Scan(..)) {
                        let _ = tx.try_send(e);
                    } else {
                        let _ = tx.send_blocking(e);
                    }
                }))
            });
        let _ = tx.send_blocking(Event::Done(result.map_err(|e| format!("{e:#}"))));
    });
    rx
}

/// Run network work for the window, away from the GTK thread.
pub async fn net<T: Send + 'static>(
    work: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T, String> {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    /// Stops the request when nobody waits for it anymore.
    struct Running<T>(tokio::task::JoinHandle<T>);
    impl<T> Drop for Running<T> {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let runtime = RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("network threads")
    });
    let mut task = Running(runtime.spawn(work));
    (&mut task.0)
        .await
        .map_err(|_| "The request stopped unexpectedly".to_owned())?
        .map_err(|e| format!("{e:#}"))
}

/// Run a short library operation away from the GTK thread.
pub async fn with<T: Send + 'static, F>(root: PathBuf, action: F) -> Result<T, String>
where
    F: AsyncFnOnce(&Library) -> Result<T> + Send + 'static,
{
    gtk::gio::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(2)
            .build()?;
        rt.block_on(async { action(&library::open(&root).await?).await })
    })
    .await
    .map_err(|_| "The operation stopped unexpectedly".to_owned())?
    .map_err(|e: anyhow::Error| format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rx: async_channel::Receiver<Event>) -> Result<bool, String> {
        while let Ok(event) = rx.recv_blocking() {
            if let Event::Done(result) = event {
                return result;
            }
        }
        Err("closed".into())
    }

    #[tokio::test]
    async fn schedule_runs_once_then_waits_and_retries_failures() -> Result<()> {
        let source = tempfile::tempdir()?;
        let dir = tempfile::tempdir()?;
        assert!(
            std::process::Command::new("python3")
                .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tools/fixtures.py"))
                .arg(source.path())
                .args(["--provider", "--count", "2"])
                .status()?
                .success()
        );
        let mut a = Account {
            name: "fixture".into(),
            remote: false,
            source: source.path().to_str().unwrap().into(),
            automatic: true,
            on_launch: true,
            interval: 86400,
            options: Options::default(),
            last_attempt: 0,
            last_success: 0,
            last_full: 0,
        };
        let db = library::open(dir.path()).await?;
        db.save_account(&a).await?;
        let go = |task| {
            drain(start(
                dir.path().into(),
                task,
                Options::default(),
                Arc::default(),
            ))
        };
        assert_eq!(go(Task::Due { launch: false }), Ok(true));
        assert_eq!(db.list().await?.len(), 2);
        assert_eq!(go(Task::Due { launch: true }), Ok(false));
        assert_eq!(db.history(9).await?.len(), 1);
        std::fs::rename(
            source.path().join("favorites.json"),
            source.path().join("gone.json"),
        )?;
        let manual = || Task::Sync {
            account: None,
            full: false,
        };
        assert!(go(manual()).unwrap_err().contains("unavailable"));
        a = db.accounts().await?.remove(0);
        assert!(a.last_attempt >= a.last_success && a.last_full > 0);
        std::fs::rename(
            source.path().join("gone.json"),
            source.path().join("favorites.json"),
        )?;
        assert_eq!(go(manual()), Ok(true));
        assert!(db.history(1).await?[0].quick);
        db.remove_account("fixture").await?;
        assert!(go(Task::Transfer).is_err());
        assert_eq!(db.list().await?.iter().filter(|i| !i.missing).count(), 2);
        Ok(())
    }
}

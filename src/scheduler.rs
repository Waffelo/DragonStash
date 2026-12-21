//! The latest viewport replaces queued work. No GTK objects enter this module.
use crate::{
    cache::Cache,
    library::{Revision, revision},
    media::{self, Preview},
    preferences::Settings,
};
use std::{
    collections::{HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    thread,
};

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Source {
    pub id: i64,
    pub revision: Revision,
    pub path: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct Job {
    pub source: Source,
    pub size: i32,
    pub cached_only: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ticket {
    pub id: i64,
    pub revision: Revision,
    pub generation: u64,
}
impl Ticket {
    pub fn accepts(self, other: Self, current: i32, incoming: i32) -> bool {
        self == other && incoming > current
    }
}

pub enum Response {
    Ready {
        tickets: Vec<Ticket>,
        job: Job,
        result: Result<Preview, String>,
    },
    Cleared(Result<(), String>, bool),
}
#[derive(Clone)]
pub struct Request {
    pub priority: u32,
    pub job: Job,
    pub tickets: Vec<Ticket>,
}

#[derive(Default)]
struct Queue {
    pending: VecDeque<Request>,
    active: HashSet<Job>,
    workers: usize,
    stopped: bool,
    resize: Option<(usize, u64)>,
    clear: Option<bool>,
    epoch: u64,
    usage: (usize, u64),
}
impl Queue {
    fn replace(&mut self, mut batch: Vec<Request>) {
        batch.sort_by_key(|r| r.priority);
        self.pending.clear();
        // Keep only one request per source/tier. Bounded by decoded output
        // estimates as well as task count, even for panoramic layouts.
        let mut bytes = 0;
        for r in batch {
            if let Some(other) = self.pending.iter_mut().find(|other| other.job == r.job) {
                other.tickets.extend(r.tickets);
                continue;
            }
            let cost = (r.job.size as usize).pow(2) * 4;
            if self.pending.len() >= 192 || bytes + cost > 48 * 1024 * 1024 {
                continue;
            }
            if !self.active.contains(&r.job) {
                bytes += cost;
                self.pending.push_back(r);
            }
        }
    }
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
}
pub struct Pool(Arc<Shared>);

impl Pool {
    pub fn start(root: PathBuf, settings: Settings) -> (Self, async_channel::Receiver<Response>) {
        let (tx, rx) = async_channel::bounded(12);
        let shared = Arc::new(Shared::default());
        let background = shared.clone();
        thread::spawn(move || {
            let cache = Arc::new(Mutex::new(Cache::new(
                root,
                settings.ram,
                settings.disk_budget(),
            )));
            {
                let mut q = background.queue.lock().unwrap();
                q.usage = cache.lock().unwrap().usage();
                q.workers = worker_limit(&settings);
            }
            for index in 0..8 {
                let (shared, cache, tx) = (background.clone(), cache.clone(), tx.clone());
                thread::spawn(move || worker(index, shared, cache, tx));
            }
        });
        (Self(shared), rx)
    }
    pub fn submit(&self, batch: Vec<Request>) {
        self.0.queue.lock().unwrap().replace(batch);
        self.0.wake.notify_all();
    }
    pub fn configure(&self, s: &Settings) {
        let mut q = self.0.queue.lock().unwrap();
        q.workers = worker_limit(s);
        q.resize = Some((s.ram, s.disk_budget()));
        self.0.wake.notify_all();
    }
    pub fn quiet(&self) -> bool {
        let q = self.0.queue.lock().unwrap();
        q.pending.is_empty() && q.active.is_empty()
    }
    pub fn usage(&self) -> (usize, u64) {
        self.0.queue.lock().unwrap().usage
    }
    pub fn clear(&self, rebuild: bool) {
        let mut q = self.0.queue.lock().unwrap();
        q.epoch += 1;
        q.pending.clear();
        q.clear = Some(rebuild);
        self.0.wake.notify_all();
    }
    pub fn stop(&self) {
        self.0.queue.lock().unwrap().stopped = true;
        self.0.wake.notify_all();
    }
}

fn worker_limit(settings: &Settings) -> usize {
    settings
        .workers
        .clamp(1, 8)
        .min((settings.ram / (32 * 1024 * 1024)).max(1))
}

fn worker(
    index: usize,
    shared: Arc<Shared>,
    cache: Arc<Mutex<Cache>>,
    tx: async_channel::Sender<Response>,
) {
    loop {
        let mut q = shared.queue.lock().unwrap();
        while !q.stopped
            && q.clear.is_none()
            && q.resize.is_none()
            && (q.pending.is_empty() || index >= q.workers)
        {
            q = shared.wake.wait(q).unwrap();
        }
        if q.stopped {
            break;
        }
        if let Some(rebuild) = q.clear.take() {
            drop(q);
            let mut c = cache.lock().unwrap();
            let result = c.clear().map_err(|e| e.to_string());
            shared.queue.lock().unwrap().usage = c.usage();
            drop(c);
            if tx
                .send_blocking(Response::Cleared(result, rebuild))
                .is_err()
            {
                break;
            }
            continue;
        }
        if let Some((ram, disk)) = q.resize.take() {
            drop(q);
            let mut c = cache.lock().unwrap();
            c.resize(ram, disk);
            shared.queue.lock().unwrap().usage = c.usage();
            continue;
        }
        let Request { job, tickets, .. } = q.pending.pop_front().unwrap();
        let epoch = q.epoch;
        q.active.insert(job.clone());
        drop(q);
        let path = &job.source.path;
        let key = format!("v2-auto-orient-{:?}-{}", job.source, job.size);
        let mut size = job.size;
        let result = (|| {
            if revision(path) != Some(job.source.revision) {
                return Err("File changed. Refresh the stash.".into());
            }
            for higher in [512, 256] {
                if higher > job.size
                    && let Some(p) = cache
                        .lock()
                        .unwrap()
                        .get(&format!("v2-auto-orient-{:?}-{}", job.source, higher))
                {
                    size = higher;
                    return Ok(p);
                }
            }
            if let Some(p) = cache.lock().unwrap().get(&key) {
                return Ok(p);
            }
            if job.cached_only {
                return Err(String::new());
            }
            let p = media::decode(path, job.size).map_err(|e| e.to_string())?;
            if revision(path) != Some(job.source.revision) {
                return Err("File changed. Refresh the stash.".into());
            }
            let mut c = cache.lock().unwrap();
            if shared.queue.lock().unwrap().epoch == epoch {
                c.put(&key, &p);
            }
            Ok(p)
        })();
        let usage = {
            let mut c = cache.lock().unwrap();
            if result.is_ok() {
                // Requests for a smaller size use the sharper picture above.
                for lower in [96, 256].into_iter().filter(|&s| s < size) {
                    c.release(&format!("v2-auto-orient-{:?}-{lower}", job.source));
                }
            }
            c.usage()
        };
        let mut q = shared.queue.lock().unwrap();
        q.usage = usage;
        q.active.remove(&job);
        if q.epoch != epoch {
            continue;
        }
        drop(q);
        if tx
            .send_blocking(Response::Ready {
                tickets,
                job: Job { size, ..job },
                result,
            })
            .is_err()
        {
            break;
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Motion {
    pub until: u64,
    pub forward: bool,
    extreme: bool,
    last: Option<(u64, f64)>,
}
impl Motion {
    pub fn scroll(&mut self, now: u64, y: f64) {
        if let Some((at, old)) = self.last {
            let dy = y - old;
            let speed = dy.abs() / now.saturating_sub(at).max(1) as f64;
            self.extreme = speed > 7.0;
            self.forward = dy >= 0.;
            self.until = now + 150;
        }
        self.last = Some((now, y));
    }
    pub fn tier(&self, now: u64, pixels: i32, progressive: bool) -> (i32, bool) {
        if now < self.until && progressive {
            (96, self.extreme)
        } else if pixels > 256 {
            (512, false)
        } else {
            (256, false)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recycled_and_late_results() {
        let a = Ticket {
            id: 7,
            revision: Revision::default(),
            generation: 2,
        };
        assert!(a.accepts(a, 96, 256));
        assert!(!a.accepts(a, 256, 96));
        assert!(!a.accepts(a, 256, 256));
        assert!(!a.accepts(Ticket { generation: 3, ..a }, 0, 512));
        assert!(!a.accepts(Ticket { id: 8, ..a }, 0, 512));
        let f = tempfile::NamedTempFile::new().unwrap();
        assert!(!a.accepts(
            Ticket {
                revision: revision(f.path()).unwrap(),
                ..a
            },
            0,
            512
        ));
    }
    #[test]
    fn fake_clock_reversal_and_settle() {
        let mut m = Motion::default();
        m.scroll(0, 0.);
        m.scroll(5, 300.);
        assert_eq!(m.tier(20, 172, true), (96, true));
        m.scroll(35, 260.);
        assert!(!m.forward);
        assert_eq!(m.tier(184, 344, true), (96, false));
        assert_eq!(m.tier(185, 344, true), (512, false));
    }
    #[test]
    fn queue_coalesces_bounds_and_replaces() {
        let mut q = Queue::default();
        let make = |id: i64| Request {
            priority: id as u32,
            job: Job {
                source: Source {
                    id,
                    path: PathBuf::new(),
                    revision: Revision::default(),
                },
                size: 512,
                cached_only: false,
            },
            tickets: vec![],
        };
        q.replace((0..400).rev().map(make).collect());
        assert_eq!(q.pending.len(), 48);
        assert_eq!(q.pending.front().unwrap().priority, 0);
        q.replace(vec![make(400), make(400)]);
        assert_eq!(q.pending.len(), 1);
        assert_eq!(q.pending.front().unwrap().priority, 400);
    }
}

//! Local viewer. GTK state stays on the main context. A latest-request queue
//! bounds navigation work, and just one GStreamer pipeline runs at a time.
use crate::{
    library::{self, Revision},
    media::{self, Preview},
    preferences::Settings,
    widgets::*,
};
use adw::prelude::*;
use anyhow::{Context, Result, ensure};
use async_channel::{Receiver, Sender, bounded};
use gst::prelude::{ElementExt, ElementExtManual};
use gtk::{gdk, glib};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

pub fn texture(p: &Preview) -> gdk::MemoryTexture {
    let format = if p.alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(p.width, p.height, format, &p.bytes, p.stride)
}

const NONE: u64 = u64::MAX;
/// Milliseconds shared between the player thread and the timeline.
struct Clock {
    position: AtomicU64,
    /// Zero until the container reports it.
    length: AtomicU64,
    seek: AtomicU64,
    /// Percent, or zero while muted.
    volume: AtomicU64,
}
struct Play {
    clock: Arc<Clock>,
    path: PathBuf,
    hardware: bool,
    muted: bool,
    edge: i32,
    paused: Arc<AtomicBool>,
    frames: Sender<Result<Preview>>,
}

fn stream(request: &Play, hardware: bool) -> Result<()> {
    gst::init()?;
    let uri = glib::filename_to_uri(std::path::absolute(&request.path)?, None)?;
    let range = gst::IntRange::new(1, request.edge);
    let caps = gst::Caps::builder("video/x-raw")
        .field("format", "RGBA")
        .field("width", range)
        .field("height", range)
        .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
        .build();
    let sink = gst_app::AppSink::builder()
        .caps(&caps)
        .max_buffers(1)
        .drop(true)
        .sync(true)
        .build();
    let mut flags = String::from("video");
    if !hardware {
        flags.push_str("+force-sw-decoders");
    }
    if !request.muted {
        flags.push_str("+audio");
    }
    let player = gst::ElementFactory::make("playbin")
        .property("uri", uri.as_str())
        .property("video-sink", &sink)
        .property_from_str("flags", &flags)
        .build()?;
    let bus = player.bus().context("No playback bus")?;
    let run = || -> Result<()> {
        let mut playing = false;
        let mut still = false;
        let mut loud = NONE;
        while !request.frames.is_closed() {
            let play = !request.paused.load(Ordering::Relaxed);
            if play != playing {
                player.set_state(if play {
                    gst::State::Playing
                } else {
                    gst::State::Paused
                })?;
                playing = play;
            }
            while let Some(message) = bus.pop() {
                match message.view() {
                    gst::MessageView::Error(e) => anyhow::bail!("{}", e.error()),
                    gst::MessageView::Eos(_) => {
                        player.seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO)?;
                    }
                    _ => {}
                }
            }
            let clock = &request.clock;
            let volume = clock.volume.load(Ordering::Relaxed);
            if !request.muted && volume != loud {
                // Loudness is roughly cubic to the ear.
                player.set_property("volume", (volume as f64 / 100.).powi(3));
                loud = volume;
            }
            // Silent loops have no timeline. Avoid synchronous pipeline
            // queries on every frame, especially on slow storage.
            if !request.muted
                && let Some(at) = player.query_position::<gst::ClockTime>()
            {
                let target = clock.seek.swap(NONE, Ordering::Relaxed);
                if target == NONE {
                    clock.position.store(at.mseconds(), Ordering::Relaxed);
                } else {
                    let flags = gst::SeekFlags::FLUSH | gst::SeekFlags::ACCURATE;
                    let moved = player.seek_simple(flags, gst::ClockTime::from_mseconds(target));
                    still = moved.is_ok() && !playing;
                }
            }
            if !request.muted
                && clock.length.load(Ordering::Relaxed) == 0
                && let Some(d) = player.query_duration::<gst::ClockTime>()
            {
                clock.length.store(d.mseconds(), Ordering::Relaxed);
            }
            let sample = if playing {
                sink.try_pull_sample(gst::ClockTime::from_mseconds(20))
            } else if still {
                // Show the frame a paused seek landed on.
                let frame = sink.try_pull_preroll(gst::ClockTime::from_mseconds(50));
                still = frame.is_none();
                frame
            } else {
                thread::sleep(Duration::from_millis(20));
                continue;
            };
            if let Some(sample) = sample {
                let caps = sample
                    .caps()
                    .and_then(|c| c.structure(0))
                    .context("Missing video format")?;
                let width = caps.get::<i32>("width")?;
                let height = caps.get::<i32>("height")?;
                let pixels = sample
                    .buffer()
                    .context("Missing video frame")?
                    .map_readable()?;
                let stride = width as usize * 4;
                ensure!(
                    pixels.len() == stride * height as usize,
                    "Unsupported frame layout"
                );
                let frame = Preview {
                    width,
                    height,
                    stride,
                    alpha: true,
                    bytes: glib::Bytes::from_owned(pixels.to_vec()),
                    badge: None,
                };
                if request.frames.force_send(Ok(frame)).is_err() {
                    break;
                }
            }
        }
        Ok(())
    };
    let result = run();
    let _ = player.set_state(gst::State::Null);
    result
}

pub struct Hover {
    clock: Arc<Clock>,
    paused: Arc<AtomicBool>,
    frames: Receiver<Result<Preview>>,
    task: glib::JoinHandle<()>,
}
impl Drop for Hover {
    fn drop(&mut self) {
        self.frames.close();
        self.task.abort();
    }
}

fn playback(
    path: PathBuf,
    picture: &gtk::Picture,
    hardware: bool,
    muted: bool,
    edge: i32,
    failed: impl Fn(String) + 'static,
) -> Hover {
    start(path, picture, (hardware, muted, edge), failed, |job| {
        static PLAYER: OnceLock<Sender<Play>> = OnceLock::new();
        let player = PLAYER.get_or_init(|| {
            let (tx, rx) = bounded::<Play>(1);
            thread::spawn(move || {
                while let Ok(job) = rx.recv_blocking() {
                    perform(&job);
                }
            });
            tx
        });
        let _ = player.force_send(job);
    })
}
fn perform(job: &Play) {
    if job.frames.is_closed() {
        return;
    }
    let mut result = stream(job, job.hardware);
    if result.is_err() && job.hardware && !job.frames.is_closed() {
        result = stream(job, false);
    }
    if let Err(e) = result {
        let _ = job.frames.force_send(Err(e));
    }
}
/// Muted loop on its own thread. The caller limits how many run.
pub fn autoplay(path: PathBuf, picture: &gtk::Picture, hardware: bool) -> Hover {
    start(
        path,
        picture,
        (hardware, true, 256),
        |_| {},
        |job| {
            thread::spawn(move || perform(&job));
        },
    )
}
fn start(
    path: PathBuf,
    picture: &gtk::Picture,
    (hardware, muted, edge): (bool, bool, i32),
    failed: impl Fn(String) + 'static,
    submit: impl FnOnce(Play),
) -> Hover {
    let (tx, rx) = bounded(1);
    let paused = Arc::new(AtomicBool::new(false));
    let clock = Arc::new(Clock {
        position: AtomicU64::new(0),
        length: AtomicU64::new(0),
        seek: AtomicU64::new(NONE),
        volume: AtomicU64::new(100),
    });
    submit(Play {
        clock: clock.clone(),
        path,
        hardware,
        muted,
        edge,
        paused: paused.clone(),
        frames: tx,
    });
    let picture = picture.downgrade();
    let frames = rx.clone();
    let task = glib::spawn_future_local(async move {
        while let Ok(result) = rx.recv().await {
            let Some(picture) = picture.upgrade() else {
                break;
            };
            match result {
                Ok(p) => picture.set_paintable(Some(&texture(&p))),
                Err(e) => failed(e.to_string()),
            }
        }
    });
    Hover {
        clock,
        paused,
        frames,
        task,
    }
}

/// Looping playback with sound, for a post opened on e621.
pub fn listen(
    path: PathBuf,
    picture: &gtk::Picture,
    hardware: bool,
    volume: u32,
    failed: impl Fn(String) + 'static,
) -> Hover {
    let player = playback(path, picture, hardware, false, 1080, failed);
    player.set_volume(volume);
    player
}
impl Hover {
    pub fn progress(&self) -> (f64, f64) {
        let seconds = |v: &AtomicU64| v.load(Ordering::Relaxed) as f64 / 1000.;
        (seconds(&self.clock.position), seconds(&self.clock.length))
    }

    pub fn seek(&self, seconds: f64) {
        let ms = (seconds.clamp(0., self.progress().1) * 1000.) as u64;
        self.clock.position.store(ms, Ordering::Relaxed);
        self.clock.seek.store(ms, Ordering::Relaxed);
    }
    pub fn set_volume(&self, value: u32) {
        self.clock
            .volume
            .store(value.min(100) as u64, Ordering::Relaxed);
    }

    /// Pause or continue. Returns true if it plays now.
    pub fn toggle(&self) -> bool {
        self.paused.fetch_xor(true, Ordering::Relaxed)
    }
}
pub fn hover(path: PathBuf, picture: &gtk::Picture, hardware: bool) -> Hover {
    playback(path, picture, hardware, true, 512, |_| {})
}

#[test]
fn gif_frames() -> Result<()> {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("test.gif");
    ensure!(
        std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=80x48:rate=5:duration=1"
            ])
            .arg(&path)
            .status()?
            .success()
    );
    let (tx, rx) = bounded(1);
    let play = Play {
        clock: Arc::new(Clock {
            position: AtomicU64::new(0),
            length: AtomicU64::new(0),
            seek: AtomicU64::new(NONE),
            volume: AtomicU64::new(100),
        }),
        path,
        hardware: false,
        muted: true,
        edge: 512,
        paused: Arc::new(AtomicBool::new(false)),
        frames: tx,
    };
    let handle = thread::spawn(move || stream(&play, false));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    // Five frames in the source; require playback past the loop boundary.
    let mut frames = 0;
    while frames < 6 && !rx.is_closed() && std::time::Instant::now() < deadline {
        if let Ok(frame) = rx.try_recv() {
            let preview = frame?;
            assert_eq!((preview.width, preview.height), (80, 48));
            frames += 1;
        } else {
            thread::sleep(Duration::from_millis(15));
        }
    }
    rx.close();
    handle.join().unwrap()?;
    assert_eq!(frames, 6);
    Ok(())
}

#[derive(Clone, PartialEq, Eq)]
struct Source {
    id: i64,
    revision: Revision,
    path: PathBuf,
}

struct Request {
    generation: u64,
    main: Source,
    film: Vec<Source>,
    neighbors: Vec<Source>,
    edge: i32,
    progressive: bool,
}

struct Update {
    generation: u64,
    slot: Option<usize>,
    result: Result<Preview>,
    original: i32,
}

#[derive(Default)]
struct Lru {
    entries: VecDeque<(Source, i32, Preview)>,
    bytes: usize,
}
impl Lru {
    fn fetch(&mut self, source: &Source, edge: i32, budget: usize) -> Result<Preview> {
        let valid = || library::revision(&source.path) == Some(source.revision);
        ensure!(valid(), "File missing or changed. Refresh the stash.");
        if let Some(i) = self
            .entries
            .iter()
            .position(|(s, e, _)| s == source && *e == edge)
        {
            let hit = self.entries.remove(i).unwrap();
            let preview = hit.2.clone();
            self.entries.push_back(hit);
            return Ok(preview);
        }
        let preview = media::decode(&source.path, edge)?;
        ensure!(valid(), "File changed during decoding");
        let cost = preview.bytes.len();
        if cost <= budget {
            while self.bytes + cost > budget || self.entries.len() >= 128 {
                self.bytes -= self.entries.pop_front().unwrap().2.bytes.len();
            }
            self.entries
                .push_back((source.clone(), edge, preview.clone()));
            self.bytes += cost;
        }
        Ok(preview)
    }
}

fn edge_limit(budget: usize) -> i32 {
    // Half for the LRU, the rest for decoding, queued frames and textures.
    ((budget / 32).isqrt().min(4096)) as i32
}

fn worker(jobs: Receiver<Request>, updates: Sender<Update>, budget: usize) {
    let mut lru = Lru::default();
    while let Ok(job) = jobs.recv_blocking() {
        let stale = || jobs.is_closed() || !jobs.is_empty();
        let limit = edge_limit(budget.max(32 << 20));
        let edge = job.edge.min(limit);
        let mut original = 0;
        if !media::is_video(&job.main.path)
            && library::revision(&job.main.path) == Some(job.main.revision)
            && let Some((_, w, h)) = gtk::gdk_pixbuf::Pixbuf::file_info(&job.main.path)
        {
            original = w.max(h);
        }
        let publish = |slot, result| {
            updates
                .send_blocking(Update {
                    generation: job.generation,
                    slot,
                    result,
                    original,
                })
                .is_ok()
        };
        if job.progressive
            && edge > 512
            && !media::is_video(&job.main.path)
            && !lru
                .entries
                .iter()
                .any(|(s, e, _)| s == &job.main && *e == edge)
            && let Ok(p) = lru.fetch(&job.main, 512, budget / 2)
            && !publish(None, Ok(p))
        {
            break;
        }
        if stale() {
            continue;
        }
        let result = lru.fetch(&job.main, edge, budget / 2);
        if !publish(None, result) {
            break;
        }
        for (i, s) in job.film.iter().enumerate() {
            if stale() {
                break;
            }
            if !publish(Some(i), lru.fetch(s, 128.min(limit), budget / 2)) {
                return;
            }
        }
        for source in &job.neighbors {
            if stale() {
                break;
            }
            let _ = lru.fetch(source, edge, budget / 2);
        }
    }
}

/// The list as it was when the viewer opened.
/// Shares the library's rows, since copying every path would take long.
pub struct Files {
    pub root: PathBuf,
    pub rows: Vec<glib::Object>,
}
impl Files {
    fn len(&self) -> usize {
        self.rows.len()
    }
    fn at(&self, i: usize) -> Source {
        crate::peek(&self.rows[i], |row| Source {
            id: row.id,
            revision: row.revision,
            path: self.root.join(&row.path),
        })
    }
}

/// Receives the loudness in percent and whether it is muted.
type SaveVolume = Box<dyn Fn(u32, bool)>;
pub struct Viewer {
    pub widget: gtk::Box,
    picture: gtk::Picture,
    scroll: gtk::ScrolledWindow,
    film: gtk::Box,
    strip: gtk::ScrolledWindow,
    thumbs: RefCell<Vec<(gtk::Picture, gtk::Label, bool)>>,
    film_first: Cell<usize>,
    /// The file moves, whether or not it has a timeline.
    moving: Cell<bool>,
    play: gtk::Button,
    /// Large button over the picture while nothing plays.
    big: gtk::Button,
    bar: gtk::Box,
    time: gtk::Label,
    timeline: gtk::Scale,
    mute: gtk::Button,
    level: gtk::Scale,
    /// Sits on the bar above the speaker while the pointer is on either of them.
    loud: gtk::Box,
    near: [gtk::EventControllerMotion; 2],
    /// Until when the slider stays, so the pointer can cross the gap.
    linger: Cell<std::time::Instant>,
    volume: Cell<(u32, bool)>,
    /// Shown instead of a file that is gone or broken.
    lost: gtk::Box,
    lost_text: gtk::Label,
    /// Rounded length from the preview, for containers that report none.
    length: Cell<f64>,
    moved: Cell<std::time::Instant>,
    player: RefCell<Option<Hover>>,
    items: Files,
    pub index: Cell<usize>,
    generation: Cell<u64>,
    zoom: Cell<f64>,
    zoom_anchor: [Cell<Option<f64>>; 2],
    original: Cell<i32>,
    quality: Cell<i32>,
    settings: Settings,
    jobs: Sender<Request>,
    pub save_volume: RefCell<Option<SaveVolume>>,
    select: Box<dyn Fn(usize, i64)>,
    report: Box<dyn Fn(&str)>,
}

impl Viewer {
    fn source(&self, i: usize) -> Source {
        self.items.at(i)
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    fn fit_edge(&self) -> i32 {
        let w = self.scroll.width();
        let h = self.scroll.height();
        if w == 0 || h == 0 {
            return 1536;
        }
        w.max(h) * self.scroll.scale_factor()
    }
    fn navigate(self: &Rc<Self>, index: usize, seed: Option<gdk::Paintable>) {
        if index >= self.items.len() {
            return;
        }
        self.player.take();
        let seed = seed.or_else(|| {
            let slot = index.checked_sub(self.film_first.get())?;
            self.thumbs.borrow().get(slot)?.0.paintable()
        });
        self.index.set(index);
        self.quality.set(
            seed.as_ref()
                .map_or(0, |p| p.intrinsic_width().max(p.intrinsic_height())),
        );
        self.zoom.set(0.);
        self.original.set(0);
        self.resize();
        self.picture.set_paintable(seed.as_ref());
        (self.report)("Loading…");
        (self.select)(index, self.items.at(index).id);
        self.playable(false);
        self.lost.set_visible(false);
        self.length.set(0.);
        self.request();
    }
    pub fn step(self: &Rc<Self>, delta: isize) {
        let index = self.index.get().saturating_add_signed(delta);
        if index != self.index.get() {
            self.navigate(index, None);
        }
    }

    fn request(self: &Rc<Self>) {
        let index = self.index.get();
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let mut film = vec![];
        self.thumbs.borrow_mut().clear();
        while let Some(child) = self.film.first_child() {
            self.film.remove(&child);
        }
        if self.film.is_visible() {
            // As many tiles as fit, with the current one near the middle.
            let count = (self.widget.width().max(self.scroll.width()) / 82).clamp(5, 24) as usize;
            let first = index
                .saturating_sub(count / 2)
                .min(self.items.len().saturating_sub(count));
            self.film_first.set(first);
            for i in first..(first + count).min(self.items.len()) {
                let source = self.source(i);
                let (overlay, picture) = thumb(78);
                let label = gtk::Label::builder()
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::End)
                    .css_classes(["duration"])
                    .visible(false)
                    .build();
                overlay.add_overlay(&label);
                let b = gtk::Button::builder()
                    .child(&overlay)
                    .tooltip_text(
                        source
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy(),
                    )
                    .build();
                if i == index {
                    b.add_css_class("current");
                }
                let weak = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let Some(v) = weak.upgrade() {
                        v.navigate(i, None);
                    }
                });
                self.film.append(&b);
                let gif = library::kind(&source.path) == library::Kind::Gif;
                self.thumbs.borrow_mut().push((picture, label, gif));
                film.push(source);
            }
        }
        let neighbors = (1..=self.settings.neighbors)
            .flat_map(|d| [index.checked_add(d), index.checked_sub(d)])
            .flatten()
            .filter(|&i| i < self.items.len())
            .map(|i| self.source(i))
            .collect();
        let edge = if self.zoom.get() == 0. {
            self.fit_edge()
        } else {
            4096
        };
        let _ = self.jobs.force_send(Request {
            generation,
            main: self.source(index),
            film,
            neighbors,
            edge,
            progressive: self.settings.progressive && self.quality.get() < 512,
        });
    }

    fn update(self: &Rc<Self>, u: Update) {
        if u.generation != self.generation.get() {
            return;
        }
        if let Some(i) = u.slot {
            if let Some((pic, label, gif)) = self.thumbs.borrow().get(i)
                && let Ok(p) = u.result
            {
                pic.set_paintable(Some(&texture(&p)));
                label.set_visible(p.badge.is_some());
                if *gif {
                    label.set_text("GIF");
                } else {
                    label.set_text(&format!("▷ {}", p.badge.as_deref().unwrap_or("")));
                }
            }
            return;
        }
        if self.player.borrow().is_some() {
            return;
        }
        match u.result {
            Ok(p) => {
                let edge = p.width.max(p.height);
                if edge < self.quality.get() && self.original.get() > 0 {
                    return;
                }
                if edge >= self.quality.get() {
                    self.quality.set(edge);
                    self.picture.set_paintable(Some(&texture(&p)));
                }
                self.original.set(self.quality.get().max(u.original));
                self.playable(p.badge.is_some());
                self.length
                    .set(p.badge.as_deref().and_then(seconds).unwrap_or(0.));
                self.show_time(0., self.length.get());
                self.resize();
                let limited = self.zoom.get() > 0. && self.original.get() > edge;
                let text = match p.badge {
                    Some(_) if !self.bar.is_visible() => {
                        if gtk::Settings::default().unwrap().is_gtk_enable_animations() {
                            self.toggle();
                            return;
                        }
                        "GIF   ·   Click to play".into()
                    }
                    Some(duration) => format!("{duration}   ·   Click to play"),
                    None if limited => {
                        format!("Showing {edge} px, full detail exceeds the viewer limit")
                    }
                    None => self.zoom_text(),
                };
                (self.report)(&text);
            }
            Err(e) => {
                (self.report)(&e.to_string());
                let gone = !self.source(self.index.get()).path.is_file();
                if !gone && self.original.get() > 0 {
                    return;
                }
                self.lost_text.set_label(if gone {
                    "This file is missing. The next sync downloads it again if it is still a favorite."
                } else {
                    "This file cannot be shown."
                });
                self.picture.set_paintable(gdk::Paintable::NONE);
                self.lost.set_visible(true);
            }
        }
    }
    /// Change loudness in percent, or switch the sound off and on.
    pub fn set_volume(&self, percent: u32, muted: bool) {
        let percent = percent.min(100);
        self.volume.set((percent, muted));
        let heard = if muted { 0 } else { percent };
        set_icon(
            &self.mute,
            if heard == 0 { "muted" } else { "volume" },
            if muted { "Unmute (M)" } else { "Mute (M)" },
        );
        self.level.set_value(heard as f64);
        if let Some(p) = self.player.borrow().as_ref() {
            p.set_volume(heard);
        }
        let now = std::time::Instant::now();
        self.moved.set(now);
        self.linger.set(now + Duration::from_millis(900));
        if let Some(save) = self.save_volume.borrow().as_ref() {
            save(percent, muted);
        }
    }
    #[cfg(test)]
    pub fn volume_parts(&self) -> (gtk::Widget, gtk::Widget, gtk::Widget) {
        (
            self.loud.clone().upcast(),
            self.mute.clone().upcast(),
            self.bar.clone().upcast(),
        )
    }
    pub fn louder(&self, by: i32) {
        let (percent, muted) = self.volume.get();
        let from = if muted { 0 } else { percent };
        self.set_volume(from.saturating_add_signed(by), false);
    }
    pub fn mute(&self) {
        let (percent, muted) = self.volume.get();
        // Unmuting at zero would stay silent.
        self.set_volume(if muted { percent.max(10) } else { percent }, !muted);
    }
    pub fn zoom_text(&self) -> String {
        match self.zoom.get() {
            0. => "Fit to window".into(),
            z => format!("{:.0}%", z * 100.),
        }
    }
    #[cfg(test)]
    pub fn exercise_pan(self: &Rc<Self>) {
        self.zoom(1.);
        self.zoom(16.);
        crate::smoke::pump(300, || false);
        let drag = [
            &self.picture.clone().upcast::<gtk::Widget>(),
            self.scroll.upcast_ref(),
        ]
        .into_iter()
        .find_map(|widget| {
            widget
                .observe_controllers()
                .iter::<glib::Object>()
                .filter_map(Result::ok)
                .find_map(|c| c.downcast::<gtk::GestureDrag>().ok())
        })
        .unwrap();
        let target = drag.widget().unwrap();
        let point = |x, y| {
            self.scroll
                .compute_point(&target, &gtk::graphene::Point::new(x, y))
                .unwrap()
        };
        let h = self.scroll.hadjustment();
        let v = self.scroll.vadjustment();
        h.set_value(200.);
        v.set_value(200.);
        crate::smoke::pump(100, || false);
        assert_eq!((h.value(), v.value()), (200., 200.));
        let start = point(150., 150.);
        drag.emit_by_name::<()>("drag-begin", &[&(start.x() as f64), &(start.y() as f64)]);
        for offset in [20., 40., 60.] {
            let now = point(150. + offset, 150. + offset);
            drag.emit_by_name::<()>(
                "drag-update",
                &[
                    &((now.x() - start.x()) as f64),
                    &((now.y() - start.y()) as f64),
                ],
            );
            crate::smoke::pump(100, || false);
            assert_eq!(
                (h.value(), v.value()),
                (200. - offset as f64, 200. - offset as f64),
                "panning must follow the pointer in stationary viewport coordinates"
            );
        }
        drag.emit_by_name::<()>("drag-end", &[&60f64, &60f64]);
        let before = self.zoom.get();
        assert!(!self.wheel_zoom(1., false, 150., 150.));
        assert_eq!(self.zoom.get(), before);
        let old_width = self.picture.width() as f64;
        let old_height = self.picture.height() as f64;
        let position = (
            (h.value() + 150.) / old_width,
            (v.value() + 150.) / old_height,
        );
        assert!(self.wheel_zoom(1., true, 150., 150.));
        crate::smoke::pump(200, || false);
        assert!(self.zoom.get() < before);
        assert!((h.value() - (position.0 * self.picture.width() as f64 - 150.)).abs() < 1.);
        assert!((v.value() - (position.1 * self.picture.height() as f64 - 150.)).abs() < 1.);
        assert!(self.wheel_zoom(-1., true, 150., 150.));
        crate::smoke::pump(200, || false);
        assert!((self.zoom.get() - before).abs() < 0.001);
        self.zoom(0.);
    }
    fn resize(&self) {
        let zoom = self.zoom.get();
        if zoom == 0. {
            self.picture.set_halign(gtk::Align::Fill);
            self.picture.set_valign(gtk::Align::Fill);
            self.picture.set_size_request(-1, -1);
            return;
        }
        let Some(p) = self.picture.paintable() else {
            return;
        };
        let scale = self.original.get() as f64 * zoom
            / self.scroll.scale_factor() as f64
            / p.intrinsic_width().max(p.intrinsic_height()).max(1) as f64;
        // Centering prevents the viewport expanding a small 1:1 image.
        self.picture.set_halign(gtk::Align::Center);
        self.picture.set_valign(gtk::Align::Center);
        self.picture.set_size_request(
            (scale * p.intrinsic_width() as f64).round().max(1.) as i32,
            (scale * p.intrinsic_height() as f64).round().max(1.) as i32,
        );
    }
    pub fn zoom(self: &Rc<Self>, factor: f64) {
        for anchor in &self.zoom_anchor {
            anchor.set(None);
        }
        if self.original.get() == 0 {
            return;
        }
        let was_fit = self.zoom.get() == 0.;
        let current = if was_fit {
            let Some(p) = self.picture.paintable() else {
                return;
            };
            let fit = (self.scroll.width() as f64 / p.intrinsic_width().max(1) as f64)
                .min(self.scroll.height() as f64 / p.intrinsic_height().max(1) as f64);
            fit * self.scroll.scale_factor() as f64 * self.quality.get() as f64
                / self.original.get() as f64
        } else {
            self.zoom.get()
        };
        self.zoom.set(if factor == 0. || factor == 1. {
            factor
        } else {
            (factor * current).clamp(0.05, 16.)
        });
        self.resize();
        if self.player.borrow().is_none() {
            (self.report)(&self.zoom_text());
        }
        if was_fit && factor > 0. && self.player.borrow().is_none() {
            self.request();
        }
    }
    fn wheel_zoom(self: &Rc<Self>, dy: f64, control: bool, x: f64, y: f64) -> bool {
        if !control || dy == 0. || self.original.get() == 0 {
            return false;
        }
        let Some(p) = self.picture.paintable() else {
            return false;
        };
        let width = p.intrinsic_width().max(1) as f64;
        let height = p.intrinsic_height().max(1) as f64;
        let scale =
            (self.picture.width() as f64 / width).min(self.picture.height() as f64 / height);
        let old = [width * scale, height * scale];
        let adjustments = [self.scroll.hadjustment(), self.scroll.vadjustment()];
        let pointer = [x, y];
        let position: [f64; 2] = std::array::from_fn(|i| {
            let a = &adjustments[i];
            (a.value() + pointer[i] - ((a.page_size() - old[i]) / 2.).max(0.)) / old[i].max(1.)
        });
        self.zoom(1.2f64.powf(-dy.clamp(-10., 10.)));
        let new = [self.picture.width_request(), self.picture.height_request()];
        for i in 0..2 {
            let a = &adjustments[i];
            let extent = new[i] as f64;
            let value = position[i] * extent - pointer[i] + ((a.page_size() - extent) / 2.).max(0.);
            if (a.upper() - extent.max(a.page_size())).abs() < 1. {
                a.set_value(value);
            } else {
                self.zoom_anchor[i].set(Some(value));
            }
        }
        true
    }
    fn playable(&self, on: bool) {
        // A GIF only loops, so it has no timeline and no sound.
        let film = library::kind(&self.source(self.index.get()).path) == library::Kind::Video;
        self.moving.set(on);
        self.bar.set_visible(on && film);
        self.show_playing(false);
        self.big.set_visible(on);
    }
    fn show_playing(&self, on: bool) {
        let tip = if on { "Pause (Space)" } else { "Play (Space)" };
        set_icon(&self.play, if on { "pause" } else { "play" }, tip);
        self.big.set_visible(!on);
        self.moved.set(std::time::Instant::now());
    }
    fn show_time(&self, at: f64, length: f64) {
        show_time(&self.timeline, &self.time, at, length);
    }
    /// Position and length in seconds while a file is loaded for playback.
    pub fn clock(&self) -> Option<(f64, f64)> {
        let player = self.player.borrow();
        let c = &player.as_ref()?.clock;
        let length = match c.length.load(Ordering::Relaxed) {
            0 => self.length.get(),
            ms => ms as f64 / 1000.,
        };
        Some((c.position.load(Ordering::Relaxed) as f64 / 1000., length))
    }
    pub fn seek(self: &Rc<Self>, to: f64) {
        if self.player.borrow().is_none() {
            self.toggle();
        }
        let Some((_, length)) = self.clock() else {
            return;
        };
        let ms = (to.clamp(0., length) * 1000.) as u64;
        if let Some(p) = self.player.borrow().as_ref() {
            p.clock.position.store(ms, Ordering::Relaxed);
            p.clock.seek.store(ms, Ordering::Relaxed);
        }
        self.tick();
    }
    pub fn skip(self: &Rc<Self>, by: f64) {
        if let Some((at, _)) = self.clock() {
            self.seek(at + by);
        }
    }
    /// Follow playback, and fade the controls once the pointer rests.
    fn tick(&self) {
        if let Some((at, length)) = self.clock() {
            self.show_time(at.min(length), length);
        }
        let playing = self
            .player
            .borrow()
            .as_ref()
            .is_some_and(|p| !p.paused.load(Ordering::Relaxed));
        let now = std::time::Instant::now();
        let near = self.mute.is_mapped() && self.near.iter().any(|m| m.contains_pointer());
        if near {
            self.moved.set(now);
            self.linger
                .set(self.linger.get().max(now + Duration::from_millis(300)));
        }
        let open = self.mute.is_mapped() && now < self.linger.get();
        if open
            && let Some(over) = self.loud.parent()
            && let Some(speaker) = self.mute.compute_bounds(&over)
            && let Some(bar) = self.bar.compute_bounds(&over)
        {
            // Exactly as wide as the speaker button and resting on the bar.
            self.loud.set_width_request(speaker.width() as i32);
            self.loud
                .set_margin_end(over.width() - (speaker.x() + speaker.width()) as i32);
            self.loud.set_margin_bottom(over.height() - bar.y() as i32);
        }
        self.loud.set_visible(open);
        let rest = playing && self.moved.get().elapsed() > Duration::from_millis(2500);
        self.bar.set_opacity(if rest { 0. } else { 1. });
    }
    pub fn toggle(self: &Rc<Self>) {
        if !self.moving.get() {
            return;
        }
        if let Some(player) = self.player.borrow().as_ref() {
            let resume = player.paused.fetch_xor(true, Ordering::Relaxed);
            self.show_playing(resume);
            (self.report)(if resume { "Playing" } else { "Paused" });
            return;
        }
        self.show_playing(true);
        (self.report)("Playing");
        let weak = Rc::downgrade(self);
        let player = playback(
            self.source(self.index.get()).path,
            &self.picture,
            self.settings.hardware,
            !self.bar.is_visible(),
            edge_limit(self.settings.viewer_ram.max(32 << 20)).clamp(1, 2160),
            move |error| {
                if let Some(v) = weak.upgrade() {
                    (v.report)(&format!("Playback unavailable. {error}"));
                    v.playable(false);
                    // The failed stream has already stopped. Navigation drops
                    // its handle after this callback has left the main loop.
                }
            },
        );
        let (percent, muted) = self.volume.get();
        let heard = if muted { 0 } else { percent };
        player.set_volume(heard);
        self.player.replace(Some(player));
    }
    /// Stop playback and decoding before the widget goes away.
    pub fn stop(&self) {
        self.jobs.close();
        self.player.take();
    }
    pub fn fullscreen(&self, on: bool) {
        self.strip.set_visible(!on);
    }
}

pub(super) fn show_time(timeline: &gtk::Scale, time: &gtk::Label, at: f64, length: f64) {
    timeline.set_range(0., length.max(0.1));
    timeline.set_value(at);
    let text = |s: f64| format!("{}:{:02}", s as u64 / 60, s as u64 % 60);
    time.set_label(&format!("{} / {}", text(at), text(length)));
}

pub(super) struct Transport {
    pub bar: gtk::Box,
    pub play: gtk::Button,
    pub timeline: gtk::Scale,
    pub time: gtk::Label,
    pub mute: gtk::Button,
}

pub(super) fn transport() -> Transport {
    let bar = hbox(10);
    bar.add_css_class("player-bar");
    bar.set_valign(gtk::Align::End);
    let play = icon_button("play", "Play (Space)");
    let time = label("", &[]);
    let timeline = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0., 1., 0.1);
    timeline.set_hexpand(true);
    timeline.update_property(&[gtk::accessible::Property::Label("Playback position")]);
    bar.append(&play);
    bar.append(&timeline);
    bar.append(&time);
    let mute = icon_button("volume", "Mute (M)");
    bar.append(&mute);
    Transport {
        bar,
        play,
        timeline,
        time,
        mute,
    }
}

pub fn show(
    items: Files,
    index: usize,
    seed: Option<gdk::Paintable>,
    settings: Settings,
    select: impl Fn(usize, i64) + 'static,
    report: impl Fn(&str) + 'static,
) -> Rc<Viewer> {
    let widget = vbox(0);
    widget.add_css_class("viewer");
    widget.set_hexpand(true);
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Contain);
    // Keep an explicit container so the viewport can fill the window while the
    // picture itself is centered at an exact zoom.
    let canvas = hbox(0);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    canvas.append(&picture);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&canvas)
        .hexpand(true)
        .vexpand(true)
        .focusable(true)
        .build();
    let over = gtk::Overlay::new();
    over.set_child(Some(&scroll));
    let play = icon_button("play", "Play (Space)");
    play.add_css_class("play");
    play.set_halign(gtk::Align::Center);
    play.set_valign(gtk::Align::Center);
    play.set_visible(false);
    over.add_overlay(&play);
    let big = play;
    let Transport {
        bar,
        play,
        timeline,
        time,
        mute,
    } = transport();
    bar.set_visible(false);
    let level = gtk::Scale::with_range(gtk::Orientation::Vertical, 0., 100., 5.);
    level.set_inverted(true);
    level.set_height_request(120);
    level.set_halign(gtk::Align::Center);
    level.update_property(&[gtk::accessible::Property::Label("Volume")]);
    let loud = vbox(0);
    loud.add_css_class("loud");
    loud.set_halign(gtk::Align::End);
    loud.set_valign(gtk::Align::End);
    loud.set_visible(false);
    loud.append(&level);
    let near = [(); 2].map(|_| gtk::EventControllerMotion::new());
    mute.add_controller(near[0].clone());
    loud.add_controller(near[1].clone());
    over.add_overlay(&bar);
    over.add_overlay(&loud);
    let lost = vbox(14);
    lost.set_halign(gtk::Align::Center);
    lost.set_valign(gtk::Align::Center);
    lost.set_visible(false);
    lost.append(&mascot(Pose::Confused, 120));
    let lost_text = label("", &["subtle"]);
    lost_text.set_wrap(true);
    lost_text.set_max_width_chars(40);
    lost_text.set_justify(gtk::Justification::Center);
    lost.append(&lost_text);
    over.add_overlay(&lost);
    let steps = [
        ("previous", "Previous (←)", gtk::Align::Start, -1),
        ("next", "Next (→)", gtk::Align::End, 1),
    ]
    .map(|(name, tip, align, step)| {
        let b = icon_button(name, tip);
        b.add_css_class("step");
        b.set_halign(align);
        b.set_valign(gtk::Align::Center);
        over.add_overlay(&b);
        (b, step)
    });
    widget.append(&over);
    let film = hbox(4);
    film.set_halign(gtk::Align::Center);
    let strip = gtk::ScrolledWindow::builder()
        .child(&film)
        .css_classes(["film"])
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hscrollbar_policy(gtk::PolicyType::External)
        .build();
    widget.append(&strip);
    let (jobs, requests) = bounded(1);
    let (tx, rx) = bounded(1);
    let budget = settings.viewer_ram;
    thread::spawn(move || worker(requests, tx, budget));
    let viewer = Rc::new(Viewer {
        widget,
        picture,
        scroll,
        film,
        strip,
        thumbs: Default::default(),
        film_first: Cell::new(0),
        moving: Cell::new(false),
        play: play.clone(),
        big: big.clone(),
        bar,
        time,
        timeline: timeline.clone(),
        loud,
        near,
        linger: Cell::new(std::time::Instant::now()),
        mute: mute.clone(),
        level: level.clone(),
        volume: Cell::new((settings.volume, settings.muted)),
        lost,
        lost_text,
        save_volume: Default::default(),
        length: Cell::new(0.),
        moved: Cell::new(std::time::Instant::now()),
        player: Default::default(),
        items,
        index: Cell::new(index),
        generation: Cell::new(0),
        zoom: Cell::new(0.),
        zoom_anchor: Default::default(),
        original: Cell::new(0),
        quality: Cell::new(0),
        settings,
        jobs,
        select: Box::new(select),
        report: Box::new(report),
    });
    let weak = Rc::downgrade(&viewer);
    glib::spawn_future_local(async move {
        while let Ok(update) = rx.recv().await {
            let Some(v) = weak.upgrade() else {
                break;
            };
            v.update(update);
        }
    });
    for (b, step) in steps {
        let weak = Rc::downgrade(&viewer);
        b.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.step(step);
            }
        });
    }
    for b in [play, big] {
        let weak = Rc::downgrade(&viewer);
        b.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                v.toggle();
            }
        });
    }
    let weak = Rc::downgrade(&viewer);
    timeline.connect_change_value(move |_, _, to| {
        if let Some(v) = weak.upgrade() {
            v.seek(to);
        }
        glib::Propagation::Stop
    });
    let (percent, muted) = viewer.volume.get();
    viewer.set_volume(percent, muted);
    viewer.linger.set(std::time::Instant::now());
    let weak = Rc::downgrade(&viewer);
    mute.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade() {
            v.mute();
        }
    });
    let weak = Rc::downgrade(&viewer);
    level.connect_change_value(move |_, _, to| {
        if let Some(v) = weak.upgrade() {
            v.set_volume(to.clamp(0., 100.) as u32, false);
        }
        glib::Propagation::Stop
    });
    let motion = gtk::EventControllerMotion::new();
    let weak = Rc::downgrade(&viewer);
    motion.connect_motion(move |_, _, _| {
        if let Some(v) = weak.upgrade() {
            v.moved.set(std::time::Instant::now());
        }
    });
    over.add_controller(motion);
    let weak = Rc::downgrade(&viewer);
    glib::timeout_add_local(Duration::from_millis(100), move || {
        let Some(v) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        v.tick();
        glib::ControlFlow::Continue
    });
    let drag = gtk::GestureDrag::new();
    let origin = Rc::new(Cell::new((0., 0.)));
    let weak = Rc::downgrade(&viewer);
    let start = origin.clone();
    drag.connect_drag_begin(move |_, _, _| {
        if let Some(v) = weak.upgrade() {
            v.scroll.grab_focus();
            start.set((
                v.scroll.hadjustment().value(),
                v.scroll.vadjustment().value(),
            ));
        }
    });
    let weak = Rc::downgrade(&viewer);
    drag.connect_drag_update(move |_, dx, dy| {
        if let Some(v) = weak.upgrade() {
            let (x, y) = origin.get();
            v.scroll.hadjustment().set_value(x - dx);
            v.scroll.vadjustment().set_value(y - dy);
        }
    });
    let weak = Rc::downgrade(&viewer);
    drag.connect_drag_end(move |_, dx, dy| {
        // A press that did not pan is a click.
        if dx.abs() < 5.
            && dy.abs() < 5.
            && let Some(v) = weak.upgrade()
        {
            v.toggle();
        }
    });
    // The picture moves with the adjustments; gesture offsets must stay in
    // the stationary viewport's coordinate system.
    viewer.scroll.add_controller(drag);
    for (i, adjustment) in [viewer.scroll.hadjustment(), viewer.scroll.vadjustment()]
        .into_iter()
        .enumerate()
    {
        let weak = Rc::downgrade(&viewer);
        adjustment.connect_changed(move |a| {
            if let Some(v) = weak.upgrade()
                && let Some(value) = v.zoom_anchor[i].take()
            {
                a.set_value(value);
            }
        });
    }
    let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&viewer);
    wheel.connect_scroll(move |controller, _, dy| {
        let Some(v) = weak.upgrade() else {
            return glib::Propagation::Proceed;
        };
        let point = controller
            .current_event()
            .and_then(|event| event.position())
            .and_then(|(x, y)| {
                let native = v.scroll.native()?.upcast::<gtk::Widget>();
                native.compute_point(&v.scroll, &gtk::graphene::Point::new(x as f32, y as f32))
            })
            .unwrap_or_else(|| {
                gtk::graphene::Point::new(
                    v.scroll.width() as f32 / 2.,
                    v.scroll.height() as f32 / 2.,
                )
            });
        v.wheel_zoom(
            dy,
            controller
                .current_event_state()
                .contains(gdk::ModifierType::CONTROL_MASK),
            point.x() as f64,
            point.y() as f64,
        )
        .into()
    });
    viewer.scroll.add_controller(wheel);
    viewer.picture.set_paintable(seed.as_ref());
    // Wait for a real allocation before choosing decode and strip sizes.
    let weak = Rc::downgrade(&viewer);
    glib::idle_add_local_once(move || {
        if let Some(v) = weak.upgrade() {
            v.scroll.grab_focus();
            v.navigate(v.index.get(), seed);
        }
    });
    viewer
}

/// Reads the `m:ss` preview badge.
fn seconds(badge: &str) -> Option<f64> {
    let (m, s) = badge.split_once(':')?;
    Some(m.parse::<f64>().ok()? * 60. + s.parse::<f64>().ok()?)
}

#[test]
fn badge_length() {
    assert_eq!(seconds("1:08"), Some(68.));
    assert_eq!(seconds("▶"), None);
}

#[test]
fn budget_reserves_space_for_in_flight_frames() {
    assert_eq!(edge_limit(0), 0);
    assert_eq!(edge_limit(32 * 1024 * 1024), 1024);
    assert_eq!(edge_limit(usize::MAX), 4096);
}

#[test]
fn viewer_cache_keeps_recent_neighbors_within_budget() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("neighbor.png");
    let image =
        gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, true, 8, 64, 64).unwrap();
    image.fill(0x123456ff);
    image.savev(&path, "png", &[])?;
    let mut lru = Lru::default();
    let mut source = Source {
        id: 1,
        revision: library::revision(&path).unwrap(),
        path,
    };
    let budget = 2 * 4 * 32 * 32;
    for id in [1, 2, 1, 3] {
        source.id = id;
        lru.fetch(&source, 32, budget)?;
        assert!(lru.bytes <= budget);
    }
    assert_eq!(
        lru.entries.iter().map(|(s, _, _)| s.id).collect::<Vec<_>>(),
        [1, 3]
    );
    lru.fetch(&source, 64, budget)?;
    assert!(lru.bytes <= budget);
    Ok(())
}

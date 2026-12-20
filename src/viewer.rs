//! Local viewer. GTK state stays on the main context. A latest-request queue
//! bounds navigation work, and just one GStreamer pipeline runs at a time.
use crate::{
    library::{self, Item, Revision},
    media::{self, Preview},
    preferences::Settings,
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
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

fn texture(p: &Preview) -> gdk::MemoryTexture {
    let format = if p.alpha {
        gdk::MemoryFormat::R8g8b8a8
    } else {
        gdk::MemoryFormat::R8g8b8
    };
    gdk::MemoryTexture::new(p.width, p.height, format, &p.bytes, p.stride)
}

struct Play {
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
            if !playing {
                thread::sleep(Duration::from_millis(20));
                continue;
            }
            if let Some(sample) = sink.try_pull_sample(gst::ClockTime::from_mseconds(20)) {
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
    static PLAYER: OnceLock<Sender<Play>> = OnceLock::new();
    let player = PLAYER.get_or_init(|| {
        let (tx, rx) = bounded::<Play>(1);
        thread::spawn(move || {
            while let Ok(job) = rx.recv_blocking() {
                if job.frames.is_closed() {
                    continue;
                }
                let mut result = stream(&job, job.hardware);
                if result.is_err() && job.hardware && !job.frames.is_closed() {
                    result = stream(&job, false);
                }
                if let Err(e) = result {
                    let _ = job.frames.force_send(Err(e));
                }
            }
        });
        tx
    });
    let (tx, rx) = bounded(1);
    let paused = Arc::new(AtomicBool::new(false));
    let _ = player.force_send(Play {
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
        paused,
        frames,
        task,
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
        path,
        hardware: false,
        muted: true,
        edge: 512,
        paused: Arc::new(AtomicBool::new(false)),
        frames: tx,
    };
    let handle = thread::spawn(move || stream(&play, false));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while rx.is_empty() && !rx.is_closed() && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(15));
    }
    rx.close();
    handle.join().unwrap()?;
    let preview = rx.try_recv()??;
    assert_eq!((preview.width, preview.height), (80, 48));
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

struct Viewer {
    title: gtk::Label,
    status: gtk::Label,
    picture: gtk::Picture,
    scroll: gtk::ScrolledWindow,
    film: gtk::Box,
    thumbs: RefCell<Vec<(gtk::Picture, gtk::Label)>>,
    tags: gtk::Label,
    play: gtk::Button,
    player: RefCell<Option<Hover>>,
    items: Vec<Item>,
    root: PathBuf,
    index: Cell<usize>,
    generation: Cell<u64>,
    zoom: Cell<f64>,
    original: Cell<i32>,
    quality: Cell<i32>,
    settings: Settings,
    jobs: Sender<Request>,
    select: Box<dyn Fn(usize)>,
}

fn button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(tip)
        .build()
}

impl Viewer {
    fn source(&self, i: usize) -> Source {
        let item = &self.items[i];
        Source {
            id: item.id,
            path: self.root.join(&item.path),
            revision: item.revision,
        }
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
        self.index.set(index);
        self.quality.set(0);
        self.zoom.set(0.);
        self.original.set(0);
        self.resize();
        self.picture.set_paintable(seed.as_ref());
        self.status.set_text("Loading…");
        let item = &self.items[index];
        self.title.set_text(&format!(
            "{} / {}    {}",
            index + 1,
            self.items.len(),
            item.path.display()
        ));
        self.tags.set_text(&if item.tags.is_empty() {
            String::from("No tags")
        } else {
            item.tags
                .iter()
                .map(|(c, t)| format!("{c}  ·  {t}"))
                .collect::<Vec<_>>()
                .join("\n")
        });
        self.play.set_icon_name("media-playback-start-symbolic");
        self.play.set_sensitive(false);
        self.request();
    }
    fn step(self: &Rc<Self>, delta: isize) {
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
            for i in index.saturating_sub(3)..(index + 4).min(self.items.len()) {
                let picture = gtk::Picture::new();
                picture.set_content_fit(gtk::ContentFit::Cover);
                picture.set_size_request(72, 62);
                let overlay = gtk::Overlay::new();
                overlay.set_child(Some(&picture));
                let label = gtk::Label::builder()
                    .halign(gtk::Align::End)
                    .valign(gtk::Align::End)
                    .css_classes(["osd"])
                    .build();
                overlay.add_overlay(&label);
                let b = gtk::Button::builder()
                    .child(&overlay)
                    .tooltip_text(self.items[i].path.to_string_lossy())
                    .build();
                if i == index {
                    b.add_css_class("accent-button");
                }
                let weak = Rc::downgrade(self);
                b.connect_clicked(move |_| {
                    if let Some(v) = weak.upgrade() {
                        v.navigate(i, None);
                    }
                });
                self.film.append(&b);
                self.thumbs.borrow_mut().push((picture, label));
                film.push(self.source(i));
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
            progressive: self.settings.progressive,
        });
    }

    fn update(&self, u: Update) {
        if u.generation != self.generation.get() {
            return;
        }
        if let Some(i) = u.slot {
            if let Some((pic, label)) = self.thumbs.borrow().get(i)
                && let Ok(p) = u.result
            {
                pic.set_paintable(Some(&texture(&p)));
                label.set_text(p.badge.as_deref().unwrap_or(""));
            }
            return;
        }
        if self.player.borrow().is_some() {
            return;
        }
        match u.result {
            Ok(p) => {
                let edge = p.width.max(p.height);
                if edge < self.quality.get() {
                    return;
                }
                self.quality.set(edge);
                self.original.set(edge.max(u.original));
                self.play.set_sensitive(p.badge.is_some());
                self.picture.set_paintable(Some(&texture(&p)));
                self.resize();
                let text = if let Some(duration) = p.badge {
                    format!("{duration}   •   Space to play")
                } else if self.zoom.get() > 0. && self.original.get() > edge {
                    format!("Showing {edge}px preview • full detail exceeds the viewer limit")
                } else {
                    format!(
                        "{} × {} preview   •   Drag to pan   •   Esc to return",
                        p.width, p.height
                    )
                };
                self.status.set_text(&text);
            }
            Err(e) => self.status.set_text(&e.to_string()),
        }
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
    fn zoom(self: &Rc<Self>, factor: f64) {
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
        if was_fit && factor > 0. && self.player.borrow().is_none() {
            self.request();
        }
    }
    fn toggle(self: &Rc<Self>) {
        if !self.play.is_sensitive() {
            return;
        }
        if let Some(player) = self.player.borrow().as_ref() {
            let resume = player.paused.fetch_xor(true, Ordering::Relaxed);
            self.play.set_icon_name(if resume {
                "media-playback-pause-symbolic"
            } else {
                "media-playback-start-symbolic"
            });
            self.status
                .set_text(if resume { "Playing" } else { "Paused" });
            return;
        }
        self.play.set_icon_name("media-playback-pause-symbolic");
        self.status.set_text("Playing");
        let weak = Rc::downgrade(self);
        let player = playback(
            self.source(self.index.get()).path,
            &self.picture,
            self.settings.hardware,
            false,
            edge_limit(self.settings.viewer_ram.max(32 << 20)).clamp(1, 2160),
            move |error| {
                if let Some(v) = weak.upgrade() {
                    v.status
                        .set_text(&format!("Playback unavailable • {error}"));
                    v.play.set_sensitive(false);
                    // The failed stream has already stopped. Navigation drops
                    // its handle after this callback has left the main loop.
                }
            },
        );
        self.player.replace(Some(player));
    }
}

fn fullscreen(window: &adw::Window) {
    if window.is_fullscreen() {
        window.unfullscreen()
    } else {
        window.fullscreen()
    }
}

pub fn show(
    parent: &adw::ApplicationWindow,
    items: Vec<Item>,
    root: PathBuf,
    index: usize,
    seed: Option<gdk::Paintable>,
    settings: Settings,
    select: impl Fn(usize) + 'static,
) {
    if index >= items.len() {
        return;
    }
    let window = adw::Window::builder()
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .title("DragonStash Viewer")
        .default_width(1080)
        .default_height(740)
        .build();
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    window.set_content(Some(&content));
    let header = adw::HeaderBar::new();
    let title = gtk::Label::builder()
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .max_width_chars(40)
        .build();
    header.set_title_widget(Some(&title));
    let prev = button("go-previous-symbolic", "Previous (←)");
    let next = button("go-next-symbolic", "Next (→)");
    let play = button("media-playback-start-symbolic", "Play or pause (Space)");
    let fit = button("zoom-fit-best-symbolic", "Fit (0)");
    let actual = button("zoom-original-symbolic", "Actual size (1)");
    let smaller = button("zoom-out-symbolic", "Zoom out (−)");
    let larger = button("zoom-in-symbolic", "Zoom in (+)");
    let full = button("view-fullscreen-symbolic", "Fullscreen (F11)");
    let strip = button("view-grid-symbolic", "Toggle filmstrip");
    let info = button("sidebar-show-right-symbolic", "Toggle tags");
    for b in [&prev, &next, &play] {
        header.pack_start(b);
    }
    for b in [&info, &strip, &full, &actual, &fit, &larger, &smaller] {
        header.pack_end(b);
    }
    content.append(&header);
    let center = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    let picture = gtk::Picture::new();
    picture.set_content_fit(gtk::ContentFit::Contain);
    // Keep an explicit container so the viewport can fill the window while the
    // picture itself is centered at an exact zoom.
    let canvas = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    picture.set_hexpand(true);
    picture.set_vexpand(true);
    canvas.append(&picture);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&canvas)
        .hexpand(true)
        .vexpand(true)
        .build();
    center.append(&scroll);
    let tags = gtk::Label::builder()
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.)
        .yalign(0.)
        .css_classes(["panel"])
        .build();
    let sidebar = gtk::ScrolledWindow::builder()
        .child(&tags)
        .width_request(250)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .visible(false)
        .build();
    center.append(&sidebar);
    content.append(&center);
    let film = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    film.set_halign(gtk::Align::Center);
    let strip_scroll = gtk::ScrolledWindow::builder()
        .child(&film)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .build();
    content.append(&strip_scroll);
    let status = gtk::Label::builder()
        .css_classes(["status"])
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .build();
    content.append(&status);
    let (jobs, requests) = bounded(1);
    let (tx, rx) = bounded(1);
    let budget = settings.viewer_ram;
    thread::spawn(move || worker(requests, tx, budget));
    let viewer = Rc::new(Viewer {
        title,
        status,
        picture,
        scroll,
        film,
        thumbs: Default::default(),
        tags,
        play: play.clone(),
        player: Default::default(),
        items,
        root,
        index: Cell::new(index),
        generation: Cell::new(0),
        zoom: Cell::new(0.),
        original: Cell::new(0),
        quality: Cell::new(0),
        settings,
        jobs,
        select: Box::new(select),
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

    let bind = |button: &gtk::Button, action: fn(&Rc<Viewer>)| {
        let weak = Rc::downgrade(&viewer);
        button.connect_clicked(move |_| {
            if let Some(v) = weak.upgrade() {
                action(&v);
            }
        });
    };
    bind(&prev, |v| v.step(-1));
    bind(&next, |v| v.step(1));
    bind(&play, Viewer::toggle);
    bind(&fit, |v| v.zoom(0.));
    bind(&actual, |v| v.zoom(1.));
    bind(&larger, |v| v.zoom(1.25));
    bind(&smaller, |v| v.zoom(0.8));
    let weak = window.downgrade();
    full.connect_clicked(move |_| {
        if let Some(window) = weak.upgrade() {
            fullscreen(&window);
        }
    });
    info.connect_clicked(move |_| sidebar.set_visible(!sidebar.is_visible()));
    let weak = Rc::downgrade(&viewer);
    strip.connect_clicked(move |_| {
        if let Some(v) = weak.upgrade() {
            let visible = !strip_scroll.is_visible();
            strip_scroll.set_visible(visible);
            v.film.set_visible(visible);
            v.request();
        }
    });

    let drag = gtk::GestureDrag::new();
    let origin = Rc::new(Cell::new((0., 0.)));
    let weak = Rc::downgrade(&viewer);
    let start = origin.clone();
    drag.connect_drag_begin(move |_, _, _| {
        if let Some(v) = weak.upgrade() {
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
    viewer.picture.add_controller(drag);
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&viewer);
    let win = window.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        let (Some(v), Some(window)) = (weak.upgrade(), win.upgrade()) else {
            return glib::Propagation::Proceed;
        };
        match key {
            gdk::Key::Escape => window.close(),
            gdk::Key::F11 | gdk::Key::f => fullscreen(&window),
            gdk::Key::Left => v.step(-1),
            gdk::Key::Right => v.step(1),
            gdk::Key::space => v.toggle(),
            gdk::Key::_0 => v.zoom(0.),
            gdk::Key::_1 => v.zoom(1.),
            gdk::Key::plus | gdk::Key::equal => v.zoom(1.25),
            gdk::Key::minus => v.zoom(0.8),
            _ => return glib::Propagation::Proceed,
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);
    window.present();
    viewer.navigate(index, seed);
    window.connect_close_request(move |_| {
        viewer.jobs.close();
        viewer.player.take();
        (viewer.select)(viewer.index.get());
        glib::Propagation::Proceed
    });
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

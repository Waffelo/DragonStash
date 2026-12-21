use super::*;
use crate::widgets::*;
use scheduler::{Job, Motion, Request, Source, Ticket};
use std::collections::{HashMap, HashSet};

pub const AUTOPLAY: usize = 8;

#[derive(Default)]
pub struct Tiles {
    pub bound: RefCell<HashMap<usize, Binding>>,
    serial: Cell<u64>,
    scheduled: Cell<bool>,
    motion: Cell<Motion>,
    settle: RefCell<Option<glib::SourceId>>,
    hover: RefCell<Option<(usize, viewer::Hover)>>,
    hover_delay: RefCell<Option<glib::SourceId>>,
    /// Looping tiles, limited to AUTOPLAY at once.
    pub auto: RefCell<HashMap<usize, (Ticket, viewer::Hover)>>,
    pointer: Cell<Option<usize>>,
    pressure: Cell<bool>,
    rebuild: Cell<Option<u32>>,
    /// Missing files a sync will bring back, and those that just arrived.
    pub returning: RefCell<HashSet<PathBuf>>,
    pub landed: RefCell<HashSet<PathBuf>>,
    /// The file being downloaded and how much of it is here.
    active: RefCell<Option<(PathBuf, f64)>>,
}

/// Covers a tile that has no picture: rising water while it downloads,
/// otherwise the mascot and a line of text.
struct Wait {
    frame: gtk::Overlay,
    tank: Tank,
    cover: gtk::Box,
    path: PathBuf,
    list: bool,
}
impl Wait {
    fn show(&self, state: &str, text: &str, part: Option<f64>) {
        for class in ["waiting", "loading"] {
            self.frame.remove_css_class(class);
        }
        if !state.is_empty() {
            self.frame.add_css_class(state);
        }
        self.cover.set_visible(!text.is_empty() && !self.list);
        let words: gtk::Label = self.cover.last_child().and_downcast().unwrap();
        words.set_label(text);
        // The water is the progress, so the picture makes room for it.
        words.prev_sibling().unwrap().set_visible(part.is_none());
        self.tank.fill(part);
    }
}

pub struct Binding {
    ticket: Ticket,
    pub source: Source,
    pub picture: gtk::Picture,
    pub quality: i32,
    texture: Option<gdk::MemoryTexture>,
    badge: Option<gtk::Label>,
    moving: bool,
    badged: bool,
    error: Option<gtk::Label>,
    failed: bool,
    missed: bool,
    missing: bool,
    wait: Option<Wait>,
    since: u64,
}
impl Binding {
    fn ask(&self, priority: u32, size: i32, cached_only: bool) -> Option<Request> {
        if self.failed || self.quality >= size || cached_only && self.missed {
            return None;
        }
        Some(Request {
            priority,
            job: Job {
                source: self.source.clone(),
                size,
                cached_only,
            },
            tickets: vec![self.ticket],
        })
    }
}
fn now() -> u64 {
    glib::monotonic_time() as u64 / 1000
}
fn inner<T: IsA<gtk::Widget>>(o: &gtk::Overlay, n: usize) -> T {
    let mut child = o.first_child().unwrap();
    for _ in 0..n {
        child = child.next_sibling().unwrap();
    }
    child.downcast().unwrap()
}
fn overlay(obj: &glib::Object) -> gtk::Overlay {
    let child = obj
        .downcast_ref::<gtk::ListItem>()
        .unwrap()
        .child()
        .unwrap();
    // List rows wrap the tile in a box with text columns.
    child
        .downcast()
        .unwrap_or_else(|row| row.first_child().unwrap().downcast().unwrap())
}
fn key(o: &gtk::Overlay) -> usize {
    o.as_ptr() as usize
}

impl Explorer {
    fn binding(&self, row: &Item, picture: gtk::Picture) -> Binding {
        let generation = self.tiles.serial.get() + 1;
        self.tiles.serial.set(generation);
        picture.set_paintable(gdk::Paintable::NONE);
        let source = Source {
            id: row.id,
            revision: row.revision,
            path: self.root.borrow().as_ref().unwrap().join(&row.path),
        };
        Binding {
            ticket: Ticket {
                id: row.id,
                revision: row.revision,
                generation,
            },
            source,
            picture,
            quality: 0,
            texture: None,
            badge: None,
            moving: false,
            badged: false,
            error: None,
            failed: row.missing,
            missed: false,
            missing: row.missing,
            wait: None,
            since: now(),
        }
    }
    fn show_wait(&self, b: &Binding) {
        let Some(w) = &b.wait else { return };
        if !b.missing {
            if b.quality == 0 && !b.failed {
                w.show("loading", "", None);
            }
            return;
        }
        let active = self.tiles.active.borrow();
        if let Some((_, part)) = active.as_ref().filter(|a| a.0 == w.path) {
            w.show("", &format!("{:.0}%", part * 100.), Some(*part));
        } else if self.tiles.landed.borrow().contains(&w.path) {
            w.show("", "100%", Some(1.));
        } else if self.sync.running.get() && self.tiles.returning.borrow().contains(&w.path) {
            w.show("waiting", "Waiting to download", None);
        } else {
            w.show("", "Missing file", None);
        }
    }
    /// Refresh every visible tile that has no file.
    pub fn show_waits(&self) {
        if !self.sync.running.get() {
            self.tiles.active.take();
        }
        for b in self.tiles.bound.borrow().values().filter(|b| b.missing) {
            self.show_wait(b);
        }
    }
    pub fn coming(&self, p: &library::sync::Progress) {
        let part = p.bytes as f64 / p.total.max(1) as f64;
        let next = (PathBuf::from(&p.name), part);
        let old = self.tiles.active.replace(Some(next.clone()));
        if let Some((path, _)) = old
            && path != next.0
        {
            self.tiles.landed.borrow_mut().insert(path);
        }
        self.show_waits();
    }
    /// Show the selected file in the inspector, starting from its tile.
    pub fn preview(&self, row: Option<&Item>) {
        let picture = self.inspector.picture.clone();
        picture.set_paintable(gdk::Paintable::NONE);
        self.tiles.bound.borrow_mut().remove(&0);
        if let Some(row) = row {
            let mut b = self.binding(row, picture);
            let mut bound = self.tiles.bound.borrow_mut();
            if let Some(tile) = bound.values().find(|t| t.source == b.source) {
                b.texture = tile.texture.clone();
                b.picture.set_paintable(b.texture.as_ref());
                b.quality = tile.quality;
            }
            bound.insert(0, b);
        }
        self.schedule();
    }
    /// Rebuild tiles after a size, layout or badge change.
    pub fn retile(&self) {
        let cfg = self.settings.borrow();
        let grid = self.get::<gtk::GridView>("grid");
        if cfg.list {
            grid.add_css_class("rows");
        } else {
            grid.remove_css_class("rows");
        }
        drop(cfg);
        self.fit_columns();
        if self.root.borrow().is_some() {
            let at = self.current();
            grid.set_factory(Some(&self.factory()));
            if let Some(at) = at {
                grid.scroll_to(at, gtk::ListScrollFlags::NONE, None);
            }
        } else {
            grid.set_factory(Some(&self.factory()));
        }
    }
    /// GTK keeps about 30 rows of the maximum column count alive, so never
    /// allow more columns than the window can show.
    fn fit_columns(&self) {
        self.fit_grid(&self.get("grid"), &self.get("gallery"));
    }

    pub(super) fn fit_grid(&self, grid: &gtk::GridView, scroll: &gtk::ScrolledWindow) {
        let cfg = self.settings.borrow();
        let width = scroll.width() - 14;
        let columns = if grid.has_css_class("rows") {
            1
        } else {
            (width / (cfg.tile + cfg.gap)).clamp(1, 40) as u32
        };
        if width > 0 && grid.max_columns() != columns {
            grid.set_max_columns(columns);
        }
    }
    fn blurred(&self, row: &Item) -> bool {
        match self.settings.borrow().blur {
            0 => false,
            1 => row
                .post
                .as_ref()
                .is_some_and(|p| p.rating.as_deref() != Some("s")),
            _ => true,
        }
    }
    fn factory(&self) -> gtk::SignalListItemFactory {
        let (list, tile) = {
            let cfg = self.settings.borrow();
            (cfg.list, if cfg.list { 44 } else { cfg.tile })
        };
        let factory = gtk::SignalListItemFactory::new();
        let s = self.clone();
        factory.connect_setup(move |_, obj| {
            let o = gtk::Overlay::new();
            o.set_size_request(tile, tile);
            o.set_overflow(gtk::Overflow::Hidden);
            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Cover);
            o.add_overlay(&picture);
            let badge = gtk::Label::new(None);
            badge.add_css_class("duration");
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::End);
            o.add_overlay(&badge);
            o.add_overlay(&gtk::Label::new(None));
            let check = icon("check");
            check.set_halign(gtk::Align::Start);
            check.set_valign(gtk::Align::Start);
            check.add_css_class("check");
            o.add_overlay(&check);
            let name = gtk::Label::builder()
                .ellipsize(gtk::pango::EllipsizeMode::Middle)
                .valign(gtk::Align::Start)
                .css_classes(["tile-name"])
                .build();
            o.add_overlay(&name);
            o.add_overlay(&Tank::new());
            let cover = vbox(8);
            cover.set_halign(gtk::Align::Center);
            cover.set_valign(gtk::Align::Center);
            cover.set_can_target(false);
            cover.set_visible(false);
            cover.append(&mascot(Pose::Confused, (tile / 3).min(72)));
            let words = label("", &["wait-text"]);
            words.set_halign(gtk::Align::Center);
            cover.append(&words);
            o.add_overlay(&cover);
            let id = key(&o);
            let motion = gtk::EventControllerMotion::new();
            let a = s.clone();
            motion.connect_enter(move |_, _, _| a.begin_hover(id));
            let a = s.clone();
            motion.connect_leave(move |_| {
                if a.tiles.pointer.get() == Some(id) {
                    a.stop_hover();
                }
            });
            o.add_controller(motion);
            let menu = gtk::GestureClick::builder().button(3).build();
            let a = s.clone();
            menu.connect_pressed(move |g, _, _, _| {
                // Selection synchronously rebinds the inspector in this same map.
                let at = a.tiles.bound.borrow().get(&id).map(|b| b.ticket.id);
                if let Some(at) = at {
                    a.select_for_menu(at);
                }
                if let Some(w) = g.widget() {
                    popup(&w, a.item_menu());
                }
            });
            o.add_controller(menu);
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            if list {
                let r = hbox(12);
                r.add_css_class("file-row");
                r.append(&o);
                for (width, class) in [(0, "setting-title"), (70, "subtle"), (84, "subtle")] {
                    let l = label("", &[class]);
                    l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                    l.set_hexpand(width == 0);
                    l.set_width_request(width);
                    r.append(&l);
                }
                li.set_child(Some(&r));
            } else {
                li.set_child(Some(&o));
            }
        });
        let s = self.clone();
        factory.connect_bind(move |_, obj| {
            let o = overlay(obj);
            let row = item(&obj.downcast_ref::<gtk::ListItem>().unwrap().item().unwrap());
            let mut b = s.binding(&row, inner(&o, 0));
            let badge: gtk::Label = inner(&o, 1);
            let error: gtk::Label = inner(&o, 2);
            let cfg = s.settings.borrow();
            let gif = row.kind() == library::Kind::Gif;
            badge.set_label(if gif { "GIF" } else { "▶" });
            let moving = row.kind() != library::Kind::Image && !row.missing;
            b.moving = moving;
            b.badged = !list;
            badge.set_visible(moving && b.badged);
            let name: gtk::Label = inner(&o, 4);
            let file = row.path.file_name().unwrap_or_default().to_string_lossy();
            name.set_label(&file);
            name.set_visible(cfg.filenames && !list);
            drop(cfg);
            if s.blurred(&row) {
                b.picture.add_css_class("blurred");
            } else {
                b.picture.remove_css_class("blurred");
            }
            if list {
                let texts = [
                    row.path.to_string_lossy().into_owned(),
                    file.rsplit('.').next().unwrap_or_default().to_uppercase(),
                    bytes(row.size),
                ];
                let mut next = o.next_sibling();
                for text in texts {
                    let l = next.and_downcast::<gtk::Label>().unwrap();
                    l.set_label(&text);
                    next = l.next_sibling();
                }
            }
            error.set_label(match row.missing {
                true if list => "!",
                _ => "",
            });
            b.picture.remove_css_class("fade-in");
            b.wait = Some(Wait {
                frame: o.clone(),
                tank: inner(&o, 5),
                cover: inner(&o, 6),
                path: row.path.clone(),
                list,
            });
            s.show_wait(&b);
            b.badge = Some(badge);
            b.error = Some(error);
            o.set_tooltip_text(Some(&row.path.to_string_lossy()));
            s.tiles.bound.borrow_mut().insert(key(&o), b);
            s.schedule();
        });
        let s = self.clone();
        factory.connect_unbind(move |_, obj| {
            let id = key(&overlay(obj));
            if s.tiles.pointer.get() == Some(id) {
                s.stop_hover();
            }
            s.tiles.auto.borrow_mut().remove(&id);
            if let Some(tile) = s.tiles.bound.borrow_mut().remove(&id) {
                tile.picture.set_paintable(gdk::Paintable::NONE);
            }
            s.schedule();
        });
        factory
    }
    pub fn install_grid(&self) {
        let grid = self.get::<gtk::GridView>("grid");
        grid.set_model(Some(&self.selection));
        let s = self.clone();
        grid.connect_activate(move |_, pos| s.open_viewer(pos));
        let adj = self.get::<gtk::ScrolledWindow>("gallery").vadjustment();
        let s = self.clone();
        adj.connect_value_changed(move |a| {
            s.stop_hover();
            let mut m = s.tiles.motion.get();
            m.scroll(now(), a.value());
            s.tiles.motion.set(m);
            if let Some(old) = s.tiles.settle.take() {
                old.remove();
            }
            let a = s.clone();
            s.tiles.settle.replace(Some(glib::timeout_add_local_once(
                Duration::from_millis(155),
                move || {
                    a.tiles.settle.take();
                    a.schedule();
                },
            )));
            s.schedule();
        });
        let s = self.clone();
        adj.connect_changed(move |_| s.schedule());
        let s = self.clone();
        grid.connect_scale_factor_notify(move |_| s.schedule());
        let s = self.clone();
        grid.connect_unmap(move |_| {
            s.stop_hover();
            let tiles = std::mem::take(&mut *s.tiles.auto.borrow_mut());
            for (id, _) in tiles {
                if let Some(b) = s.tiles.bound.borrow().get(&id) {
                    b.picture.set_paintable(b.texture.as_ref());
                }
            }
        });
        let s = self.clone();
        grid.connect_map(move |_| s.schedule());
        let s = self.clone();
        self.get::<adw::ApplicationWindow>("window")
            .connect_suspended_notify(move |_| s.schedule());
        let s = self.clone();
        self.get::<adw::ApplicationWindow>("window")
            .connect_is_active_notify(move |w| {
                if !w.is_active() {
                    s.stop_hover();
                }
            });
        let s = self.clone();
        gio::MemoryMonitor::dup_default().connect_low_memory_warning(move |_, _| {
            if !s.settings.borrow().adaptive || s.tiles.pressure.replace(true) {
                return;
            }
            let mut cfg = s.settings.borrow().clone();
            cfg.ram /= 2;
            cfg.workers = 1;
            s.pool.configure(&cfg);
            s.schedule();
            let a = s.clone();
            glib::timeout_add_local_once(Duration::from_secs(30), move || {
                a.tiles.pressure.set(false);
                a.pool.configure(&a.settings.borrow());
                a.schedule();
            });
        });
    }
    /// Play the first visible animations and stop those that left the view.
    fn autoplay(&self, gallery: &gtk::ScrolledWindow) {
        let window = self.get::<adw::ApplicationWindow>("window");
        let on = {
            let cfg = self.settings.borrow();
            cfg.autoplay
                && !cfg.list
                && gallery.is_mapped()
                && !window.is_suspended()
                && gtk::Settings::default().unwrap().is_gtk_enable_animations()
        };
        let bound = self.tiles.bound.borrow();
        let hovered = self.tiles.hover.borrow().as_ref().map(|h| h.0);
        let mut seen = vec![];
        for (&id, b) in bound.iter().filter(|_| on) {
            if id == 0 || !b.moving || b.failed || b.quality == 0 || hovered == Some(id) {
                continue;
            }
            if let Some(r) = b.picture.compute_bounds(gallery)
                && r.height() > 1.
                && r.y() + r.height() > 0.
                && r.y() < gallery.height() as f32
            {
                seen.push((r.y() as i32, r.x() as i32, id));
            }
        }
        seen.sort_unstable();
        seen.truncate(AUTOPLAY);
        let mut auto = self.tiles.auto.borrow_mut();
        auto.retain(|id, (ticket, _)| {
            let Some(b) = bound.get(id).filter(|b| b.ticket == *ticket) else {
                return false;
            };
            let keep = seen.iter().any(|s| s.2 == *id);
            if !keep {
                b.picture.set_paintable(b.texture.as_ref());
            }
            keep
        });
        if now() < self.tiles.motion.get().until {
            return;
        }
        let hardware = self.settings.borrow().hardware;
        for (_, _, id) in seen {
            let b = &bound[&id];
            auto.entry(id).or_insert_with(|| {
                let path = b.source.path.clone();
                (b.ticket, viewer::autoplay(path, &b.picture, hardware))
            });
        }
    }
    pub fn stop_hover(&self) {
        if let Some(delay) = self.tiles.hover_delay.take() {
            delay.remove();
        }
        self.tiles.pointer.set(None);
        if let Some((id, player)) = self.tiles.hover.take() {
            drop(player);
            if let Some(b) = self.tiles.bound.borrow().get(&id) {
                b.picture.set_paintable(b.texture.as_ref());
            }
            self.schedule();
        }
    }
    fn begin_hover(&self, id: usize) {
        if self.tiles.pointer.get() == Some(id) {
            return;
        }
        self.stop_hover();
        if !self.settings.borrow().hover
            || self.tiles.auto.borrow().contains_key(&id)
            || !gtk::Settings::default().unwrap().is_gtk_enable_animations()
        {
            return;
        }
        let Some(ticket) = self
            .tiles
            .bound
            .borrow()
            .get(&id)
            .filter(|b| b.moving && !b.failed)
            .map(|b| b.ticket)
        else {
            return;
        };
        self.tiles.pointer.set(Some(id));
        let s = self.clone();
        let delay = glib::timeout_add_local_once(
            Duration::from_millis(self.settings.borrow().hover_ms),
            move || {
                s.tiles.hover_delay.take();
                if s.tiles.pointer.get() != Some(id)
                    || !s.get::<adw::ApplicationWindow>("window").is_active()
                {
                    return;
                }
                s.play_hover(id, ticket);
            },
        );
        self.tiles.hover_delay.replace(Some(delay));
    }
    fn play_hover(&self, id: usize, ticket: Ticket) {
        if let Some(b) = self.tiles.bound.borrow().get(&id)
            && b.ticket == ticket
            && b.picture.is_mapped()
            && !b.failed
            && b.moving
            && !self.tiles.auto.borrow().contains_key(&id)
        {
            self.tiles.hover.replace(Some((
                id,
                viewer::hover(
                    b.source.path.clone(),
                    &b.picture,
                    self.settings.borrow().hardware,
                ),
            )));
            self.schedule();
        }
    }
    pub fn schedule(&self) {
        if self.tiles.scheduled.replace(true) {
            return;
        }
        let s = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(10), move || {
            s.tiles.scheduled.set(false);
            s.dispatch();
        });
    }
    pub fn reset_generation(&self) {
        self.tiles.rebuild.set(None);
        self.tiles.motion.set(Motion::default());
        self.pool.submit(Vec::new());
    }
    pub fn rebuild(&self) {
        self.tiles.rebuild.set(Some(0));
        self.schedule();
    }
    fn dispatch(&self) {
        if self.viewer.borrow().is_some() {
            return;
        }
        self.fit_columns();
        let gallery = self.get::<gtk::ScrolledWindow>("gallery");
        self.autoplay(&gallery);
        let motion = self.tiles.motion.get();
        let cfg = self.settings.borrow();
        let time = now();
        let mut batch = vec![];
        let idle = time >= motion.until
            && !self.tiles.pressure.get()
            && self.tiles.hover.borrow().is_none()
            && !self.working.get();
        for (&id, b) in self.tiles.bound.borrow().iter() {
            if id == 0 {
                if let Some(r) = b.ask(0, 512, false) {
                    batch.push(r);
                }
                continue;
            }
            let Some(rect) = b.picture.compute_bounds(&gallery) else {
                continue;
            };
            let y = rect.y();
            let height = gallery.height() as f32;
            if rect.height() < 1.0 {
                continue;
            }
            let (size, cached) = motion.tier(
                time,
                b.picture.width() * b.picture.scale_factor(),
                cfg.progressive,
            );
            if y + rect.height() > 0. && y < height {
                if let Some(r) = b.ask(1, size, cached) {
                    batch.push(r);
                }
            } else if idle {
                let distance = if y < 0. {
                    -y - rect.height()
                } else {
                    y - height
                };
                let rows = if motion.forward == (y >= height) {
                    cfg.rows
                } else {
                    cfg.rows.min(1)
                };
                if distance < rows as f32 * (rect.height() + cfg.gap as f32)
                    && let Some(r) = b.ask(2 + distance as u32, size, false)
                {
                    batch.push(r);
                }
            }
        }
        if idle
            && batch.is_empty()
            && (cfg.idle || self.tiles.rebuild.get().is_some())
            && self.pool.quiet()
        {
            let from = self.tiles.rebuild.get().unwrap_or(0);
            let end = (from + cfg.workers as u32).min(self.filtered.n_items());
            if from >= end && !cfg.idle {
                self.tiles.rebuild.set(None);
            }
            if from < end {
                self.tiles.rebuild.set(Some(end));
                for i in from..end {
                    let row = item(&self.filtered.item(i).unwrap());
                    if row.missing {
                        continue;
                    }
                    let source = Source {
                        id: row.id,
                        revision: row.revision,
                        path: self.root.borrow().as_ref().unwrap().join(row.path),
                    };
                    batch.push(Request {
                        priority: 10000,
                        job: Job {
                            source,
                            size: 256,
                            cached_only: false,
                        },
                        tickets: vec![],
                    });
                }
                if batch.is_empty() {
                    self.schedule();
                }
            }
        }
        if !batch.is_empty() || !idle || self.tiles.rebuild.get().is_none() {
            self.pool.submit(batch);
        }
    }
    pub fn present(&self, tickets: &[Ticket], job: Job, result: Result<media::Preview, String>) {
        let mut bound = self.tiles.bound.borrow_mut();
        for (&id, b) in bound.iter_mut() {
            if b.source != job.source
                || !tickets
                    .iter()
                    .any(|&t| b.ticket.accepts(t, b.quality, job.size))
            {
                continue;
            }
            match &result {
                Ok(p) => {
                    let format = if p.alpha {
                        gdk::MemoryFormat::R8g8b8a8
                    } else {
                        gdk::MemoryFormat::R8g8b8
                    };
                    let texture =
                        gdk::MemoryTexture::new(p.width, p.height, format, &p.bytes, p.stride);
                    if !self
                        .tiles
                        .hover
                        .borrow()
                        .as_ref()
                        .is_some_and(|h| h.0 == id)
                        && !self.tiles.auto.borrow().contains_key(&id)
                    {
                        b.picture.set_paintable(Some(&texture));
                    }
                    b.texture = Some(texture);
                    // Pictures that were ready at once stay instant.
                    let late = now() - b.since > 60;
                    if b.quality == 0 && id != 0 && (self.live.arrived(b.ticket.id) || late) {
                        b.picture.add_css_class("fade-in");
                    }
                    b.quality = job.size;
                    if let Some(w) = &b.wait {
                        w.show("", "", None);
                    }
                    if let Some(label) = &b.badge {
                        // The decoded bytes decide, whatever the extension says.
                        b.moving = p.badge.is_some();
                        label.set_visible(b.moving && b.badged);
                        if label.label() != "GIF" {
                            label.set_label(&format!("▷ {}", p.badge.as_deref().unwrap_or("")));
                        }
                    }
                }
                Err(_) if job.cached_only => b.missed = true,
                Err(e) => {
                    b.failed = true;
                    if let Some(w) = b.wait.as_ref().filter(|w| !w.list) {
                        w.show("", "No preview", None);
                    } else if let Some(label) = &b.error {
                        label.set_label("No preview");
                    } else {
                        self.inspector.meta.set_label(e);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
impl Explorer {
    pub fn exercise_context_click(&self, at: u32) {
        let id = self.at(at).unwrap().id;
        let overlay = self
            .tiles
            .bound
            .borrow()
            .values()
            .find(|b| {
                b.ticket.id == id
                    && b.picture.is_mapped()
                    && b.picture.parent().is_some_and(|p| p.is::<gtk::Overlay>())
            })
            .unwrap()
            .picture
            .parent()
            .unwrap();
        let gesture = overlay
            .observe_controllers()
            .iter::<glib::Object>()
            .filter_map(|c| c.ok()?.downcast::<gtk::GestureClick>().ok())
            .find(|g| g.button() == 3)
            .unwrap();
        gesture.emit_by_name::<()>("pressed", &[&1i32, &8f64, &8f64]);
        assert_eq!(self.current(), Some(at));
        overlay
            .last_child()
            .and_downcast::<gtk::Popover>()
            .unwrap()
            .popdown();
    }

    #[cfg(test)]
    pub fn exercise_hover(&self) {
        let candidates: Vec<_> = self
            .tiles
            .bound
            .borrow()
            .iter()
            .filter(|(_, b)| b.picture.is_mapped() && b.moving)
            .map(|(&id, b)| (id, b.ticket))
            .collect();
        assert_eq!(candidates.len(), 2);
        for (id, ticket) in candidates {
            self.stop_hover();
            assert!(self.tiles.hover.borrow().is_none());
            self.play_hover(id, ticket);
            assert_eq!(self.tiles.hover.borrow().as_ref().unwrap().0, id);
        }
        self.stop_hover();
        assert!(self.tiles.hover.borrow().is_none());
    }
    pub fn exercise_recycling(&self) {
        let (id, source, ticket, w, h) = {
            let map = self.tiles.bound.borrow();
            let (&id, b) = map
                .iter()
                .find(|(k, b)| **k != 0 && b.picture.width() > 0 && b.quality >= 256)
                .unwrap();
            (
                id,
                b.source.clone(),
                b.ticket,
                b.picture.width(),
                b.picture.height(),
            )
        };
        let request = |size| Job {
            source: source.clone(),
            size,
            cached_only: false,
        };
        let fake = |size| media::Preview {
            width: size,
            height: size,
            stride: size as usize * 4,
            alpha: true,
            badge: None,
            bytes: glib::Bytes::from_owned(vec![0u8; size as usize * size as usize * 4]),
        };
        self.tiles.bound.borrow_mut().get_mut(&id).unwrap().quality = 0;
        self.present(&[ticket], request(96), Ok(fake(96)));
        assert_eq!(self.tiles.bound.borrow()[&id].quality, 96);
        self.present(
            &[Ticket {
                generation: 0,
                ..ticket
            }],
            request(512),
            Ok(fake(512)),
        );
        assert_eq!(self.tiles.bound.borrow()[&id].quality, 96);
        self.present(&[ticket], request(256), Ok(fake(256)));
        self.present(&[ticket], request(96), Ok(fake(96)));
        let mut map = self.tiles.bound.borrow_mut();
        let tile = map.get_mut(&id).unwrap();
        assert_eq!(tile.quality, 256);
        assert_eq!((tile.picture.width(), tile.picture.height()), (w, h));
        tile.quality = 0;
        self.schedule();
    }
}

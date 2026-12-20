use super::*;
use scheduler::{Job, Motion, Request, Source, Ticket};
use std::collections::HashMap;

#[derive(Default)]
pub struct Tiles {
    pub bound: RefCell<HashMap<usize, Binding>>,
    serial: Cell<u64>,
    scheduled: Cell<bool>,
    motion: Cell<Motion>,
    settle: RefCell<Option<glib::SourceId>>,
    hover: RefCell<Option<(usize, viewer::Hover)>>,
    pointer: Cell<Option<usize>>,
    pressure: Cell<bool>,
    rebuild: Cell<Option<u32>>,
    viewing: Cell<bool>,
}

pub struct Binding {
    ticket: Ticket,
    source: Source,
    pub picture: gtk::Picture,
    pub quality: i32,
    texture: Option<gdk::MemoryTexture>,
    badge: Option<gtk::Label>,
    error: Option<gtk::Label>,
    failed: bool,
    missed: bool,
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
    obj.downcast_ref::<gtk::ListItem>()
        .unwrap()
        .child()
        .unwrap()
        .downcast()
        .unwrap()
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
            error: None,
            failed: row.missing,
            missed: false,
        }
    }
    pub fn inspect(&self) {
        let selected = self.selection.selected_item().as_ref().map(item);
        let picture = self.get::<gtk::Picture>("preview");
        let name = self.get::<gtk::Label>("filename");
        let info = self.get::<gtk::Label>("metadata");
        self.tiles.bound.borrow_mut().remove(&0);
        picture.set_paintable(gdk::Paintable::NONE);
        self.search.inspect(selected.as_ref());
        if let Some(row) = selected {
            name.set_label(&row.path.to_string_lossy());
            info.set_label(&format!(
                "Library ID   #{}\n\n{}",
                row.id,
                if row.missing {
                    "Missing file"
                } else {
                    "Available locally"
                }
            ));
            let mut b = self.binding(&row, picture);
            let mut bound = self.tiles.bound.borrow_mut();
            if let Some(tile) = bound.values().find(|t| t.source == b.source) {
                b.texture = tile.texture.clone();
                b.picture.set_paintable(b.texture.as_ref());
                b.quality = tile.quality;
            }
            bound.insert(0, b);
        } else {
            name.set_label("Select a file");
            info.set_label("");
        }
        self.schedule();
    }
    pub fn install_grid(&self) {
        let grid = self.get::<gtk::GridView>("grid");
        let factory = gtk::SignalListItemFactory::new();
        let s = self.clone();
        factory.connect_setup(move |_, obj| {
            let o = gtk::Overlay::new();
            o.set_size_request(172, 172);
            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Cover);
            o.add_overlay(&picture);
            let badge = gtk::Label::new(None);
            badge.add_css_class("duration");
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::End);
            o.add_overlay(&badge);
            o.add_overlay(&gtk::Label::new(None));
            let check = gtk::Image::from_icon_name("object-select-symbolic");
            check.set_halign(gtk::Align::Start);
            check.set_valign(gtk::Align::Start);
            check.add_css_class("check");
            o.add_overlay(&check);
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
            obj.downcast_ref::<gtk::ListItem>()
                .unwrap()
                .set_child(Some(&o));
        });
        let s = self.clone();
        factory.connect_bind(move |_, obj| {
            let o = overlay(obj);
            let row = item(&obj.downcast_ref::<gtk::ListItem>().unwrap().item().unwrap());
            let mut b = s.binding(&row, inner(&o, 0));
            let badge: gtk::Label = inner(&o, 1);
            let error: gtk::Label = inner(&o, 2);
            badge.set_label("▶");
            badge.set_visible(media::is_video(&row.path) && !row.missing);
            error.set_label(if row.missing { "Missing file" } else { "" });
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
            if let Some(tile) = s.tiles.bound.borrow_mut().remove(&id) {
                tile.picture.set_paintable(gdk::Paintable::NONE);
            }
            s.schedule();
        });
        grid.set_factory(Some(&factory));
        grid.set_model(Some(&self.selection));
        let s = self.clone();
        grid.connect_activate(move |grid, pos| {
            s.stop_hover();
            s.selection.set_selected(pos);
            let items = (0..s.filtered.n_items())
                .map(|i| item(&s.filtered.item(i).unwrap()))
                .collect();
            let grid = grid.clone();
            let select = s.selection.clone();
            s.tiles.viewing.set(true);
            s.pool.submit(vec![]);
            let state = s.clone();
            viewer::show(
                &s.get("window"),
                items,
                s.root.borrow().clone().unwrap(),
                pos as usize,
                s.get::<gtk::Picture>("preview").paintable(),
                s.settings.borrow().clone(),
                move |i| {
                    state.tiles.viewing.set(false);
                    state.schedule();
                    select.set_selected(i as u32);
                    grid.scroll_to(i as u32, gtk::ListScrollFlags::FOCUS, None);
                },
            );
        });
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
        grid.connect_unmap(move |_| s.stop_hover());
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
    pub fn stop_hover(&self) {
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
        self.stop_hover();
        if !self.settings.borrow().hover
            || !gtk::Settings::default().unwrap().is_gtk_enable_animations()
        {
            return;
        }
        self.tiles.pointer.set(Some(id));
        let Some(ticket) = self.tiles.bound.borrow().get(&id).map(|b| b.ticket) else {
            return;
        };
        let s = self.clone();
        glib::timeout_add_local_once(
            Duration::from_millis(self.settings.borrow().hover_ms),
            move || {
                if s.tiles.pointer.get() != Some(id)
                    || !s.get::<adw::ApplicationWindow>("window").is_active()
                {
                    return;
                }
                s.play_hover(id, ticket);
            },
        );
    }
    fn play_hover(&self, id: usize, ticket: Ticket) {
        if let Some(b) = self.tiles.bound.borrow().get(&id)
            && b.ticket == ticket
            && b.picture.is_mapped()
            && !b.failed
            && b.badge.as_ref().is_some_and(|l| l.is_visible())
        {
            self.tiles.hover.replace(Some((
                id,
                viewer::hover(
                    b.source.path.clone(),
                    &b.picture,
                    self.settings.borrow().hardware,
                ),
            )));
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
        if self.tiles.viewing.get() {
            return;
        }
        let gallery = self.get::<gtk::ScrolledWindow>("gallery");
        let motion = self.tiles.motion.get();
        let cfg = self.settings.borrow();
        let time = now();
        let mut batch = vec![];
        let idle = time >= motion.until
            && !self.tiles.pressure.get()
            && self.tiles.hover.borrow().is_none()
            && self.get::<gtk::Button>("open").is_sensitive();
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
                if distance < rows as f32 * 176.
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
                    {
                        b.picture.set_paintable(Some(&texture));
                    }
                    b.texture = Some(texture);
                    b.quality = job.size;
                    if let Some(label) = &b.badge {
                        label.set_visible(p.badge.is_some());
                        label.set_label(p.badge.as_deref().unwrap_or(""));
                    }
                }
                Err(_) if job.cached_only => b.missed = true,
                Err(e) => {
                    b.failed = true;
                    if let Some(label) = &b.error {
                        label.set_label("No preview");
                    } else {
                        self.get::<gtk::Label>("metadata").set_label(e);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
impl Explorer {
    pub fn exercise_hover(&self) {
        let candidates: Vec<_> = self
            .tiles
            .bound
            .borrow()
            .iter()
            .filter(|(_, b)| {
                b.picture.is_mapped() && b.badge.as_ref().is_some_and(|l| l.is_visible())
            })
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

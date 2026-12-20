//! Downloads and Sync & accounts pages around one background run.
use super::*;
use crate::widgets::*;
use engine::{Event, Task};
use library::{
    accounts::{Account, secrets},
    organize::now,
    sync::{Progress, Provider, Run, Transfer},
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const SHOWN: i64 = 200;
const FILTERS: [&str; 5] = ["", "active", "queued", "failed", "done"];

struct Downloads {
    list: gtk::Box,
    tabs: Vec<gtk::ToggleButton>,
    foot: gtk::Label,
    pause: gtk::Button,
}
struct Active {
    bar: gtk::ProgressBar,
    percent: gtk::Label,
    speed: gtk::Label,
}

#[derive(Default)]
pub struct Sync {
    stop: RefCell<Arc<AtomicBool>>,
    pub running: Cell<bool>,
    /// Share of the whole run that is done, if known.
    pub part: Cell<Option<f64>>,
    resume: Cell<bool>,
    pub stage: RefCell<String>,
    pub failed: RefCell<Option<String>>,
    progress: RefCell<Option<Progress>>,
    filter: Cell<usize>,
    page: RefCell<Option<Downloads>>,
    active: RefCell<Option<Active>>,
    thumbs: RefCell<HashMap<i64, gdk::MemoryTexture>>,
    serial: Cell<u64>,
    account: RefCell<Option<String>>,
}

impl Explorer {
    pub fn run_task(&self, task: Task) {
        let Some(root) = self.root.borrow().clone() else {
            return self.notice("Open a stash first");
        };
        if self.sync.running.replace(true) {
            return self.notice("A sync is already running");
        }
        if self.working.get() && !matches!(task, Task::Due { .. }) {
            self.sync.running.set(false);
            return self.notice("Wait until the library has loaded");
        }
        if !matches!(task, Task::Due { .. }) {
            // An older message would cover the progress text.
            self.notice.take();
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.sync.stop.replace(stop.clone());
        self.sync.stage.replace("Starting…".into());
        self.sync.failed.take();
        let files = self.settings.borrow().files.clone();
        let rx = engine::start(root.clone(), task, files, stop);
        self.sync_changed();
        let s = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(event) = rx.recv().await {
                match event {
                    Event::Stage(text) => {
                        s.sync.part.set(None);
                        s.sync.stage.replace(text);
                        s.show_status();
                    }
                    Event::Embedding(n, total) => {
                        s.sync.progress.take();
                        s.sync.part.set(Some(n as f64 / total.max(1) as f64));
                        s.sync.stage.replace(format!(
                            "Writing tags into files   ·   {} of {}",
                            thousands(n),
                            thousands(total)
                        ));
                        s.show_status();
                    }
                    Event::Scan(n, total) => {
                        s.sync.part.set(total.map(|t| n as f64 / t.max(1) as f64));
                        s.sync.stage.replace(match total {
                            Some(t) => format!(
                                "Checking favorites   ·   {} of {}",
                                thousands(n),
                                thousands(t.max(n))
                            ),
                            None => {
                                format!("Checking new favorites   ·   {} checked", thousands(n))
                            }
                        });
                        s.show_status();
                    }
                    Event::Note(text) => s.notice(&text),
                    Event::Progress(p) => s.show_progress(p),
                    Event::Changed => s.sync_changed(),
                    Event::Done(result) => {
                        s.sync.running.set(false);
                        s.sync.progress.take();
                        s.tiles.landed.borrow_mut().clear();
                        s.show_waits();
                        s.sync.stage.take();
                        if let Err(e) = &result {
                            s.sync.failed.replace(Some(e.clone()));
                            s.notice(e);
                        }
                        // The stash may have been switched during the run.
                        if s.root.borrow().as_ref() == Some(&root) {
                            if result != Ok(false) {
                                s.load(root.clone(), vec![]);
                            }
                            if s.sync.resume.take() {
                                s.run_task(Task::Transfer);
                            }
                        }
                        s.sync_changed();
                        break;
                    }
                }
            }
        });
    }
    pub fn stop_sync(&self) {
        self.sync.stop.borrow().store(true, Ordering::Relaxed);
    }
    /// Check schedules without opening the database while nothing is due.
    pub fn sync_if_due(&self, launch: bool) {
        let at = now();
        if !self.sync.running.get()
            && self
                .groups
                .borrow()
                .accounts
                .iter()
                .any(|a| a.due(at, launch))
        {
            self.run_task(Task::Due { launch });
        }
    }
    /// Refresh cached account facts and whichever page is open.
    pub fn sync_changed(&self) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        let s = self.clone();
        glib::spawn_future_local(async move {
            let facts = engine::with(root, async |db| {
                Ok((
                    db.accounts().await?,
                    db.counts().await?,
                    db.history(50).await?,
                    crate::avatars(db, &db.accounts().await?),
                    db.returning().await?,
                ))
            })
            .await;
            match facts {
                Ok((accounts, counts, history, avatars, returning)) => {
                    s.tiles.returning.replace(returning);
                    let mut g = s.groups.borrow_mut();
                    g.waiting = counts.iter().filter(|c| c.0 != "done").map(|c| c.1).sum();
                    g.accounts = accounts;
                    g.history = history;
                    g.avatars = avatars;
                }
                Err(e) => return s.notice(&e),
            }
            s.show_waits();
            s.recount();
            match s.page.get() {
                Page::Downloads => s.fill_downloads(),
                Page::Setup => s.show_setup(),
                Page::Sync if !s.sync.running.get() => s.show_sync(s.sync_tab.get()),
                _ => {}
            }
        });
    }

    fn show_progress(&self, p: Progress) {
        let changed = self.sync.progress.borrow().as_ref().map(|o| o.id) != Some(p.id);
        self.sync.stage.replace(format!(
            "Downloading file {} of {}   ·   {}/s",
            thousands(p.file),
            thousands(p.files),
            bytes(p.speed as u64)
        ));
        let current = p.bytes as f64 / p.total.max(1) as f64;
        self.sync
            .part
            .set(Some((p.file as f64 - 1. + current) / p.files.max(1) as f64));
        self.coming(&p);
        self.sync.progress.replace(Some(p));
        self.show_status();
        if changed {
            // A new job means the one before it is finished.
            self.grow();
            self.sync_changed();
        } else {
            self.draw_progress();
        }
    }
    fn draw_progress(&self) {
        if let (Some(p), Some(a)) = (
            self.sync.progress.borrow().as_ref(),
            self.sync.active.borrow().as_ref(),
        ) {
            let part = p.bytes as f64 / p.total.max(1) as f64;
            a.bar.set_fraction(part.min(1.));
            a.percent.set_label(&format!("{:.0}%", part * 100.));
            a.speed.set_label(&format!("{}/s", bytes(p.speed as u64)));
        }
    }

    pub fn show_downloads(&self) {
        let page = self.get::<gtk::Box>("downloads_page");
        clear(&page);
        let retry = gtk::Button::with_label("Retry failed");
        let s = self.clone();
        retry.connect_clicked(move |_| s.queue(async |db| db.retry(None).await, true));
        let pause = gtk::Button::new();
        pause.add_css_class("accent-button");
        let s = self.clone();
        pause.connect_clicked(move |_| {
            if s.sync.running.get() {
                s.stop_sync();
            } else {
                s.run_task(Task::Transfer);
            }
        });
        page.append(&heading("Downloads", &[&retry, &pause]));
        let (bar, tabs) = tabs(
            &["All transfers", "Active", "Queued", "Failed", "Completed"],
            self.sync.filter.get(),
        );
        page.append(&bar);
        for (i, b) in tabs.iter().enumerate() {
            let s = self.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    s.sync.filter.set(i);
                    s.fill_downloads();
                }
            });
        }
        let body = vbox(0);
        body.add_css_class("page-body");
        let head = hbox(12);
        head.add_css_class("transfer-head");
        for (text, width) in [
            ("File", 0),
            ("Status", 120),
            ("Progress", 190),
            ("Speed", 90),
            ("Action", 100),
        ] {
            let l = label(text, &["nav-title"]);
            l.set_width_request(width);
            l.set_hexpand(width == 0);
            head.append(&l);
        }
        body.append(&head);
        let list = vbox(0);
        body.append(&list);
        page.append(
            &gtk::ScrolledWindow::builder()
                .child(&body)
                .vexpand(true)
                .build(),
        );
        let foot = hbox(10);
        foot.add_css_class("page-head");
        let text = label("", &["subtle"]);
        text.set_hexpand(true);
        foot.append(&text);
        let done = gtk::Button::with_label("Clear completed");
        done.add_css_class("flat");
        done.add_css_class("accent-text");
        done.set_valign(gtk::Align::Center);
        let s = self.clone();
        done.connect_clicked(move |_| s.queue(async |db| db.clear_done().await, false));
        foot.append(&done);
        page.append(&foot);
        self.sync.page.replace(Some(Downloads {
            list,
            tabs,
            foot: text,
            pause,
        }));
        self.fill_downloads();
    }
    /// Change the queue, then optionally start or restart downloading.
    fn queue<F>(&self, op: F, run: bool)
    where
        F: AsyncFnOnce(&library::Library) -> anyhow::Result<()> + Send + 'static,
    {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        let s = self.clone();
        glib::spawn_future_local(async move {
            if let Err(e) = engine::with(root, op).await {
                return s.notice(&e);
            }
            if run && !s.sync.running.get() {
                s.run_task(Task::Transfer);
            } else {
                s.sync_changed();
            }
        });
    }
    fn fill_downloads(&self) {
        let Some(root) = self.root.borrow().clone() else {
            if let Some(p) = self.sync.page.borrow().as_ref() {
                p.foot.set_label("Open a stash to see its downloads");
                p.pause.set_label("Start");
                p.pause.set_sensitive(false);
            }
            return;
        };
        let serial = self.sync.serial.get() + 1;
        self.sync.serial.set(serial);
        let filter = FILTERS[self.sync.filter.get()];
        let s = self.clone();
        glib::spawn_future_local(async move {
            let query = if filter == "active" { "" } else { filter };
            let data = engine::with(root.clone(), async move |db| {
                Ok((db.queue(query, SHOWN).await?, db.counts().await?))
            })
            .await;
            let (mut rows, counts) = match data {
                Ok(data) => data,
                Err(e) => return s.notice(&e),
            };
            if s.sync.serial.get() != serial {
                return;
            }
            let active = s.sync.progress.borrow().as_ref().map(|p| p.id);
            if filter == "active" {
                rows.retain(|r| Some(r.id) == active);
            }
            rows.sort_by_key(|r| Some(r.id) != active);
            let pictures = {
                let page = s.sync.page.borrow();
                let Some(p) = page.as_ref() else { return };
                let count = |name: &str| counts.iter().find(|c| c.0 == name).map_or(0, |c| c.1);
                let waiting = count("queued") + count("paused") + count("held");
                let numbers = [
                    0,
                    active.is_some() as i64,
                    waiting,
                    count("failed"),
                    count("done"),
                ];
                for ((b, n), name) in p
                    .tabs
                    .iter()
                    .zip(numbers)
                    .zip(["", "Active", "Queued", "Failed", "Completed"])
                    .skip(1)
                {
                    b.set_label(&format!("{name}  {}", thousands(n)));
                }
                let total: i64 = counts.iter().map(|c| c.1).sum();
                p.foot.set_label(&format!(
                    "{} active   ·   {} waiting   ·   {} failed{}",
                    numbers[1],
                    waiting,
                    numbers[3],
                    if filter.is_empty() && total > SHOWN {
                        format!("   ·   showing {SHOWN} of {}", thousands(total))
                    } else {
                        String::new()
                    }
                ));
                let running = s.sync.running.get();
                p.pause
                    .set_label(if running { "Pause all" } else { "Start" });
                p.pause.set_sensitive(running || total > count("done"));
                clear(&p.list);
                s.sync.active.take();
                if rows.is_empty() {
                    let l = label(
                        "No transfers here. Sync an account to queue downloads.",
                        &["subtle"],
                    );
                    l.set_margin_top(24);
                    l.set_halign(gtk::Align::Center);
                    p.list.append(&l);
                }
                let mut pictures = vec![];
                for t in rows {
                    let (w, picture) = s.transfer_row(&t, Some(t.id) == active, &root);
                    p.list.append(&w);
                    if t.status == "done" && pictures.len() < 40 {
                        pictures.push((t.id, root.join(&t.name), picture));
                    }
                }
                pictures
            };
            s.draw_progress();
            // One small decode at a time, abandoned when the list is rebuilt.
            for (id, path, picture) in pictures {
                let known = s.sync.thumbs.borrow().get(&id).cloned();
                if let Some(t) = known {
                    picture.set_paintable(Some(&t));
                    continue;
                }
                let preview = gio::spawn_blocking(move || media::decode(&path, 96)).await;
                if s.sync.serial.get() != serial {
                    return;
                }
                if let Ok(Ok(p)) = preview {
                    let t = viewer::texture(&p);
                    picture.set_paintable(Some(&t));
                    s.sync.thumbs.borrow_mut().insert(id, t);
                }
            }
        });
    }
    fn transfer_row(
        &self,
        t: &Transfer,
        active: bool,
        root: &std::path::Path,
    ) -> (gtk::Box, gtk::Picture) {
        let r = hbox(12);
        r.add_css_class("transfer");
        let (frame, picture) = thumb(40);
        if self.settings.borrow().blur > 0 {
            picture.add_css_class("blurred");
        }
        r.append(&frame);
        let text = vbox(1);
        text.set_hexpand(true);
        text.set_valign(gtk::Align::Center);
        let name = label(&t.name, &["setting-title"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        name.set_tooltip_text(Some(&t.name));
        text.append(&name);
        text.append(&label(&bytes(t.size), &["subtle"]));
        r.append(&text);
        let (status, class, detail) = match t.status.as_str() {
            _ if active => ("Downloading", "", ""),
            "done" => ("Completed", "good", "Verified"),
            "failed" => ("Failed", "bad", t.detail.as_str()),
            "paused" => ("Paused", "", t.detail.as_str()),
            "held" => ("Paused", "", "Waiting for you"),
            _ => (
                "Queued",
                "",
                if t.detail.is_empty() {
                    "Waiting"
                } else {
                    &t.detail
                },
            ),
        };
        let l = label(status, &[class]);
        l.set_width_request(120);
        r.append(&l);
        let speed = label("", &[]);
        speed.set_width_request(90);
        if active {
            let b = hbox(12);
            b.set_width_request(190);
            let bar = gtk::ProgressBar::builder()
                .valign(gtk::Align::Center)
                .width_request(130)
                .build();
            let percent = label("", &[]);
            b.append(&bar);
            b.append(&percent);
            r.append(&b);
            self.sync.active.replace(Some(Active {
                bar,
                percent,
                speed: speed.clone(),
            }));
        } else {
            let l = label(detail, &["subtle"]);
            l.set_width_request(190);
            l.set_max_width_chars(24);
            l.set_ellipsize(gtk::pango::EllipsizeMode::End);
            l.set_tooltip_text(Some(detail));
            r.append(&l);
        }
        r.append(&speed);
        let id = t.id;
        let s = self.clone();
        let button = if t.status == "done" {
            let b = icon_button("folder", "Open folder");
            let path = root.join(&t.name);
            b.connect_clicked(move |_| {
                gtk::FileLauncher::new(Some(&gio::File::for_path(&path))).open_containing_folder(
                    Some(&s.get::<adw::ApplicationWindow>("window")),
                    gio::Cancellable::NONE,
                    |_| {},
                );
            });
            b
        } else if active {
            let b = gtk::Button::with_label("Pause");
            b.connect_clicked(move |_| {
                s.sync.resume.set(true);
                let a = s.clone();
                s.queue(async move |db| db.hold(id).await, false);
                a.stop_sync();
            });
            b
        } else {
            let b = gtk::Button::with_label(match t.status.as_str() {
                "queued" => "Start next",
                "failed" => "Retry",
                _ => "Resume",
            });
            b.connect_clicked(move |_| s.queue(async move |db| db.retry(Some(id)).await, true));
            b
        };
        button.set_width_request(100);
        button.set_valign(gtk::Align::Center);
        r.append(&button);
        (r, picture)
    }

    pub fn show_sync(&self, tab: usize) {
        self.sync_tab.set(tab);
        let page = self.get::<gtk::Box>("sync_page");
        clear(&page);
        let accounts = self.groups.borrow().accounts.clone();
        let go = gtk::Button::with_label(if self.sync.running.get() {
            "Pause"
        } else {
            "Sync now"
        });
        go.add_css_class("accent-button");
        go.set_width_request(124);
        go.set_sensitive(!accounts.is_empty());
        let s = self.clone();
        go.connect_clicked(move |b| {
            if s.sync.running.get() {
                s.stop_sync();
            } else {
                s.run_task(Task::Sync {
                    account: None,
                    full: false,
                });
                b.set_label("Pause");
            }
        });
        page.append(&heading("Sync & accounts", &[&go]));
        let (bar, buttons) = tabs(&["Overview", "Accounts", "History"], tab);
        page.append(&bar);
        for (i, b) in buttons.iter().enumerate() {
            let s = self.clone();
            b.connect_toggled(move |b| {
                if b.is_active() {
                    let s = s.clone();
                    glib::idle_add_local_once(move || s.show_sync(i));
                }
            });
        }
        let body = match tab {
            0 => self.sync_overview(&accounts),
            1 => self.sync_accounts(&accounts),
            _ => self.sync_history(),
        };
        page.append(&body);
    }
    fn sync_overview(&self, accounts: &[Account]) -> gtk::ScrolledWindow {
        let (page, main, side) = columns();
        let chosen = self.sync.account.borrow().clone();
        let account = accounts
            .iter()
            .find(|a| Some(&a.name) == chosen.as_ref())
            .or(accounts.first());
        side.append(&label("Connected account", &["section-title"]));
        let c = vbox(16);
        c.add_css_class("side-card");
        side.append(&c);
        let Some(a) = account.cloned() else {
            c.append(&label("No account yet", &["setting-title"]));
            let l = label(
                "Your library works without one. Add an account to archive its favorites.",
                &["subtle"],
            );
            l.set_wrap(true);
            c.append(&l);
            c.append(&self.add_account_button());
            main.append(&label("Synchronization", &["section-title"]));
            main.append(&label(
                "Add an account to choose a schedule and filters.",
                &["subtle"],
            ));
            return page;
        };
        if accounts.len() > 1 {
            let names: Vec<_> = accounts.iter().map(title).collect();
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            let at = accounts.iter().position(|x| x.name == a.name).unwrap_or(0);
            let (s, all) = (self.clone(), accounts.to_vec());
            c.append(&choice(&names, at as u32, move |i| {
                s.sync.account.replace(Some(all[i as usize].name.clone()));
                let s = s.clone();
                glib::idle_add_local_once(move || s.show_sync(0));
            }));
        }
        c.append(&self.account_head(&a));
        let buttons = hbox(10);
        buttons.set_homogeneous(true);
        let manage = gtk::Button::with_label("Manage account");
        let s = self.clone();
        manage.connect_clicked(move |_| s.show_sync(1));
        buttons.append(&manage);
        buttons.append(&self.add_account_button());
        c.append(&buttons);

        // Every control saves the whole account record.
        let shared = Rc::new(RefCell::new(a.clone()));
        let save = |apply: Box<dyn Fn(&mut Account)>| {
            let (s, shared) = (self.clone(), shared.clone());
            move || {
                apply(&mut shared.borrow_mut());
                let a = shared.borrow().clone();
                if let Some(old) = s
                    .groups
                    .borrow_mut()
                    .accounts
                    .iter_mut()
                    .find(|x| x.name == a.name)
                {
                    *old = a.clone();
                }
                let Some(root) = s.root.borrow().clone() else {
                    return;
                };
                let s = s.clone();
                glib::spawn_future_local(async move {
                    if let Err(e) =
                        engine::with(root, async move |db| db.save_account(&a).await).await
                    {
                        s.notice(&e);
                    }
                    s.show_status();
                });
            }
        };
        macro_rules! bind {
            ($a:ident, $v:ident: $t:ty, $apply:expr) => {{
                let cell = Rc::new(Cell::new(<$t>::default()));
                let value = cell.clone();
                let run = save(Box::new(move |$a: &mut Account| {
                    let $v = value.get();
                    $apply;
                }));
                move |v| {
                    cell.set(v);
                    run();
                }
            }};
        }
        let g = card(&main, "Synchronization");
        row(
            &g,
            "Automatic sync",
            "Runs while DragonStash is open.",
            &toggle(a.automatic, bind!(a, v: bool, a.automatic = v)),
        );
        const EVERY: [i64; 4] = [3600, 6 * 3600, 86400, 7 * 86400];
        row(
            &g,
            "Frequency",
            "",
            &choice(
                &["Hourly", "Every 6 hours", "Daily", "Weekly"],
                EVERY.iter().position(|&e| e >= a.interval).unwrap_or(3) as u32,
                bind!(a, v: u32, a.interval = EVERY[v as usize]),
            ),
        );
        row(
            &g,
            "Sync on launch",
            "",
            &toggle(a.on_launch, bind!(a, v: bool, a.on_launch = v)),
        );
        let kinds = hbox(10);
        for (i, (name, skip)) in [
            ("Images", a.options.skip_images),
            ("GIFs", a.options.skip_gifs),
            ("Videos", a.options.skip_videos),
        ]
        .into_iter()
        .enumerate()
        {
            let b = gtk::CheckButton::with_label(name);
            b.set_active(!skip);
            let run = bind!(a, v: bool, {
                match i {
                    0 => a.options.skip_images = !v,
                    1 => a.options.skip_gifs = !v,
                    _ => a.options.skip_videos = !v,
                }
            });
            b.connect_toggled(move |b| run(b.is_active()));
            kinds.append(&b);
        }
        row(&g, "Media types", "", &kinds);
        const RATINGS: [&str; 4] = ["", "s", "q", "e"];
        row(
            &g,
            "Rating",
            "",
            &choice(
                &["All ratings", "Safe", "Questionable", "Explicit"],
                RATINGS
                    .iter()
                    .position(|r| *r == a.options.rating)
                    .unwrap_or(0) as u32,
                bind!(a, v: u32, a.options.rating = RATINGS[v as usize].into()),
            ),
        );
        row(
            &g,
            "Maximum file size (MiB)",
            "0 means no limit.",
            &number(
                (a.options.max_bytes >> 20) as f64,
                0.,
                65536.,
                10.,
                bind!(a, v: f64, a.options.max_bytes = (v as u64) << 20),
            ),
        );
        let tags = gtk::Entry::builder()
            .text(&a.options.tags)
            .placeholder_text("sky -rain")
            .width_chars(22)
            .build();
        let entry = tags.clone();
        let run = Rc::new(save(Box::new(move |a| {
            a.options.tags = entry.text().trim().into()
        })));
        let r = run.clone();
        tags.connect_activate(move |_| r());
        let focus = gtk::EventControllerFocus::new();
        focus.connect_leave(move |_| run());
        tags.add_controller(focus);
        row(&g, "Tags", "All must match. Use - to exclude.", &tags);

        let estimate = label("", &["subtle"]);
        row(
            &g,
            "Matching favorites",
            "Counted from the last sync.",
            &estimate,
        );
        if let Some(root) = self.root.borrow().clone() {
            let a = a.clone();
            glib::spawn_future_local(async move {
                let n = engine::with(root, async move |db| db.estimate(&a.name, &a.options).await)
                    .await;
                if let Ok((n, size)) = n {
                    estimate.set_label(&format!("{} files   ·   {}", thousands(n), bytes(size)));
                }
            });
        }

        let g = card(&main, "Local archive");
        row(
            &g,
            "When unfavorited",
            "Posts are only marked after a full sync.",
            &label("Keep local copy", &["subtle"]),
        );
        row(
            &g,
            "Refresh remote tags",
            "Personal tags and notes stay unchanged.",
            &toggle(
                !a.options.keep_tags,
                bind!(a, v: bool, a.options.keep_tags = !v),
            ),
        );
        row(
            &g,
            "Verify downloaded files",
            "Size and checksum, before a file is added.",
            &label("Always", &["subtle"]),
        );
        for (name, sub, text, task) in [
            (
                "Full reconciliation",
                "",
                "Run full sync",
                Task::Sync {
                    account: Some(a.name.clone()),
                    full: true,
                },
            ),
            (
                "Damaged files",
                "Downloads missing or changed files again.",
                "Verify and repair",
                Task::Repair,
            ),
        ] {
            let b = gtk::Button::with_label(text);
            b.set_width_request(148);
            let s = self.clone();
            b.connect_clicked(move |_| s.run_task(task.clone()));
            row(&g, name, sub, &b);
        }
        let b = gtk::Button::with_label("Scan library");
        b.set_width_request(148);
        let s = self.clone();
        b.connect_clicked(move |_| s.refresh());
        row(&g, "Missing files", "", &b);

        side.append(&label("Last sync", &["section-title"]));
        let l = vbox(12);
        l.add_css_class("side-card");
        let groups = self.groups.borrow();
        if let Some(r) = groups.history.iter().find(|r| r.account == a.name) {
            for (k, v) in [
                (if r.quick { "Quick sync" } else { "Full sync" }, when(r)),
                ("Result", outcome(r).0.into()),
                ("Favorites checked", thousands(r.seen)),
                ("New favorites", thousands(r.fresh)),
                ("Already saved", thousands(r.saved)),
                ("Metadata updated", thousands(r.updated)),
            ] {
                let h = hbox(8);
                let k = label(k, &["subtle"]);
                k.set_hexpand(true);
                h.append(&k);
                h.append(&label(&v, &["setting-title"]));
                l.append(&h);
            }
        } else {
            l.append(&label("Not synced yet", &["subtle"]));
        }
        side.append(&l);
        let b = gtk::Button::with_label("View sync history");
        b.add_css_class("flat");
        b.add_css_class("accent-text");
        b.set_halign(gtk::Align::Start);
        let s = self.clone();
        b.connect_clicked(move |_| s.show_sync(2));
        side.append(&b);
        page
    }
    fn account_head(&self, a: &Account) -> gtk::Box {
        let h = hbox(16);
        let avatar = self.groups.borrow().avatars.get(&a.name).cloned();
        if let Some(path) = avatar {
            let (frame, picture) = thumb(44);
            frame.add_css_class("avatar-frame");
            if self.settings.borrow().blur > 0 {
                picture.add_css_class("blurred");
            }
            h.append(&frame);
            let hardware = self.settings.borrow().hardware;
            glib::spawn_future_local(async move {
                let file = path.clone();
                let preview = gio::spawn_blocking(move || media::decode(&file, 128)).await;
                if let Ok(Ok(p)) = preview {
                    picture.set_paintable(Some(&viewer::texture(&p)));
                    if p.badge.is_some()
                        && gtk::Settings::default().unwrap().is_gtk_enable_animations()
                    {
                        animate(&picture, path, hardware);
                    }
                }
            });
        } else {
            let mark = icon("logo");
            mark.add_css_class("account-mark");
            h.append(&mark);
        }
        let t = vbox(4);
        t.set_valign(gtk::Align::Center);
        let name = label(&title(a), &["post-title"]);
        name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        t.append(&name);
        let last = self
            .groups
            .borrow()
            .history
            .iter()
            .find(|r| r.account == a.name)
            .map(outcome);
        let (text, class) = last.unwrap_or(("Not synced yet", "subtle"));
        t.append(&label(
            &format!(
                "{}  ·  {text}",
                if a.remote { "e621" } else { "Offline folder" }
            ),
            &[class],
        ));
        h.append(&t);
        h
    }
    fn add_account_button(&self) -> gtk::Button {
        let b = gtk::Button::with_label("Add account…");
        let s = self.clone();
        b.connect_clicked(move |_| s.edit_account(None));
        b
    }
    fn sync_accounts(&self, accounts: &[Account]) -> gtk::ScrolledWindow {
        let (page, main, side) = columns();
        side.set_visible(false);
        for a in accounts {
            let c = vbox(14);
            c.add_css_class("side-card");
            c.append(&self.account_head(a));
            if !a.remote {
                c.append(&label(&a.source, &["subtle"]));
            }
            let buttons = hbox(8);
            let (s, b) = (self.clone(), a.clone());
            let now = gtk::Button::with_label("Sync this account");
            now.connect_clicked(move |_| {
                s.run_task(Task::Sync {
                    account: Some(b.name.clone()),
                    full: false,
                })
            });
            buttons.append(&now);
            if a.remote {
                let (s, b) = (self.clone(), a.clone());
                let key = gtk::Button::with_label("Change API key…");
                key.connect_clicked(move |_| s.edit_account(Some(b.source.clone())));
                buttons.append(&key);
            }
            let (s, b) = (self.clone(), a.clone());
            let export = gtk::Button::with_label("Export JSON…");
            export.set_tooltip_text(Some("Recorded favorites that match this account's filters"));
            export.connect_clicked(move |_| s.export_favorites(&b));
            buttons.append(&export);
            let (s, b) = (self.clone(), a.clone());
            let remove = gtk::Button::with_label("Remove…");
            remove.connect_clicked(move |_| {
                let (a, b) = (s.clone(), b.clone());
                confirm(&s.get::<adw::ApplicationWindow>("window"), "Remove this account?",
                    "Downloaded files, tags and history stay in your stash. The saved API key is deleted.", "Remove", move || {
                        let (s, b) = (a.clone(), b.clone());
                        let Some(root) = s.root.borrow().clone() else { return };
                        glib::spawn_future_local(async move {
                            let result = engine::with(root, async move |db| {
                                if b.remote {
                                    secrets::clear(&b.name)?;
                                }
                                db.remove_account(&b.name).await
                            }).await;
                            if let Err(e) = result {
                                s.notice(&e);
                            }
                            s.sync_changed();
                        });
                    });
            });
            buttons.append(&remove);
            c.append(&buttons);
            main.append(&c);
        }
        let add = self.add_account_button();
        add.set_halign(gtk::Align::Start);
        add.set_margin_top(8);
        main.append(&add);
        page
    }
    fn export_favorites(&self, a: &Account) {
        let (s, a) = (self.clone(), a.clone());
        gtk::FileDialog::builder()
            .initial_name("favorites-export.json")
            .build()
            .save(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                move |r| {
                    let (Some(dest), Some(root)) =
                        (r.ok().and_then(|f| f.path()), s.root.borrow().clone())
                    else {
                        return;
                    };
                    let a = a.clone();
                    let s = s.clone();
                    glib::spawn_future_local(async move {
                        let n = engine::with(root, async move |db| {
                            db.export(&a.name, &dest, &a.options).await
                        })
                        .await;
                        s.notice(&n.map_or_else(
                            |e| e,
                            |n| format!("Exported {} favorites", thousands(n)),
                        ));
                    });
                },
            );
    }
    fn sync_history(&self) -> gtk::ScrolledWindow {
        let (page, main, side) = columns();
        side.set_visible(false);
        let groups = self.groups.borrow();
        if groups.history.is_empty() {
            main.append(&label("No syncs yet", &["subtle"]));
            return page;
        }
        let g = card(&main, "Recent syncs");
        for r in &groups.history {
            let (text, class) = outcome(r);
            let mut sub = format!(
                "{}   ·   {} checked   ·   {} new   ·   {} updated",
                if r.quick { "Quick" } else { "Full" },
                thousands(r.seen),
                thousands(r.fresh),
                thousands(r.updated)
            );
            if !r.detail.is_empty() {
                sub.push_str(&format!("\n{}", r.detail));
            }
            let name = r.account.trim_start_matches("e621:");
            row(
                &g,
                &format!("{name}   ·   {}", when(r)),
                &sub,
                &label(text, &[class]),
            );
        }
        page
    }

    /// Add an account, or replace the key of an existing one.
    pub fn edit_account(&self, existing: Option<String>) {
        if self.root.borrow().is_none() {
            return self.notice("Open a stash first");
        }
        let window = self.get::<adw::ApplicationWindow>("window");
        let dialog = adw::AlertDialog::new(
            Some(if existing.is_some() {
                "Change API key"
            } else {
                "Add account"
            }),
            Some(
                "DragonStash only reads your favorites. The API key is saved in the system keyring. Archive only what the site rules allow.",
            ),
        );
        let form = vbox(10);
        let user = gtk::Entry::builder()
            .placeholder_text("e621 username")
            .build();
        let key = gtk::PasswordEntry::builder()
            .placeholder_text("API key")
            .show_peek_icon(true)
            .build();
        form.append(&user);
        form.append(&key);
        let error = label("", &["bad"]);
        error.set_wrap(true);
        if let Some(name) = &existing {
            user.set_text(name);
            user.set_sensitive(false);
        } else {
            let folder = gtk::Button::with_label("Use an offline folder instead…");
            folder.add_css_class("flat");
            let (s, d) = (self.clone(), dialog.clone());
            folder.connect_clicked(move |_| {
                let (s, d) = (s.clone(), d.clone());
                let window = s.get::<adw::ApplicationWindow>("window");
                gtk::FileDialog::builder()
                    .title("Choose a folder containing favorites.json")
                    .build()
                    .select_folder(Some(&window), gio::Cancellable::NONE, move |r| {
                        if let Some(path) = r.ok().and_then(|f| f.path()) {
                            s.add_folder(path);
                            d.close();
                        }
                    });
            });
            form.append(&folder);
        }
        form.append(&error);
        dialog.set_extra_child(Some(&form));
        dialog.add_responses(&[("cancel", "Cancel"), ("ok", "Save")]);
        dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
        dialog.set_response_enabled("ok", false);
        let (d, u, k) = (dialog.clone(), user.clone(), key.clone());
        let check = move || {
            d.set_response_enabled("ok", !u.text().trim().is_empty() && !k.text().is_empty())
        };
        let c = check.clone();
        user.connect_changed(move |_| c());
        key.connect_changed(move |_| check());
        let s = self.clone();
        dialog.connect_response(Some("ok"), move |_, _| {
            let source = user.text().trim().to_owned();
            let secret = key.text().trim().to_owned();
            key.set_text("");
            let mut a = blank(format!("e621:{}", source.to_lowercase()), true, source);
            if let Some(old) = s.groups.borrow().accounts.iter().find(|x| x.name == a.name) {
                a = old.clone();
            }
            s.save_new(a, Some(secret));
        });
        dialog.present(Some(&window));
    }
    pub fn add_folder(&self, path: PathBuf) {
        let s = self.clone();
        glib::spawn_future_local(async move {
            let source = path.to_string_lossy().into_owned();
            let name =
                gio::spawn_blocking(move || Provider::open(&path).map(|p| p.account().to_owned()))
                    .await;
            match name {
                Ok(Ok(name)) => s.save_new(blank(name, false, source), None),
                Ok(Err(e)) => s.notice(&format!("{e:#}")),
                Err(_) => s.notice("This folder could not be read"),
            }
        });
    }
    fn save_new(&self, a: Account, key: Option<String>) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        self.sync.account.replace(Some(a.name.clone()));
        let s = self.clone();
        glib::spawn_future_local(async move {
            let result = engine::with(root, async move |db| {
                if let Some(key) = key {
                    secrets::store(&a.name, &key)?;
                }
                db.save_account(&a).await
            })
            .await;
            match result {
                Ok(()) => {
                    s.forget_online();
                    s.notice("Account saved. Choose filters, then Sync now.");
                }
                Err(e) => s.notice(&e),
            }
            s.sync_changed();
        });
    }
}

/// Loop an animated picture for as long as it is on screen.
fn animate(picture: &gtk::Picture, path: PathBuf, hardware: bool) {
    let player = Rc::new(RefCell::new(None));
    if picture.is_mapped() {
        player.replace(Some(viewer::autoplay(path.clone(), picture, hardware)));
    }
    let p = player.clone();
    picture.connect_map(move |w| {
        p.replace(Some(viewer::autoplay(path.clone(), w, hardware)));
    });
    picture.connect_unmap(move |_| drop(player.take()));
}
fn blank(name: String, remote: bool, source: String) -> Account {
    Account {
        name,
        remote,
        source,
        automatic: false,
        on_launch: false,
        interval: 86400,
        options: Default::default(),
        last_attempt: 0,
        last_success: 0,
        last_full: 0,
    }
}
fn title(a: &Account) -> String {
    if a.remote {
        a.source.clone()
    } else {
        a.name.clone()
    }
}
pub fn outcome(r: &Run) -> (&'static str, &'static str) {
    match r.status.as_str() {
        "complete" => ("Up to date", "good"),
        "running" => ("Running", "subtle"),
        "interrupted" => ("Interrupted", "bad"),
        _ => ("Incomplete", "bad"),
    }
}
/// SQLite stores UTC text.
pub fn when(r: &Run) -> String {
    let text = format!("{}Z", r.started.replace(' ', "T"));
    glib::DateTime::from_iso8601(&text, None)
        .map_or_else(|_| r.started.clone(), |t| ago(now(), t.to_unix()))
}

#[cfg(test)]
pub fn smoke(s: &Explorer, provider: PathBuf, wait: &dyn Fn()) {
    let settle = || {
        wait();
        while s.sync.running.get() {
            wait();
        }
        wait();
    };
    s.go(Page::Sync);
    s.add_folder(provider);
    settle();
    assert_eq!(s.groups.borrow().accounts.len(), 1);
    crate::shot(s, "sync-before");
    s.run_task(Task::Sync {
        account: None,
        full: false,
    });
    assert!(s.notice.borrow().is_none());
    settle();
    assert_eq!(s.groups.borrow().history[0].status, "complete");
    assert_eq!(s.groups.borrow().waiting, 0);
    assert_eq!(s.model.n_items(), 5);
    let account = s.groups.borrow().accounts[0].name.clone();
    let picture = std::fs::read_dir(s.root.borrow().as_ref().unwrap())
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "png"))
        .unwrap();
    s.groups.borrow_mut().avatars.insert(account, picture);
    s.show_sync(0);
    s.sync.running.set(true);
    s.show_progress(Progress {
        id: 1,
        name: "none.png".into(),
        bytes: 50,
        total: 100,
        file: 12,
        files: 345,
        speed: 3e6,
    });
    let shown = s.sync.stage.borrow().clone();
    assert!(shown.starts_with("Downloading file 12 of 345"), "{shown}");
    crate::shot(s, "sync");
    s.sync.running.set(false);
    s.sync.progress.take();
    s.show_sync(1);
    crate::shot(s, "accounts");
    s.go(Page::Downloads);
    settle();
    crate::shot(s, "downloads");
}

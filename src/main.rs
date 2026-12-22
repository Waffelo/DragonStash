mod cache;
mod embed;
mod engine;
mod grid;
mod help;
mod inspector;
mod library;
mod live;
mod media;
mod memory;
mod metadata;
mod online;
mod preferences;
mod scheduler;
mod search;
mod setup;
mod sidebar;
mod syncing;
mod tags;
mod viewer;
mod widgets;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use library::Item;
use scheduler::{Pool, Response};
use sidebar::{Page, View};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};
use widgets::*;

#[derive(Clone)]
struct Explorer(Rc<State>);
impl std::ops::Deref for Explorer {
    type Target = State;
    fn deref(&self) -> &State {
        &self.0
    }
}
/// Facts about the open stash, cached for the sidebar and status bar.
#[derive(Default)]
struct Groups {
    collections: Vec<library::organize::Named>,
    searches: Vec<library::organize::Named>,
    pools: Vec<library::sync::remote::Pool>,
    accounts: Vec<library::accounts::Account>,
    history: Vec<library::sync::Run>,
    waiting: i64,
    avatars: std::collections::HashMap<String, PathBuf>,
    free: u64,
}
struct State {
    ui: gtk::Builder,
    root: RefCell<Option<PathBuf>>,
    pages: gio::ListStore,
    /// Every loaded item, then filtered and sorted for display.
    model: gtk::FlattenListModel,
    filter: gtk::CustomFilter,
    filtered: gtk::SortListModel,
    selection: gtk::MultiSelection,
    search: search::Search,
    settings: RefCell<preferences::Settings>,
    saves: Cell<u32>,
    css: gtk::CssProvider,
    pool: Pool,
    tiles: grid::Tiles,
    inspector: inspector::Inspector,
    nav: RefCell<sidebar::Nav>,
    groups: RefCell<Groups>,
    page: Cell<Page>,
    sync: syncing::Sync,
    sync_tab: Cell<usize>,
    seed: Cell<u32>,
    viewer: RefCell<Option<Rc<viewer::Viewer>>>,
    viewer_text: RefCell<String>,
    working: Cell<bool>,
    notice: RefCell<Option<String>>,
    notices: Cell<u32>,
    narrow: Cell<bool>,
    live: live::Live,
    site: online::Site,
}
fn item(o: &glib::Object) -> Item {
    o.downcast_ref::<glib::BoxedAnyObject>()
        .unwrap()
        .borrow::<Item>()
        .clone()
}
/// Read a row in place. Cheaper than a copy when looking at many of them.
fn peek<T>(o: &glib::Object, f: impl FnOnce(&Item) -> T) -> T {
    f(&o.downcast_ref::<glib::BoxedAnyObject>().unwrap().borrow())
}
fn item_id(o: &glib::Object) -> i64 {
    peek(o, |row| row.id)
}
enum Event {
    Start,
    Page(Vec<Item>),
    Index(search::Index, Groups),
    Done(Result<Option<String>, String>),
}

fn avatars(
    db: &library::Library,
    accounts: &[library::accounts::Account],
) -> std::collections::HashMap<String, PathBuf> {
    accounts
        .iter()
        .filter_map(|a| Some((a.name.clone(), db.avatar(&a.name)?)))
        .collect()
}
async fn groups(db: &library::Library, root: &std::path::Path) -> anyhow::Result<Groups> {
    let counts = db.counts().await?;
    let accounts = db.accounts().await?;
    Ok(Groups {
        avatars: avatars(db, &accounts),
        collections: db.collections().await?,
        searches: db.searches().await?,
        pools: db.pools().await?,
        accounts,
        history: db.history(50).await?,
        waiting: counts.iter().filter(|c| c.0 != "done").map(|c| c.1).sum(),
        free: rustix::fs::statvfs(root).map_or(0, |v| v.f_bavail.saturating_mul(v.f_frsize)),
    })
}

impl Explorer {
    fn get<T: glib::object::IsA<glib::Object>>(&self, id: &str) -> T {
        self.ui.object(id).unwrap_or_else(|| panic!("Missing {id}"))
    }
    fn busy(&self, busy: bool) {
        self.working.set(busy);
        self.get::<gtk::Button>("refresh")
            .set_sensitive(!busy && self.root.borrow().is_some());
    }
    /// Operations that rewrite the index need it to themselves.
    fn exclusive(&self) -> bool {
        let free = !self.working.get() && !self.sync.running.get();
        if !free {
            self.notice("Wait for the current task to finish, then try again");
        }
        free
    }
    fn at(&self, position: u32) -> Option<Item> {
        self.filtered.item(position).as_ref().map(item)
    }
    /// First selected position.
    fn current(&self) -> Option<u32> {
        let set = self.selection.selection();
        (!set.is_empty()).then(|| set.minimum())
    }
    fn chosen(&self) -> Vec<glib::Object> {
        let set = self.selection.selection();
        (0..set.size())
            .filter_map(|i| self.filtered.item(set.nth(i as u32)))
            .collect()
    }
    fn all(&self) -> impl Iterator<Item = glib::Object> + '_ {
        (0..self.model.n_items()).filter_map(|i| self.model.item(i))
    }
    fn position(&self, id: i64) -> Option<u32> {
        (0..self.filtered.n_items()).find(|&i| {
            self.filtered
                .item(i)
                .as_ref()
                .is_some_and(|o| item_id(o) == id)
        })
    }
    /// A context click keeps a larger selection that already includes the tile.
    fn select_for_menu(&self, id: i64) {
        if let Some(at) = self.position(id)
            && !self.selection.is_selected(at)
        {
            self.selection.select_item(at, true);
        }
    }
    fn select_first(&self) {
        if self.current().is_none() && self.filtered.n_items() > 0 {
            self.selection.select_item(0, true);
        }
    }

    fn load(&self, root: PathBuf, files: Vec<PathBuf>) {
        let again = self.root.borrow().as_ref() == Some(&root);
        let collection = match self.page.get() {
            Page::Library(View::Collection(id)) if again => Some(id),
            _ => None,
        };
        self.busy(true);
        self.say("Reading stash…");
        let (tx, rx) = async_channel::bounded(3);
        let path = root.clone();
        // Read in the order shown by default, so the first page is the one on
        // screen and later rows only join at the end.
        let oldest = self.settings.borrow().sort == 1;
        std::thread::spawn(move || {
            let run = || -> anyhow::Result<Option<String>> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(2)
                    .build()?;
                let db = runtime.block_on(library::open(&path))?;
                let result = if files.is_empty() {
                    Ok(None)
                } else {
                    runtime
                        .block_on(db.import_into(files, collection))
                        .map(|r| Some(r.summary()))
                };
                let mut index = search::Index::default();
                let mut from = if oldest { 0 } else { i64::MAX };
                // A small page shows pictures at once. Each later one costs a
                // pass over the rows already there, so those are larger.
                let mut limit = 256;
                tx.send_blocking(Event::Start)?;
                loop {
                    let page = runtime.block_on(async {
                        if oldest {
                            db.page(from, limit).await
                        } else {
                            db.newest(from, limit).await
                        }
                    })?;
                    let Some(last) = page.last() else { break };
                    from = last.id;
                    limit = 2048;
                    index.add(&page);
                    tx.send_blocking(Event::Page(page))?;
                }
                let facts = runtime.block_on(groups(&db, &path))?;
                tx.send_blocking(Event::Index(index, facts))?;
                result
            };
            let _ = tx.send_blocking(Event::Done(run().map_err(|e| format!("{e:#}"))));
        });
        let s = self.clone();
        glib::spawn_future_local(async move {
            // Keep the current rows in place until a refresh is complete.
            let mut fresh = vec![];
            // Rows that a refresh has not found unchanged yet.
            let mut old = std::collections::HashMap::new();
            let mut opened = false;
            while let Ok(event) = rx.recv().await {
                match event {
                    Event::Start => {
                        opened = true;
                        if !again {
                            s.save_note();
                            s.close_viewer();
                            s.pages.remove_all();
                            s.forget_held();
                            s.root.replace(Some(root.clone()));
                            s.groups.replace(Groups::default());
                            s.search.set_query("");
                            s.go(Page::Library(View::All));
                            s.filter();
                        } else {
                            old = s.all().map(|o| (item_id(&o), o)).collect();
                        }
                    }
                    Event::Page(rows) => {
                        let object = |r| glib::BoxedAnyObject::new(r).upcast::<glib::Object>();
                        if again {
                            for row in rows {
                                if old.get(&row.id).is_some_and(|o| peek(o, |o| *o == row)) {
                                    old.remove(&row.id);
                                } else {
                                    fresh.push(object(row));
                                }
                            }
                        } else {
                            let page = gio::ListStore::new::<glib::BoxedAnyObject>();
                            page.extend_from_slice(
                                &rows.into_iter().map(object).collect::<Vec<_>>(),
                            );
                            s.pages.append(&page);
                            s.say(&format!("Reading stash…   {}", s.model.n_items()));
                        }
                        glib::timeout_future(Duration::from_millis(1)).await;
                    }
                    Event::Index(index, groups) => {
                        s.search.set_index(index);
                        s.groups.replace(groups);
                        if again {
                            let gone = std::mem::take(&mut old).into_keys().collect();
                            s.replace_rows(gone, std::mem::take(&mut fresh));
                        }
                        s.build_nav();
                        s.select_first();
                        s.visibility();
                        s.inspect();
                        if !again && s.filtered.n_items() > 0 && s.settings.borrow().sort > 1 {
                            // Rows did not arrive in this order.
                            s.get::<gtk::GridView>("grid").scroll_to(
                                0,
                                gtk::ListScrollFlags::NONE,
                                None,
                            );
                        }
                    }
                    Event::Done(result) => {
                        s.say("");
                        match result {
                            Ok(Some(text)) | Err(text) => s.notice(&text),
                            Ok(None) => {}
                        }
                        break;
                    }
                }
            }
            s.busy(false);
            if opened {
                let blank = s.model.n_items() == 0;
                let fresh = {
                    let g = s.groups.borrow();
                    blank && g.accounts.is_empty() && g.history.is_empty()
                };
                if s.page.get() == Page::Setup && !blank {
                    s.go(Page::Library(View::All));
                } else if s.page.get() == Page::Setup || (!again && fresh) {
                    s.go(Page::Setup);
                }
            }
            if opened && !again {
                s.configure(|c| c.last_stash = std::path::absolute(&root).ok());
                s.sync_if_due(true);
            }
            s.show_status();
            s.schedule();
            memory::trim();
        });
    }
    fn refresh(&self) {
        if self.reload_online() {
            return;
        }
        if self.working.get() {
            return;
        }
        if let Some(root) = self.root.borrow().clone() {
            self.load(root, vec![]);
        }
    }

    /// Position of each post while a downloaded pool is open.
    fn reading(&self) -> Option<std::collections::HashMap<i64, usize>> {
        let Page::Library(View::Pool(id)) = self.page.get() else {
            return None;
        };
        let groups = self.groups.borrow();
        let pool = groups.pools.iter().find(|p| p.id == id);
        let posts = pool.map_or(&[][..], |p| &p.post_ids);
        Some(posts.iter().enumerate().map(|(i, id)| (*id, i)).collect())
    }
    fn filter(&self) {
        self.release();
        self.reset_generation();
        let matches = search::predicate(&self.search.query());
        let view = match self.page.get() {
            Page::Library(v) => v,
            _ => View::All,
        };
        let now = library::organize::now();
        let reading = self.reading();
        self.filter.set_filter_func(move |obj| {
            let row = obj
                .downcast_ref::<glib::BoxedAnyObject>()
                .unwrap()
                .borrow::<Item>();
            let inside = match &reading {
                Some(order) => row.post.as_ref().is_some_and(|p| order.contains_key(&p.id)),
                None => view.accepts(&row, now),
            };
            inside && matches(&row)
        });
        self.select_first();
        self.visibility();
        self.schedule();
    }
    /// Re-evaluate rows after a personal edit, keeping the scroll position.
    fn refilter(&self) {
        self.filter.changed(gtk::FilterChange::Different);
        self.select_first();
        self.visibility();
    }
    fn resort(&self) {
        self.release();
        let random = self.page.get() == Page::Library(View::Random);
        let (sort, seed) = (self.settings.borrow().sort, self.seed.get() as u64);
        let reading = self.reading();
        let mix = move |id: i64| {
            (id as u64 ^ seed)
                .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                .rotate_left(29)
                .wrapping_mul(0xBF58_476D_1CE4_E5B9)
        };
        self.filtered
            .set_sorter(Some(&gtk::CustomSorter::new(move |a, b| {
                let a = a.downcast_ref::<glib::BoxedAnyObject>().unwrap();
                let b = b.downcast_ref::<glib::BoxedAnyObject>().unwrap();
                let (a, b) = (a.borrow::<Item>(), b.borrow::<Item>());
                if let Some(order) = &reading {
                    let place = |r: &Item| r.post.as_ref().and_then(|p| order.get(&p.id));
                    return place(&a).cmp(&place(&b)).into();
                }
                if random {
                    return mix(a.id).cmp(&mix(b.id)).into();
                }
                match sort {
                    0 => b.id.cmp(&a.id),
                    1 => a.id.cmp(&b.id),
                    2 => a.path.cmp(&b.path),
                    3 => b.size.cmp(&a.size).then(a.id.cmp(&b.id)),
                    _ => a.size.cmp(&b.size).then(a.id.cmp(&b.id)),
                }
                .into()
            })));
        self.schedule();
    }
    fn visibility(&self) {
        let n = self.filtered.n_items();
        self.get::<gtk::Label>("item_count")
            .set_label(&format!("{} items", thousands(n)));
        let stack = self.get::<gtk::Stack>("stack");
        if n > 0 {
            stack.set_visible_child(&self.get::<gtk::ScrolledWindow>("gallery"));
            return;
        }
        let (text, action) = if self.root.borrow().is_none() {
            (
                "Choose a folder for your stash.\nEverything in it stays yours and works offline.",
                "Open stash…",
            )
        } else if self.model.n_items() == 0 {
            (
                "This stash is empty. Connect an account, restore a backup or import files.",
                "Set up stash…",
            )
        } else {
            ("No matching files", "")
        };
        self.get::<gtk::Label>("empty_label").set_label(text);
        let b = self.get::<gtk::Button>("empty_action");
        b.set_label(action);
        b.set_visible(!action.is_empty());
        stack.set_visible_child(&self.get::<gtk::Box>("empty"));
    }

    fn say(&self, text: &str) {
        self.viewer_text.replace(text.into());
        self.show_status();
    }
    /// A message that stays long enough to read.
    fn notice(&self, text: &str) {
        self.notice.replace(Some(text.into()));
        let serial = self.notices.get() + 1;
        self.notices.set(serial);
        let s = self.clone();
        glib::timeout_add_local_once(Duration::from_secs(8), move || {
            if s.notices.get() == serial {
                s.notice.take();
                s.show_status();
            }
        });
        self.show_status();
    }
    fn show_status(&self) {
        let bar = self.get::<gtk::ProgressBar>("sync_bar");
        let part = self.sync.part.get().filter(|_| self.sync.running.get());
        bar.set_visible(part.is_some());
        bar.set_fraction(part.unwrap_or(0.).clamp(0., 1.));
        let groups = self.groups.borrow();
        let running = self.sync.running.get();
        let last = groups.history.first();
        let failed = self.sync.failed.borrow().is_some()
            || last.is_some_and(|r| syncing::outcome(r).1 == "bad");
        let (class, text) = if running {
            ("busy", "Syncing".to_owned())
        } else if groups.accounts.is_empty() {
            ("", "Local library".into())
        } else if failed {
            ("bad", "Sync needs attention".into())
        } else if last.is_none() {
            ("", "Not synced yet".into())
        } else {
            ("good", "Favorites synced".into())
        };
        let connection = self.get::<gtk::Box>("connection");
        clear(&connection);
        let dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(["dot", class])
            .build();
        connection.append(&dot);
        connection.append(&label(&text, &[]));
        self.get::<gtk::Label>("last_sync")
            .set_label(&last.map_or(String::new(), |r| {
                format!("Last sync   {}", syncing::when(r))
            }));

        let library = matches!(self.page.get(), Page::Library(_));
        let text = if let Some(n) = self.notice.borrow().as_ref() {
            n.clone()
        } else if running {
            self.sync.stage.borrow().clone()
        } else if let Some(v) = self.viewer.borrow().as_ref() {
            format!(
                "{} of {}   ·   {}",
                thousands(v.index.get() + 1),
                thousands(v.len()),
                self.viewer_text.borrow()
            )
        } else if !self.viewer_text.borrow().is_empty() {
            self.viewer_text.borrow().clone()
        } else if let Page::Online(_) = self.page.get() {
            self.online_status()
        } else if self.page.get() == Page::Preferences {
            "Changes saved automatically".into()
        } else if self.page.get() == Page::Sync {
            groups
                .accounts
                .iter()
                .filter_map(|a| a.next())
                .min()
                .and_then(|t| glib::DateTime::from_unix_local(t.max(library::organize::now())).ok())
                .and_then(|t| t.format("Next scheduled sync %a %e %b at %H:%M").ok())
                .map_or("No scheduled sync".into(), |t| t.to_string())
        } else if library && self.root.borrow().is_some() {
            let n = self.selection.selection().size();
            let total: u64 = if n > 2000 {
                0
            } else {
                self.chosen()
                    .iter()
                    .map(|o| {
                        o.downcast_ref::<glib::BoxedAnyObject>()
                            .unwrap()
                            .borrow::<Item>()
                            .size
                    })
                    .sum()
            };
            if total > 0 {
                format!("{} selected   ·   {}", thousands(n), bytes(total))
            } else {
                format!("{} selected", thousands(n))
            }
        } else if self.root.borrow().is_none() {
            "No stash open".into()
        } else {
            String::new()
        };
        let status = self.get::<gtk::Label>("status");
        status.set_label(&text.replace('\n', "  "));
        status.set_tooltip_text(Some(&text));
    }
    fn show_storage(&self) {
        let used: u64 = self
            .all()
            .map(|o| {
                o.downcast_ref::<glib::BoxedAnyObject>()
                    .unwrap()
                    .borrow::<Item>()
                    .size
            })
            .sum();
        let free = self.groups.borrow().free;
        self.get::<gtk::ProgressBar>("storage")
            .set_fraction(used as f64 / (used + free).max(1) as f64);
        let l = self.get::<gtk::Label>("storage_label");
        l.set_label(&format!("{} used", bytes(used)));
        l.set_tooltip_text(Some(&format!("{} free", bytes(free))));
    }

    /// Show only the controls that apply to the open page.
    fn chrome(&self) {
        let window = self.get::<adw::ApplicationWindow>("window");
        let full = window.is_fullscreen();
        let viewing = self.viewer.borrow().is_some();
        let library = matches!(self.page.get(), Page::Library(_));
        let show = |id: &str, on: bool| self.get::<gtk::Widget>(id).set_visible(on);
        show("header", !(full && viewing));
        show("status_bar", !(full && viewing));
        let site = self.online_chrome();
        let post = site.as_ref().is_some_and(|s| s.0);
        if let Some((open, back, title)) = &site {
            if let Some(back) = back {
                self.name_back(back);
            }
            if *open {
                self.get::<gtk::Label>("page_title").set_label(title);
            }
        }
        let back = site.as_ref().is_some_and(|s| s.1.is_some());
        show("back", viewing || back);
        show("viewer_tools", viewing);
        show("refresh", (library || site.is_some()) && !viewing && !post);
        show("nav_toggle", !viewing && !post);
        show("details_toggle", library || post);
        show(
            "size_box",
            (library && !viewing && !self.settings.borrow().list)
                || (site.is_some() && !post && self.online_grid_visible()),
        );
        show(
            "nav",
            !viewing && !post && self.get::<gtk::ToggleButton>("nav_toggle").is_active(),
        );
        show(
            "inspector",
            library
                && !(full && viewing)
                && self.get::<gtk::ToggleButton>("details_toggle").is_active(),
        );
        self.get::<gtk::Stack>("title_stack")
            .set_visible_child_name(if library && !viewing {
                "search"
            } else if site.is_some() && !post {
                "online"
            } else {
                "title"
            });
        if let Some(v) = self.viewer.borrow().as_ref() {
            v.fullscreen(full);
        }
    }
    /// Sidebars float above the content in small windows.
    fn set_narrow(&self, narrow: bool) {
        if self.narrow.replace(narrow) == narrow {
            return;
        }
        let over = self.get::<gtk::Overlay>("floating");
        for (id, paned, toggle) in [
            ("nav", "outer", "nav_toggle"),
            ("inspector", "library", "details_toggle"),
        ] {
            let panel = self.get::<gtk::Box>(id);
            let paned = self.get::<gtk::Paned>(paned);
            let start = id == "nav";
            if narrow {
                if start {
                    paned.set_start_child(gtk::Widget::NONE);
                } else {
                    paned.set_end_child(gtk::Widget::NONE);
                }
                panel.set_halign(if start {
                    gtk::Align::Start
                } else {
                    gtk::Align::End
                });
                panel.set_width_request(if start { 220 } else { 280 });
                panel.add_css_class("floating");
                over.add_overlay(&panel);
            } else {
                over.remove_overlay(&panel);
                panel.remove_css_class("floating");
                panel.set_halign(gtk::Align::Fill);
                panel.set_width_request(if start { 180 } else { 250 });
                if start {
                    paned.set_start_child(Some(&panel));
                    paned.set_position(200);
                } else {
                    paned.set_end_child(Some(&panel));
                    paned.set_position((paned.width() - 281).max(200));
                }
            }
            self.get::<gtk::ToggleButton>(toggle).set_active(!narrow);
        }
        self.get::<gtk::Box>("search_box")
            .set_width_request(if narrow { 120 } else { 440 });
        self.chrome();
    }

    fn name_back(&self, text: &str) {
        let back = self.get::<gtk::Button>("back").child();
        if let Some(l) = back
            .and_then(|c| c.last_child())
            .and_downcast::<gtk::Label>()
        {
            l.set_label(text);
        }
    }
    /// The inspector keeps its width when the navigation comes or goes.
    fn keep_inspector(&self, width: i32) {
        let paned = self.get::<gtk::Paned>("library");
        if width < 1 || self.narrow.get() {
            return;
        }
        glib::timeout_add_local_once(Duration::from_millis(20), move || {
            paned.set_position(paned.width() - width - 1);
        });
    }
    fn open_viewer(&self, at: u32) {
        self.stop_hover();
        let inspector = self.get::<gtk::Box>("inspector").width();
        // Back leads to the view the file was opened from.
        let from = self.get::<gtk::Label>("heading").label();
        self.name_back(&from);
        self.save_note();
        self.selection.select_item(at, true);
        let root = self.root.borrow().clone().unwrap_or_default();
        let rows = (0..self.filtered.n_items())
            .filter_map(|i| self.filtered.item(i))
            .collect();
        let items = viewer::Files { root, rows };
        self.pool.submit(vec![]);
        let seed = self.inspector.picture.paintable();
        let (a, b) = (self.clone(), self.clone());
        let v = viewer::show(
            items,
            at as usize,
            seed,
            self.settings.borrow().clone(),
            move |i, id| {
                // Positions can shift if a sync finishes while viewing.
                let here = a.at(i as u32).is_some_and(|r| r.id == id);
                if let Some(at) = if here { Some(i as u32) } else { a.position(id) } {
                    a.selection.select_item(at, true);
                    if let Some(row) = a.at(at) {
                        a.get::<gtk::Label>("page_title")
                            .set_label(&row.path.file_name().unwrap_or_default().to_string_lossy());
                    }
                }
            },
            move |text| b.say(text),
        );
        let s = self.clone();
        v.save_volume.replace(Some(Box::new(move |volume, muted| {
            s.configure(|c| (c.volume, c.muted) = (volume, muted));
        })));
        let click = gtk::GestureClick::builder().button(3).build();
        let s = self.clone();
        click.connect_pressed(move |g, _, x, y| {
            if let Some(w) = g.widget() {
                let at = gdk::Rectangle::new(x as i32, y as i32, 1, 1);
                popup(&w, s.item_menu()).set_pointing_to(Some(&at));
            }
        });
        v.widget.add_controller(click);
        let slot = self.get::<gtk::Box>("viewer_slot");
        clear(&slot);
        slot.append(&v.widget);
        self.viewer.replace(Some(v));
        self.get::<gtk::Stack>("center")
            .set_visible_child_name("viewer");
        self.inspect();
        self.chrome();
        self.keep_inspector(inspector);
        self.show_status();
    }
    fn close_viewer(&self) {
        let Some(v) = self.viewer.take() else { return };
        let inspector = self.get::<gtk::Box>("inspector").width();
        v.stop();
        let window = self.get::<adw::ApplicationWindow>("window");
        if window.is_fullscreen() {
            window.unfullscreen();
        }
        self.get::<gtk::Stack>("center")
            .set_visible_child_name("gallery");
        clear(&self.get("viewer_slot"));
        self.viewer_text.take();
        self.inspect();
        self.chrome();
        self.keep_inspector(inspector);
        self.show_status();
        if let Some(at) = self.current() {
            let grid = self.get::<gtk::GridView>("grid");
            grid.scroll_to(at, gtk::ListScrollFlags::FOCUS, None);
            grid.grab_focus();
        }
        self.release_at_top();
        self.schedule();
        // The decoder still has to finish and drop its pictures.
        glib::timeout_add_local_once(Duration::from_secs(1), memory::trim);
    }

    fn choose_stash(&self) {
        if !self.exclusive() {
            return;
        }
        let s = self.clone();
        gtk::FileDialog::builder()
            .title("Choose or create a stash folder")
            .build()
            .select_folder(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                move |res| {
                    if let Some(root) = res.ok().and_then(|f| f.path()) {
                        s.load(root, vec![]);
                    }
                },
            );
    }
    fn import(&self) {
        let Some(root) = self.root.borrow().clone() else {
            return self.choose_stash();
        };
        if !self.exclusive() {
            return;
        }
        let images = gtk::FileFilter::new();
        images.add_pixbuf_formats();
        images.add_mime_type("image/webp");
        images.add_mime_type("image/avif");
        images.add_mime_type("video/*");
        images.set_name(Some("Images and videos"));
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&images);
        let s = self.clone();
        gtk::FileDialog::builder()
            .title("Import files")
            .filters(&filters)
            .build()
            .open_multiple(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                move |res| {
                    if let Ok(files) = res {
                        if !s.exclusive() {
                            return;
                        }
                        s.load(
                            root,
                            files
                                .iter::<gio::File>()
                                .filter_map(|f| f.ok()?.path())
                                .collect(),
                        );
                    }
                },
            );
    }
    fn drop_files(&self, files: &gdk::FileList) -> bool {
        let Some(root) = self.root.borrow().clone() else {
            self.notice("Choose or create a stash before dropping files");
            return false;
        };
        if !self.exclusive() {
            return false;
        }
        let Some(paths) = files
            .files()
            .iter()
            .map(gio::File::path)
            .collect::<Option<Vec<_>>>()
        else {
            self.notice("Drop local image or video files");
            return false;
        };
        if paths.is_empty() {
            return false;
        }
        self.load(root, paths);
        true
    }
    fn main_menu(&self) -> Vec<Choice> {
        let act = |f: fn(&Explorer)| -> Box<dyn Fn()> {
            let s = self.clone();
            Box::new(move || f(&s))
        };
        let mut menu = vec![
            ("folder", "Open stash…".into(), act(Explorer::choose_stash)),
            ("plus", "Import files…".into(), act(Explorer::import)),
            (
                "bookmark",
                "Save current search…".into(),
                act(Explorer::new_search),
            ),
        ];
        if self.root.borrow().is_some() {
            menu.push(("grid", "Stash statistics".into(), act(Explorer::statistics)));
            menu.push((
                "settings",
                "Stash setup…".into(),
                act(|s| s.go(Page::Setup)),
            ));
        }
        menu.extend([
            ("fullscreen", "Fullscreen".into(), act(Explorer::fullscreen)),
            (
                "settings",
                "Shortcuts (F1)".into(),
                act(Explorer::shortcut_help),
            ),
            ("info", "About DragonStash".into(), act(Explorer::about)),
        ]);
        menu
    }
    fn fullscreen(&self) {
        let w = self.get::<adw::ApplicationWindow>("window");
        if w.is_fullscreen() {
            w.unfullscreen();
        } else {
            w.fullscreen();
        }
    }
    /// Returns true when the key was used.
    fn key(&self, key: gdk::Key, mods: gdk::ModifierType) -> bool {
        let window = self.get::<adw::ApplicationWindow>("window");
        if window.visible_dialog().is_some() {
            return false;
        }
        if key == gdk::Key::F1 && mods.is_empty() {
            self.shortcut_help();
            return true;
        }
        let typing = gtk::prelude::GtkWindowExt::focus(&window)
            .is_some_and(|w| w.is::<gtk::Text>() || w.is::<gtk::TextView>());
        let control = mods.contains(gdk::ModifierType::CONTROL_MASK);
        let viewing = self.viewer.borrow().clone();
        let shift = mods.contains(gdk::ModifierType::SHIFT_MASK);
        let key = if control { key.to_lower() } else { key };
        if let Some(used) = self.online_key(key, control, shift, typing) {
            return used;
        }
        let flip = |id: &str| {
            let b = self.get::<gtk::ToggleButton>(id);
            b.set_active(!b.is_active());
        };
        match key {
            gdk::Key::f | gdk::Key::l if control => {
                if !matches!(self.page.get(), Page::Library(_)) || viewing.is_some() {
                    self.go(Page::Library(View::All));
                }
                self.get::<gtk::SearchEntry>("search").grab_focus();
            }
            gdk::Key::o if control => self.choose_stash(),
            gdk::Key::i if control => self.import(),
            gdk::Key::s if control => self.run_task(engine::Task::Sync {
                account: None,
                full: false,
            }),
            gdk::Key::d if control => {
                let rows = self.chosen();
                self.star(!rows.iter().all(|o| item(o).starred));
            }
            gdk::Key::c if control && !typing => self.copy_image(),
            gdk::Key::w | gdk::Key::q if control => window.close(),
            gdk::Key::comma if control => self.go(Page::Preferences),
            gdk::Key::plus | gdk::Key::equal | gdk::Key::minus | gdk::Key::_0 if control => {
                let step = match key {
                    gdk::Key::_0 => 0,
                    gdk::Key::minus => -1,
                    _ => 1,
                };
                if let Some(v) = viewing {
                    v.zoom([0.8, 0., 1.25][(step + 1) as usize]);
                } else {
                    self.configure(|c| c.tile = if step == 0 { 172 } else { c.tile + step * 12 });
                }
            }
            gdk::Key::r if control => self.refresh(),
            gdk::Key::F5 => self.refresh(),
            gdk::Key::b if control => flip("nav_toggle"),
            gdk::Key::F9 => flip("nav_toggle"),
            gdk::Key::Return if mods.contains(gdk::ModifierType::ALT_MASK) => {
                flip("details_toggle")
            }
            gdk::Key::F10 => flip("details_toggle"),
            gdk::Key::F11 => self.fullscreen(),
            gdk::Key::space
                if matches!(self.page.get(), Page::Library(_))
                    && viewing.is_none()
                    && !typing
                    && !mods.intersects(gtk::accelerator_get_default_mod_mask()) =>
            {
                let grid = self.get::<gtk::GridView>("grid");
                if !grid.has_focus()
                    && !gtk::prelude::GtkWindowExt::focus(&window)
                        .is_some_and(|w| w.is_ancestor(&grid))
                {
                    return false;
                }
                let Some(at) = self.current() else {
                    return false;
                };
                self.open_viewer(at);
            }
            gdk::Key::w | gdk::Key::a | gdk::Key::s | gdk::Key::d
                if matches!(self.page.get(), Page::Library(_))
                    && viewing.is_none()
                    && !typing
                    && !mods.intersects(gtk::accelerator_get_default_mod_mask()) =>
            {
                let count = self.filtered.n_items();
                if count == 0 {
                    return false;
                }
                let grid = self.get::<gtk::GridView>("grid");
                let columns = grid.max_columns();
                let next = self.current().map_or(0, |at| match key {
                    gdk::Key::w if at >= columns => at - columns,
                    gdk::Key::s if at / columns < (count - 1) / columns => {
                        (at + columns).min(count - 1)
                    }
                    gdk::Key::a if !at.is_multiple_of(columns) => at - 1,
                    gdk::Key::d if !(at + 1).is_multiple_of(columns) && at + 1 < count => at + 1,
                    _ => at,
                });
                self.selection.select_item(next, true);
                grid.scroll_to(next, gtk::ListScrollFlags::FOCUS, None);
            }
            _ => {
                let Some(v) = viewing.filter(|_| !typing && !control) else {
                    return false;
                };
                match key {
                    gdk::Key::Escape if window.is_fullscreen() => window.unfullscreen(),
                    gdk::Key::Escape => self.close_viewer(),
                    gdk::Key::f => self.fullscreen(),
                    gdk::Key::Up | gdk::Key::w => v.louder(5),
                    gdk::Key::Down | gdk::Key::s => v.louder(-5),
                    gdk::Key::m => v.mute(),
                    gdk::Key::Left | gdk::Key::a | gdk::Key::A if shift => v.skip(-5.),
                    gdk::Key::Right | gdk::Key::d | gdk::Key::D if shift => v.skip(5.),
                    gdk::Key::Left | gdk::Key::a => v.step(-1),
                    gdk::Key::Right | gdk::Key::d => v.step(1),
                    gdk::Key::space => v.toggle(),
                    gdk::Key::_0 => v.zoom(0.),
                    gdk::Key::_1 => v.zoom(1.),
                    gdk::Key::plus | gdk::Key::equal => v.zoom(1.25),
                    gdk::Key::minus => v.zoom(0.8),
                    _ => return false,
                }
            }
        }
        true
    }

    fn build_chrome(&self) {
        // The brand already supplies the icon; keep the desktop's button order.
        let layout = gtk::Settings::default()
            .unwrap()
            .property::<String>("gtk-decoration-layout")
            .split(':')
            .map(|side| {
                side.split(',')
                    .filter(|button| !matches!(*button, "icon" | "menu"))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .collect::<Vec<_>>()
            .join(":");
        self.get::<gtk::HeaderBar>("header")
            .set_decoration_layout(Some(&layout));
        let brand = self.get::<gtk::Box>("brand");
        let logo = icon("logo");
        logo.set_pixel_size(20);
        logo.add_css_class("logo");
        brand.append(&logo);
        brand.append(&label("DragonStash", &["brand-name"]));
        for (id, name, tip) in [
            ("nav_toggle", "sidebar", "Library sidebar (Ctrl+B)"),
            ("refresh", "sync", "Refresh library (Ctrl+R)"),
            ("filter_help", "filter", "Search filters"),
            ("details_toggle", "inspector", "Inspector (Alt+Enter)"),
            ("menu", "menu", "Main menu"),
        ] {
            set_icon(&self.get::<gtk::Widget>(id), name, tip);
        }
        let back = self.get::<gtk::Button>("back");
        let r = hbox(10);
        r.append(&icon("back"));
        r.append(&label("All media", &[]));
        back.set_child(Some(&r));
        let s = self.clone();
        back.connect_clicked(move |_| {
            if !s.online_back() {
                s.close_viewer();
            }
        });
        let tools = self.get::<gtk::Box>("viewer_tools");
        let zoom = |name: &str, tip: &str, factor: f64| {
            let b = icon_button(name, tip);
            let s = self.clone();
            b.connect_clicked(move |_| {
                let v = s.viewer.borrow().clone();
                if let Some(v) = v {
                    v.zoom(factor);
                }
            });
            b
        };
        tools.append(&zoom("zoom-out", "Zoom out (−)", 0.8));
        for (text, tip, factor) in [
            ("Fit", "Fit to window (0)", 0.),
            ("1:1", "Actual size (1)", 1.),
        ] {
            let b = zoom("minus", tip, factor);
            b.set_label(text);
            tools.append(&b);
        }
        tools.append(&zoom("zoom-in", "Zoom in (+)", 1.25));
        let full = icon_button("fullscreen", "Fullscreen (F11)");
        let s = self.clone();
        full.connect_clicked(move |_| s.fullscreen());
        tools.append(&full);

        let toolbar = self.get::<gtk::Box>("toolbar");
        let cfg = self.settings.borrow().clone();
        toolbar.append(&icon("sort"));
        let s = self.clone();
        let sort = choice(
            &[
                "Newest first",
                "Oldest first",
                "Name",
                "Largest first",
                "Smallest first",
            ],
            cfg.sort,
            move |v| s.configure(|c| c.sort = v),
        );
        sort.set_width_request(130);
        sort.set_tooltip_text(Some("Sort order"));
        sort.set_valign(gtk::Align::Center);
        toolbar.append(&sort);
        let grid = gtk::ToggleButton::new();
        let list = gtk::ToggleButton::new();
        list.set_group(Some(&grid));
        for (b, name, tip) in [(&grid, "grid", "Grid"), (&list, "list", "List")] {
            b.add_css_class("flat");
            b.set_valign(gtk::Align::Center);
            set_icon(b, name, tip);
            toolbar.append(b);
        }
        if cfg.list { &list } else { &grid }.set_active(true);
        let s = self.clone();
        list.connect_toggled(move |b| {
            s.configure(|c| c.list = b.is_active());
            s.chrome();
        });

        let sizes = self.get::<gtk::Box>("size_box");
        let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, 96., 360., 4.);
        scale.set_value(cfg.tile as f64);
        scale.set_width_request(128);
        scale.update_property(&[gtk::accessible::Property::Label("Thumbnail size")]);
        let text = label(&format!("{} px", cfg.tile), &["subtle"]);
        text.set_width_chars(6);
        let (s, l) = (self.clone(), text.clone());
        scale.connect_value_changed(move |v| {
            l.set_label(&format!("{} px", v.value() as i32));
            s.configure(|c| c.tile = v.value() as i32);
        });
        for (name, step) in [("minus", -12.), ("plus", 12.)] {
            let b = icon_button(name, if step < 0. { "Smaller" } else { "Larger" });
            let v = scale.clone();
            b.connect_clicked(move |_| v.set_value(v.value() + step));
            sizes.append(&b);
            if step < 0. {
                sizes.append(&scale);
            }
        }
        sizes.append(&text);
    }
    fn connect(&self) {
        self.install_grid();
        self.install_inspector();
        self.build_nav();
        let s = self.clone();
        self.selection.connect_selection_changed(move |_, _, _| {
            s.inspect();
            s.show_status();
        });
        let s = self.clone();
        self.filtered
            .connect_items_changed(move |_, _, _, _| s.visibility());
        for id in ["nav_toggle", "details_toggle"] {
            let s = self.clone();
            self.get::<gtk::ToggleButton>(id)
                .connect_toggled(move |_| s.chrome());
        }
        let s = self.clone();
        self.get::<gtk::SearchEntry>("search")
            .connect_search_changed(move |_| s.filter());
        let s = self.clone();
        self.search.connect_changed(move || s.filter());
        let s = self.clone();
        self.get::<gtk::Button>("connection_button")
            .connect_clicked(move |_| s.go(Page::Sync));
        let s = self.clone();
        self.get::<gtk::Button>("filter_help")
            .connect_clicked(move |b| s.search.filters(b));
        let s = self.clone();
        self.get::<gtk::Button>("refresh")
            .connect_clicked(move |_| s.refresh());
        let s = self.clone();
        self.get::<gtk::Button>("menu").connect_clicked(move |b| {
            popup(b, s.main_menu());
        });
        let s = self.clone();
        self.get::<gtk::Button>("empty_action")
            .connect_clicked(move |_| {
                if s.root.borrow().is_some() {
                    s.go(Page::Setup);
                } else {
                    s.choose_stash();
                }
            });
        self.install_live();
        self.install_online();
        self.get::<gtk::Box>("empty")
            .prepend(&mascot(Pose::Waiting, 160));
        let window = self.get::<adw::ApplicationWindow>("window");
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let s = self.clone();
        keys.connect_key_pressed(move |_, key, _, mods| s.key(key, mods).into());
        window.add_controller(keys);
        let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        let s = self.clone();
        drop.connect_drop(move |_, value, _, _| {
            value
                .get::<gdk::FileList>()
                .is_ok_and(|files| s.drop_files(&files))
        });
        window.add_controller(drop);
        let s = self.clone();
        window.connect_fullscreened_notify(move |_| s.chrome());
        let s = self.clone();
        window.connect_is_active_notify(move |w| {
            if s.settings.borrow().hide_unfocused && !w.is_active() {
                w.add_css_class("hide-media");
            } else {
                w.remove_css_class("hide-media");
            }
        });
        let point = adw::Breakpoint::new(adw::BreakpointCondition::new_length(
            adw::BreakpointConditionLengthType::MaxWidth,
            860.,
            adw::LengthUnit::Px,
        ));
        let s = self.clone();
        point.connect_apply(move |_| s.set_narrow(true));
        let s = self.clone();
        point.connect_unapply(move |_| s.set_narrow(false));
        window.add_breakpoint(point);
        let s = self.clone();
        adw::StyleManager::default().connect_dark_notify(move |_| s.restyle());
        let s = self.clone();
        window.connect_close_request(move |_| {
            s.stop_hover();
            s.stop_sync();
            s.close_viewer();
            s.flush_settings();
            s.pool.stop();
            glib::Propagation::Proceed
        });
        let s = self.clone();
        glib::timeout_add_local(Duration::from_secs(60), move || {
            s.sync_if_due(false);
            s.show_status();
            glib::ControlFlow::Continue
        });
        self.chrome();
        self.visibility();
        self.show_status();
    }
    /// Four real thumbnails, or plain tiles while the stash is empty.
    fn live_preview(&self) -> gtk::Box {
        let body = vbox(10);
        let grid = gtk::Grid::builder().halign(gtk::Align::Center).build();
        let cfg = self.settings.borrow().clone();
        grid.set_row_spacing(cfg.gap as u32);
        grid.set_column_spacing(cfg.gap as u32);
        let rows: Vec<_> = self
            .all()
            .map(|o| item(&o))
            .filter(|r| !r.missing)
            .take(4)
            .collect();
        for i in 0..4usize {
            let (frame, p) = thumb(146);
            frame.add_css_class("settings");
            grid.attach(&frame, (i % 2) as i32, (i / 2) as i32, 1, 1);
            if let Some(row) = rows.get(i) {
                let path = self.full_path(row);
                glib::spawn_future_local(async move {
                    let done = gio::spawn_blocking(move || media::decode(&path, 256)).await;
                    if let Ok(Ok(preview)) = done {
                        p.set_paintable(Some(&viewer::texture(&preview)));
                    }
                });
            }
        }
        body.append(&grid);
        body.append(&label(
            &format!("{} px thumbnails  ·  {} px gaps", cfg.tile, cfg.gap),
            &["subtle"],
        ));
        body
    }
}

fn main() -> glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("io.github.dragonstash.DragonStash")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let root = args.next();
    let files: Vec<_> = args.collect();
    app.connect_activate(move |app| {
        let explorer = show(Some(app));
        if let Some(path) = &root {
            explorer.load(path.clone(), files.clone());
        } else {
            let c = explorer.settings.borrow().clone();
            // Never recreate a stash folder that was moved or unmounted.
            if let Some(path) = c.last_stash.filter(|p| c.reopen && p.is_dir()) {
                explorer.load(path, vec![]);
            }
        }
    });
    app.run_with_args(&["dragonstash"])
}

fn show(app: Option<&adw::Application>) -> Explorer {
    memory::tune();
    branding_resources();
    gtk::IconTheme::for_display(&gdk::Display::default().unwrap())
        .add_resource_path("/io/github/dragonstash/DragonStash/icons");
    gtk::Window::set_default_icon_name("io.github.dragonstash.DragonStash");
    let css = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(
        &gdk::Display::default().unwrap(),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let ui = gtk::Builder::from_string(include_str!(concat!(env!("OUT_DIR"), "/explorer.ui")));
    let pages = gio::ListStore::new::<gio::ListStore>();
    let model = gtk::FlattenListModel::new(Some(pages.clone()));
    let filter = gtk::CustomFilter::new(|_| true);
    let matched = gtk::FilterListModel::new(Some(model.clone()), Some(filter.clone()));
    let filtered = gtk::SortListModel::new(Some(matched), None::<gtk::Sorter>);
    let selection = gtk::MultiSelection::new(Some(filtered.clone()));
    let inspector = inspector::Inspector::new(&ui);
    let search = search::install(
        &ui.object("search").unwrap(),
        &ui.object("search_box").unwrap(),
        &inspector.tags,
    );
    let cache_dir = if cfg!(test) {
        std::env::temp_dir().join(format!("dragonstash-test-{}/cache", std::process::id()))
    } else {
        glib::user_cache_dir().join("dragonstash/thumbnails-v2")
    };
    // A small file, read once before the first frame to avoid a visible jump.
    let settings = preferences::load();
    let (pool, rx) = Pool::start(cache_dir, settings.clone());
    let explorer = Explorer(Rc::new(State {
        ui,
        root: Default::default(),
        pages,
        model,
        filter,
        filtered,
        selection,
        search,
        settings: RefCell::new(settings),
        saves: Cell::new(0),
        css,
        pool,
        tiles: Default::default(),
        inspector,
        nav: Default::default(),
        groups: Default::default(),
        page: Cell::new(Page::Library(View::All)),
        sync: Default::default(),
        sync_tab: Cell::new(0),
        seed: Cell::new(1),
        viewer: Default::default(),
        viewer_text: Default::default(),
        working: Cell::new(false),
        notice: Default::default(),
        notices: Cell::new(0),
        narrow: Cell::new(false),
        live: Default::default(),
        site: Default::default(),
    }));
    let s = explorer.clone();
    glib::spawn_future_local(async move {
        let mut count = 0;
        while let Ok(event) = rx.recv().await {
            match event {
                Response::Ready {
                    tickets,
                    job,
                    result,
                } => s.present(&tickets, job, result),
                Response::Cleared(result, rebuild) => {
                    s.notice(
                        &result
                            .map(|_| "Cache cleared".to_owned())
                            .unwrap_or_else(|e| e),
                    );
                    if rebuild {
                        s.rebuild();
                    }
                }
            }
            s.schedule();
            count += 1;
            if count % 6 == 0 {
                glib::timeout_future(Duration::from_millis(4)).await;
            }
        }
    });
    let window = explorer.get::<adw::ApplicationWindow>("window");
    window.set_application(app);
    explorer.build_chrome();
    explorer.connect();
    explorer.apply_settings(None);
    window.present();
    explorer
}

#[cfg(test)]
mod smoke;
#[cfg(test)]
use smoke::shot;

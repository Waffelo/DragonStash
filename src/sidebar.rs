//! Library navigation, collections and saved searches.
use super::*;
use crate::widgets::*;
use library::{Kind, organize::now};

const WEEK: i64 = 7 * 86400;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum View {
    #[default]
    All,
    Recent,
    Starred,
    Random,
    Images,
    Gifs,
    Videos,
    Missing,
    Collection(i64),
    /// A downloaded pool in reading order.
    Pool(i64),
}
impl View {
    pub fn accepts(self, r: &Item, now: i64) -> bool {
        match self {
            View::All | View::Random => true,
            View::Recent => r.added > 0 && now - r.added < WEEK,
            View::Starred => r.starred,
            View::Images => r.kind() == Kind::Image,
            View::Gifs => r.kind() == Kind::Gif,
            View::Videos => r.kind() == Kind::Video,
            View::Missing => r.missing,
            View::Collection(id) => r.collections.contains(&id),
            // Membership needs the list of posts. See `Explorer::reading`.
            View::Pool(_) => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Library(View),
    Online(online::Feed),
    Downloads,
    Sync,
    Preferences,
    /// Shown for a stash without files or accounts.
    Setup,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Section {
    Online,
    Library,
    Media,
    Collections,
    Pools,
    Searches,
    Manage,
}

impl Section {
    pub const ALL: [Self; 7] = [
        Self::Online,
        Self::Library,
        Self::Media,
        Self::Collections,
        Self::Pools,
        Self::Searches,
        Self::Manage,
    ];

    fn heading(self) -> (&'static str, Option<Add>) {
        match self {
            Self::Online => ("e621", None),
            Self::Library => ("Library", None),
            Self::Media => ("Media types", None),
            Self::Collections => (
                "Collections",
                Some(("New collection", |s| s.new_collection(false))),
            ),
            Self::Pools => ("Saved pools", None),
            Self::Searches => (
                "Saved searches",
                Some(("Save current search", Explorer::new_search)),
            ),
            Self::Manage => ("Manage", None),
        }
    }
}

/// Tooltip and action behind a section's plus button.
type Add = (&'static str, fn(&Explorer));

#[derive(Default)]
pub struct Nav {
    rows: Vec<(Page, gtk::ToggleButton, gtk::Label)>,
    group: Option<gtk::ToggleButton>,
    quiet: bool,
}

fn nav_row(name: &str, text: &str) -> (gtk::ToggleButton, gtk::Label) {
    let b = gtk::ToggleButton::new();
    b.add_css_class("flat");
    b.add_css_class("nav-row");
    let r = hbox(11);
    r.append(&icon(name));
    let l = label(text, &[]);
    l.set_hexpand(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    r.append(&l);
    let count = label("", &["count"]);
    r.append(&count);
    b.set_child(Some(&r));
    b.set_tooltip_text(Some(text));
    (b, count)
}

impl Explorer {
    fn nav_add(&self, parent: &gtk::Box, page: Page, name: &str, text: &str) -> gtk::ToggleButton {
        let (b, count) = nav_row(name, text);
        let mut nav = self.nav.borrow_mut();
        b.set_group(nav.group.as_ref());
        nav.group.get_or_insert_with(|| b.clone());
        nav.rows.push((page, b.clone(), count));
        drop(nav);
        let s = self.clone();
        b.connect_toggled(move |b| {
            if b.is_active() && !s.nav.try_borrow().is_ok_and(|n| n.quiet) {
                s.go(page);
            }
        });
        parent.append(&b);
        b
    }
    fn nav_head(
        &self,
        parent: &gtk::Box,
        section: Section,
        order: &[Section],
        index: usize,
        focus: bool,
    ) -> gtk::Box {
        let (text, add) = section.heading();
        let h = hbox(2);
        h.add_css_class("nav-head");
        let rows = vbox(0);
        let toggle = gtk::Button::new();
        toggle.set_hexpand(true);
        toggle.add_css_class("flat");
        toggle.add_css_class("nav-disclosure");
        let title = hbox(3);
        let arrow = icon("down");
        arrow.set_pixel_size(14);
        title.append(&arrow);
        let l = label(text, &["nav-title"]);
        l.set_hexpand(true);
        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.append(&l);
        toggle.set_child(Some(&title));
        let body = rows.clone();
        let expand = move |button: &gtk::Button, open: bool| {
            body.set_visible(open);
            arrow.set_paintable(Some(&paintable(if open { "down" } else { "next" })));
            let verb = if open { "Collapse" } else { "Expand" };
            button.set_tooltip_text(Some(&format!("{verb} {text}")));
            button.update_property(&[gtk::accessible::Property::Label(text)]);
            button.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
        };
        expand(
            &toggle,
            !self.settings.borrow().collapsed.contains(&section),
        );
        let s = self.clone();
        toggle.connect_clicked(move |button| {
            let open = s.settings.borrow().collapsed.contains(&section);
            expand(button, open);
            s.configure(|prefs| {
                prefs.collapsed.retain(|&item| item != section);
                if !open {
                    prefs.collapsed.push(section);
                }
            });
        });
        h.append(&toggle);
        if let Some((tip, action)) = add {
            let b = icon_button("plus", tip);
            b.set_valign(gtk::Align::Center);
            let s = self.clone();
            b.connect_clicked(move |_| action(&s));
            h.append(&b);
        }
        let menu = icon_button("more", &format!("Move {text}"));
        menu.set_valign(gtk::Align::Center);
        let neighbors = [
            ("up", index.checked_sub(1).map(|i| order[i])),
            ("down", order.get(index + 1).copied()),
        ];
        let s = self.clone();
        menu.connect_clicked(move |button| {
            let mut choices: Vec<Choice> = Vec::new();
            for (direction, other) in neighbors {
                let Some(other) = other else { continue };
                let s = s.clone();
                choices.push((
                    direction,
                    format!("Move {text} {direction}"),
                    Box::new(move || {
                        s.configure(|prefs| {
                            let order = &mut prefs.sidebar_order;
                            let position = |item| order.iter().position(|&x| x == item).unwrap();
                            let (from, to) = (position(section), position(other));
                            order.swap(from, to);
                        });
                        // Let the popover detach before replacing its anchor.
                        let s = s.clone();
                        glib::idle_add_local_once(move || s.rebuild_nav(Some(section)));
                    }),
                ));
            }
            popup(button, choices);
        });
        h.append(&menu);
        parent.append(&h);
        parent.append(&rows);
        if focus {
            menu.grab_focus();
        }
        rows
    }
    /// Rebuilt when collections or saved searches change.
    pub fn build_nav(&self) {
        self.rebuild_nav(None);
    }

    fn rebuild_nav(&self, focus: Option<Section>) {
        let top = self.get::<gtk::Box>("nav_library");
        let bottom = self.get::<gtk::Box>("nav_manage");
        clear(&top);
        clear(&bottom);
        self.nav.replace(Nav {
            quiet: true,
            ..Default::default()
        });
        let lib = |v| Page::Library(v);
        let groups = self.groups.borrow();
        let mut order = self.settings.borrow().sidebar_order.clone();
        if groups.pools.is_empty() {
            order.retain(|&section| section != Section::Pools);
        }
        for (index, &section) in order.iter().enumerate() {
            // Keep Manage pinned only when last, so long lists always scroll.
            let parent = if section == Section::Manage && index + 1 == order.len() {
                &bottom
            } else {
                &top
            };
            let rows = self.nav_head(parent, section, &order, index, focus == Some(section));
            match section {
                Section::Online => {
                    for (feed, name, text) in [
                        (online::Feed::Browse, "search", "Browse"),
                        (online::Feed::Favorites, "heart", "Starred"),
                        (online::Feed::Pools, "list", "Browse pools"),
                    ] {
                        self.nav_add(&rows, Page::Online(feed), name, text);
                    }
                }
                Section::Library => {
                    self.nav_add(&rows, lib(View::All), "grid", "All media");
                    self.nav_add(&rows, lib(View::Recent), "clock", "Recently added");
                    self.nav_add(&rows, lib(View::Starred), "heart", "Favorites");
                    self.nav_add(&rows, lib(View::Random), "shuffle", "Random");
                    self.nav_add(&rows, lib(View::Missing), "warning", "Missing files");
                }
                Section::Media => {
                    self.nav_add(&rows, lib(View::Images), "image", "Images");
                    self.nav_add(&rows, lib(View::Gifs), "gif", "GIFs");
                    self.nav_add(&rows, lib(View::Videos), "video", "Videos");
                }
                Section::Collections => {
                    for c in &groups.collections {
                        let b = self.nav_add(&rows, lib(View::Collection(c.id)), "folder", &c.name);
                        self.removable(&b, c, false);
                    }
                }
                Section::Pools => {
                    for p in &groups.pools {
                        let b = self.nav_add(&rows, lib(View::Pool(p.id)), "list", &p.name);
                        let click = gtk::GestureClick::builder().button(3).build();
                        let (s, id) = (self.clone(), p.id);
                        click.connect_pressed(move |g, _, _, _| {
                            let (Some(w), s) = (g.widget(), s.clone()) else {
                                return;
                            };
                            let remove = move || {
                                if s.page.get() == Page::Library(View::Pool(id)) {
                                    s.go(Page::Library(View::All));
                                }
                                s.change_groups(async move |db| db.remove_pool(id).await);
                            };
                            popup(
                                &w,
                                vec![("close", "Remove pool, keep files".into(), Box::new(remove))],
                            );
                        });
                        b.add_controller(click);
                    }
                }
                Section::Searches => {
                    for q in &groups.searches {
                        let b = gtk::Button::new();
                        b.add_css_class("flat");
                        b.add_css_class("nav-row");
                        let r = hbox(11);
                        r.append(&icon("bookmark"));
                        let l = label(&q.name, &[]);
                        l.set_ellipsize(gtk::pango::EllipsizeMode::End);
                        r.append(&l);
                        b.set_child(Some(&r));
                        b.set_tooltip_text(Some(&q.query));
                        let (s, query) = (self.clone(), q.query.clone());
                        b.connect_clicked(move |_| {
                            s.go(Page::Library(View::All));
                            s.search.set_query(&query);
                        });
                        self.removable(&b, q, true);
                        rows.append(&b);
                    }
                }
                Section::Manage => {
                    self.nav_add(&rows, Page::Downloads, "download", "Downloads");
                    self.nav_add(&rows, Page::Sync, "sync", "Sync & accounts");
                    self.nav_add(&rows, Page::Preferences, "settings", "Preferences");
                }
            }
        }
        drop(groups);
        self.nav.borrow_mut().quiet = false;
        self.mark_nav();
        self.recount();
        self.show_storage();
    }
    fn removable(&self, w: &impl IsA<gtk::Widget>, n: &library::organize::Named, search: bool) {
        let click = gtk::GestureClick::builder().button(3).build();
        let (s, n) = (self.clone(), n.clone());
        click.connect_pressed(move |g, _, _, _| {
            let Some(w) = g.widget() else { return };
            let (s, n) = (s.clone(), n.clone());
            let text = if search {
                "Delete saved search"
            } else {
                "Delete collection…"
            };
            popup(
                &w,
                vec![(
                    "close",
                    text.into(),
                    Box::new(move || {
                        let (a, id) = (s.clone(), n.id);
                        if search {
                            a.change_groups(async move |db| db.remove_search(id).await);
                        } else {
                            confirm(
                                &s.get::<adw::ApplicationWindow>("window"),
                                &format!("Delete “{}”?", n.name),
                                "The files in this collection stay in your stash.",
                                "Delete",
                                move || {
                                    if a.page.get() == Page::Library(View::Collection(id)) {
                                        a.go(Page::Library(View::All));
                                    }
                                    a.change_groups(async move |db| db.remove_collection(id).await);
                                },
                            );
                        }
                    }),
                )],
            );
        });
        w.add_controller(click);
    }
    pub fn change_groups<F>(&self, op: F)
    where
        F: AsyncFnOnce(&library::Library) -> anyhow::Result<()> + Send + 'static,
    {
        let Some(root) = self.root.borrow().clone() else {
            return self.notice("Open a stash first");
        };
        let s = self.clone();
        glib::spawn_future_local(async move {
            let result = engine::with(root, async move |db| {
                op(db).await?;
                Ok((
                    db.collections().await?,
                    db.searches().await?,
                    db.pools().await?,
                ))
            })
            .await;
            match result {
                Ok((collections, searches, pools)) => {
                    let mut g = s.groups.borrow_mut();
                    g.collections = collections;
                    g.searches = searches;
                    g.pools = pools;
                    drop(g);
                    s.build_nav();
                    if matches!(s.page.get(), Page::Library(_)) {
                        s.inspect();
                    }
                }
                Err(e) => s.notice(&e),
            }
        });
    }
    /// Optionally add the selected files to the new collection.
    pub fn new_collection(&self, fill: bool) {
        let s = self.clone();
        let window = self.get::<adw::ApplicationWindow>("window");
        prompt(&window, "New collection", "Create", "", move |name| {
            let ids: Vec<_> = if fill {
                s.chosen().iter().map(|o| item(o).id).collect()
            } else {
                vec![]
            };
            let Some(root) = s.root.borrow().clone() else {
                return s.notice("Open a stash first");
            };
            let s = s.clone();
            glib::spawn_future_local(async move {
                let made = engine::with(root, async move |db| db.add_collection(&name).await).await;
                match made {
                    Ok(id) => {
                        s.change_groups(async |_| Ok(()));
                        if !ids.is_empty() {
                            s.collect(id, true);
                        }
                    }
                    Err(e) => s.notice(&e),
                }
            });
        });
    }
    pub fn new_search(&self) {
        let query = self.search.query();
        if query.is_empty() {
            return self.notice("Type a search first, then save it here");
        }
        let s = self.clone();
        let window = self.get::<adw::ApplicationWindow>("window");
        prompt(
            &window,
            "Save search",
            "Save",
            &query.clone(),
            move |name| {
                let query = query.clone();
                s.change_groups(async move |db| db.save_search(&name, &query).await);
            },
        );
    }

    pub fn recount(&self) {
        let t = now();
        let pools: std::collections::HashMap<i64, std::collections::HashSet<i64>> = self
            .groups
            .borrow()
            .pools
            .iter()
            .map(|p| (p.id, p.post_ids.iter().copied().collect()))
            .collect();
        let mut counts = vec![0usize; self.nav.borrow().rows.len()];
        let nav = self.nav.borrow();
        for o in self.all() {
            let o = o.downcast_ref::<glib::BoxedAnyObject>().unwrap();
            let row = o.borrow::<Item>();
            for (n, (page, ..)) in counts.iter_mut().zip(&nav.rows) {
                if let Page::Library(View::Pool(id)) = page {
                    let post = row.post.as_ref().map(|p| p.id);
                    *n += post.is_some_and(|p| pools.get(id).is_some_and(|set| set.contains(&p)))
                        as usize;
                } else if let Page::Library(v) = page {
                    *n += v.accepts(&row, t) as usize;
                }
            }
        }
        for (n, (page, button, count)) in counts.into_iter().zip(&nav.rows) {
            match page {
                Page::Library(View::Random) => {}
                Page::Library(v) => {
                    count.set_label(&thousands(n));
                    if *v == View::Missing {
                        button.set_visible(n > 0 || button.is_active());
                    }
                }
                Page::Downloads => {
                    let n = self.groups.borrow().waiting;
                    count.set_label(&if n > 0 { thousands(n) } else { String::new() });
                }
                _ => {}
            }
        }
        self.show_status();
    }
    fn mark_nav(&self) {
        let button = {
            let mut nav = self.nav.borrow_mut();
            nav.quiet = true;
            nav.rows
                .iter()
                .find(|(p, ..)| *p == self.page.get())
                .map(|(_, b, _)| b.clone())
        };
        if let Some(b) = button {
            b.set_active(true);
        }
        self.nav.borrow_mut().quiet = false;
    }
    pub fn go(&self, page: Page) {
        self.close_viewer();
        if !matches!(page, Page::Online(_)) {
            self.close_post();
        }
        let before = self.page.replace(page);
        let changed = before != page;
        if matches!(before, Page::Online(_)) && !matches!(page, Page::Online(_)) {
            self.free_online();
        }
        self.mark_nav();
        let sections = self.get::<gtk::Stack>("sections");
        let names = match page {
            Page::Library(_) => ("library", ""),
            Page::Online(_) => ("online", "e621"),
            Page::Downloads => ("downloads", "Downloads"),
            Page::Sync => ("sync", "Sync & accounts"),
            Page::Preferences => ("preferences", "Preferences"),
            Page::Setup => ("setup", "Set up your stash"),
        };
        sections.set_visible_child_name(names.0);
        self.get::<gtk::Label>("page_title").set_label(names.1);
        match page {
            Page::Library(view) => {
                if changed {
                    if view == View::Random {
                        self.seed.set(glib::random_int());
                    }
                    let nav = self.nav.borrow();
                    let row = nav.rows.iter().find(|(p, ..)| *p == page);
                    let title = row.and_then(|(_, b, _)| b.tooltip_text());
                    self.get::<gtk::Label>("heading")
                        .set_label(title.as_deref().unwrap_or("All media"));
                    drop(nav);
                    self.filter();
                    self.resort();
                }
            }
            Page::Online(feed) => self.show_online(feed),
            Page::Downloads => self.show_downloads(),
            Page::Sync => self.show_sync(0),
            Page::Preferences => self.show_preferences(0),
            Page::Setup => self.show_setup(),
        }
        self.chrome();
        self.show_status();
    }
}

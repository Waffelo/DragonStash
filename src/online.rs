//! Browsing e621 in the window. Laid out like the Explorer and the viewer.
use super::*;
use crate::widgets::*;
use engine::Task;
use library::{
    accounts::{Account, secrets},
    sync::remote::{Blacklist, Comment, Listing, Online, PAGE, Pool, plain},
};
use std::{
    collections::{HashMap, HashSet},
    io::Write,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Feed {
    Browse,
    Favorites,
    Pools,
}
const ORDERS: [&str; 4] = ["", "order:score", "order:favcount", "order:random"];
/// Larger videos should be downloaded instead of played here.
const PLAY_LIMIT: usize = 200 << 20;

#[derive(Default)]
pub struct Site {
    client: RefCell<Option<(String, Online)>>,
    blacklist: RefCell<Blacklist>,
    textures: RefCell<HashMap<String, gdk::Texture>>,
    /// Posts in the stash, and posts asked for since the window opened.
    saved: RefCell<HashSet<i64>>,
    asked: RefCell<HashSet<i64>>,
    page: RefCell<Option<Rc<Browser>>>,
}
struct Browser {
    feed: Feed,
    account: String,
    entry: gtk::SearchEntry,
    order: gtk::DropDown,
    /// Title and download button of an open pool.
    pool_bar: gtk::Box,
    stack: gtk::Stack,
    store: gio::ListStore,
    scroll: gtk::ScrolledWindow,
    foot: gtk::Label,
    message: gtk::Label,
    action: gtk::Button,
    pools: gtk::Box,
    detail: gtk::Box,
    pool: RefCell<Option<Pool>>,
    page: Cell<u32>,
    busy: Cell<bool>,
    end: Cell<bool>,
    hidden: Cell<usize>,
    serial: Cell<u64>,
    open: RefCell<Option<Detail>>,
}
struct Detail {
    at: u32,
    id: i64,
    side: gtk::Box,
    picture: gtk::Picture,
    play: gtk::Button,
    player: Option<viewer::Hover>,
    /// Keeps the played file until the post is closed.
    _file: Option<tempfile::NamedTempFile>,
}

fn row_at(store: &gio::ListStore, at: u32) -> Option<Listing> {
    let o = store.item(at).and_downcast::<glib::BoxedAnyObject>()?;
    let row = o.borrow::<Listing>().clone();
    Some(row)
}
fn button(text: &str) -> gtk::Button {
    gtk::Button::with_label(text)
}

impl Explorer {
    fn remote_account(&self) -> Option<Account> {
        self.groups
            .borrow()
            .accounts
            .iter()
            .find(|a| a.remote)
            .cloned()
    }
    /// Log in again, for example after the API key changed.
    pub fn forget_online(&self) {
        self.close_post();
        self.site.client.take();
        self.site.page.take();
    }
    async fn online(&self) -> Result<Online, String> {
        let a = self
            .remote_account()
            .ok_or("Connect an e621 account first")?;
        if let Some((name, client)) = self.site.client.borrow().as_ref()
            && *name == a.name
        {
            return Ok(client.clone());
        }
        let name = a.name.clone();
        let key = gio::spawn_blocking(move || secrets::load(&name))
            .await
            .map_err(|_| "The system keyring is unavailable".to_owned())?
            .map_err(|e| format!("{e:#}"))?;
        let client = Online::new(&a.source, &key).map_err(|e| format!("{e:#}"))?;
        let c = client.clone();
        // Without the blacklist nothing is shown, rather than too much.
        let hide = engine::net(async move { c.blacklist().await }).await?;
        self.site.blacklist.replace(hide);
        self.site.client.replace(Some((a.name, client.clone())));
        Ok(client)
    }
    #[cfg(test)]
    pub fn use_online(&self, name: &str, client: Online, hide: Blacklist) {
        self.site.client.replace(Some((name.into(), client)));
        self.site.blacklist.replace(hide);
    }

    fn browser(&self) -> Option<Rc<Browser>> {
        self.site.page.borrow().clone()
    }
    pub fn show_online(&self, feed: Feed) {
        self.count_saved();
        let account = self.remote_account().map(|a| a.name).unwrap_or_default();
        if let Some(b) = self.browser()
            && b.feed == feed
            && b.account == account
        {
            return self.refresh_online();
        }
        self.close_post();
        let b = self.build_browser(feed, account.clone());
        self.site.page.replace(Some(b.clone()));
        if account.is_empty() {
            return self.online_message(
                &b,
                "Connect an e621 account to browse from here.",
                "Add account…",
            );
        }
        self.online_more(&b, true);
    }

    fn build_browser(&self, feed: Feed, account: String) -> Rc<Browser> {
        let root = self.get::<gtk::Box>("online_page");
        clear(&root);
        let head = hbox(8);
        head.add_css_class("library-head");
        let title = label(
            match feed {
                Feed::Browse => "Browse e621",
                Feed::Favorites => "Favorites on e621",
                Feed::Pools => "Pools on e621",
            },
            &["library-title"],
        );
        head.append(&title);
        let entry = gtk::SearchEntry::builder()
            .hexpand(true)
            .placeholder_text(match feed {
                Feed::Pools => "Pool name",
                _ => "Search e621 tags, for example dragon rating:s",
            })
            .tooltip_text("Press Enter to search")
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Search e621")]);
        head.append(&entry);
        let order = gtk::DropDown::from_strings(&["Newest", "Score", "Favorites", "Random"]);
        order.set_tooltip_text(Some("Sort order"));
        order.update_property(&[gtk::accessible::Property::Label("Sort order")]);
        order.set_visible(feed != Feed::Pools);
        head.append(&order);
        root.append(&head);
        let pool_bar = hbox(8);
        pool_bar.add_css_class("library-head");
        pool_bar.set_visible(false);
        root.append(&pool_bar);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let grid = gtk::GridView::builder()
            .model(&gtk::NoSelection::new(Some(store.clone())))
            .factory(&self.online_factory())
            .min_columns(1)
            .max_columns(8)
            .single_click_activate(true)
            .tab_behavior(gtk::ListTabBehavior::Item)
            .build();
        grid.update_property(&[gtk::accessible::Property::Label("Posts on e621")]);
        let s = self.clone();
        grid.connect_activate(move |_, at| s.open_post_at(at));
        let scroll = gtk::ScrolledWindow::builder()
            .child(&grid)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let foot = label("", &["subtle", "online-foot"]);
        let posts = vbox(0);
        posts.append(&scroll);
        posts.append(&foot);

        let empty = vbox(12);
        empty.set_valign(gtk::Align::Center);
        empty.set_halign(gtk::Align::Center);
        empty.append(&mascot(Pose::Waiting, 96));
        let message = label("", &["subtle"]);
        message.set_wrap(true);
        message.set_justify(gtk::Justification::Center);
        empty.append(&message);
        let action = button("");
        action.add_css_class("accent-button");
        action.set_halign(gtk::Align::Center);
        empty.append(&action);
        let pools = vbox(0);
        pools.add_css_class("settings");
        let pool_page = gtk::ScrolledWindow::builder()
            .child(&pools)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let detail = hbox(0);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hhomogeneous(false);
        stack.add_named(&posts, Some("posts"));
        stack.add_named(&empty, Some("message"));
        stack.add_named(&pool_page, Some("pools"));
        stack.add_named(&detail, Some("detail"));
        root.append(&stack);

        let b = Rc::new(Browser {
            feed,
            account,
            entry: entry.clone(),
            order: order.clone(),
            pool_bar,
            stack,
            store,
            scroll: scroll.clone(),
            foot,
            message,
            action: action.clone(),
            pools,
            detail,
            pool: Default::default(),
            page: Default::default(),
            busy: Default::default(),
            end: Default::default(),
            hidden: Default::default(),
            serial: Default::default(),
            open: Default::default(),
        });
        let again = {
            let (s, weak) = (self.clone(), Rc::downgrade(&b));
            move || {
                if let Some(b) = weak.upgrade() {
                    s.close_pool(&b);
                    s.online_more(&b, true);
                }
            }
        };
        let f = again.clone();
        entry.connect_activate(move |_| f());
        order.connect_selected_notify(move |_| again());
        let (s, weak) = (self.clone(), Rc::downgrade(&b));
        action.connect_clicked(move |_| {
            if s.remote_account().is_none() {
                s.go(Page::Sync);
                return s.edit_account(None);
            }
            if let Some(b) = weak.upgrade() {
                s.online_more(&b, true);
            }
        });
        let adj = scroll.vadjustment();
        for signal in ["value-changed", "changed"] {
            let (s, weak) = (self.clone(), Rc::downgrade(&b));
            adj.connect_local(signal, false, move |_| {
                if let Some(b) = weak.upgrade() {
                    let a = b.scroll.vadjustment();
                    let near = a.value() + a.page_size() * 2. > a.upper();
                    if near && b.store.n_items() > 0 && b.scroll.is_mapped() {
                        s.online_more(&b, false);
                    }
                }
                None
            });
        }
        b
    }
    fn online_message(&self, b: &Browser, text: &str, action: &str) {
        b.message.set_label(text);
        b.action.set_label(action);
        b.action.set_visible(!action.is_empty());
        b.stack.set_visible_child_name("message");
    }

    /// Load the first or the next page.
    fn online_more(&self, b: &Rc<Browser>, fresh: bool) {
        if fresh {
            self.close_post();
            b.serial.set(b.serial.get() + 1);
            b.page.set(0);
            b.end.set(false);
            b.busy.set(false);
            b.hidden.set(0);
            b.store.remove_all();
            clear(&b.pools);
            self.online_message(b, "Loading…", "");
        }
        if b.busy.get() || b.end.get() {
            return;
        }
        b.busy.set(true);
        b.foot.set_label("Loading…");
        let (s, b, serial) = (self.clone(), b.clone(), b.serial.get());
        glib::spawn_future_local(async move {
            // A newer search replaced this one before it was sent.
            if b.serial.get() != serial {
                return;
            }
            let page = b.page.get() + 1;
            let mut text = b.entry.text().trim().to_owned();
            let pool = b.pool.borrow().clone();
            let listing_pools = b.feed == Feed::Pools && pool.is_none();
            if !listing_pools && pool.is_none() {
                let order = ORDERS[(b.order.selected() as usize).min(3)];
                text = format!("{text} {order}").trim().to_owned();
            }
            let client = s.online().await;
            let feed = b.feed;
            let result = match client {
                Err(e) => Err(e),
                Ok(c) if listing_pools => engine::net(async move { c.pools(&text, page).await })
                    .await
                    .map(|p| (vec![], p)),
                Ok(c) => {
                    engine::net(async move {
                        let rows = match (pool, feed) {
                            (Some(p), _) => {
                                let part = p.post_ids.chunks(PAGE).nth(page as usize - 1);
                                c.exact(part.unwrap_or_default()).await?
                            }
                            (None, Feed::Favorites) => c.favorites(&text, page).await?,
                            _ => c.posts(&text, page).await?,
                        };
                        Ok((rows, vec![]))
                    })
                    .await
                }
            };
            if b.serial.get() != serial {
                return;
            }
            b.busy.set(false);
            match result {
                Ok((rows, pools)) => {
                    b.page.set(page);
                    s.add_online(&b, rows, pools);
                }
                Err(e) => {
                    // Stop here until the user asks again.
                    b.end.set(true);
                    b.foot.set_label(&e);
                    if page == 1 {
                        s.online_message(&b, &e, "Try again");
                    }
                }
            }
        });
    }
    fn add_online(&self, b: &Rc<Browser>, rows: Vec<Listing>, pools: Vec<Pool>) {
        let pages = b
            .pool
            .borrow()
            .as_ref()
            .map(|p| p.post_ids.len().div_ceil(PAGE) as u32);
        // Deleted posts can leave a page of a pool empty before its end.
        let end = match pages {
            Some(n) => b.page.get() >= n,
            None => rows.is_empty() && pools.is_empty(),
        };
        b.end.set(end);
        for p in &pools {
            b.pools.append(&self.pool_row(b, p));
        }
        let mut known: HashSet<i64> = (0..b.store.n_items())
            .filter_map(|i| row_at(&b.store, i))
            .map(|l| l.post.id())
            .collect();
        let hide = self.site.blacklist.borrow();
        let mut new = vec![];
        for l in rows {
            if hide.hides(&l) {
                b.hidden.set(b.hidden.get() + 1);
            } else if l.post.available() && known.insert(l.post.id()) {
                new.push(glib::BoxedAnyObject::new(l));
            }
        }
        drop(hide);
        b.store.extend_from_slice(&new);
        let hidden = match b.hidden.get() {
            0 => String::new(),
            n => format!("   ·   {} hidden by your e621 blacklist", thousands(n)),
        };
        let n = b.store.n_items() as usize;
        b.foot.set_label(&format!("{} posts{hidden}", thousands(n)));
        if b.open.borrow().is_some() {
            return;
        }
        if b.pools.first_child().is_some() && b.pool.borrow().is_none() {
            b.stack.set_visible_child_name("pools");
            if !end && b.page.get() < 2 {
                self.online_more(b, false);
            }
        } else if n > 0 {
            b.stack.set_visible_child_name("posts");
        } else if !end && b.page.get() < 5 {
            // A page can be hidden completely, so look a little further.
            self.online_more(b, false);
        } else {
            self.online_message(b, &format!("Nothing found{hidden}"), "");
        }
    }

    fn online_factory(&self) -> gtk::SignalListItemFactory {
        let tile = self.settings.borrow().tile;
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            let (frame, picture) = thumb(tile);
            let badge = label("", &["duration"]);
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::End);
            frame.add_overlay(&badge);
            let state = label("", &["duration"]);
            state.set_halign(gtk::Align::Start);
            state.set_valign(gtk::Align::Start);
            frame.add_overlay(&state);
            picture.set_hexpand(true);
            obj.downcast_ref::<gtk::ListItem>()
                .unwrap()
                .set_child(Some(&frame));
        });
        let s = self.clone();
        factory.connect_bind(move |_, obj| {
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let o = li.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let l = o.borrow::<Listing>();
            let frame = li.child().unwrap();
            let picture: gtk::Picture = frame.first_child().and_downcast().unwrap();
            let badge: gtk::Label = picture.next_sibling().and_downcast().unwrap();
            let state: gtk::Label = badge.next_sibling().and_downcast().unwrap();
            let kind = library::kind(std::path::Path::new(l.post.url()));
            badge.set_visible(kind != library::Kind::Image);
            badge.set_label(if kind == library::Kind::Gif {
                "GIF"
            } else {
                "▷"
            });
            let text = s.online_state(&l);
            state.set_visible(!text.is_empty());
            state.set_label(text);
            li.set_accessible_label(&format!("Post {}", l.post.id()));
            s.online_picture(l.preview.clone(), l.post.rating(), &picture);
        });
        factory.connect_unbind(|_, obj| {
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            if let Some(p) = li
                .child()
                .and_then(|f| f.first_child())
                .and_downcast::<gtk::Picture>()
            {
                p.set_widget_name("");
                p.set_paintable(gdk::Paintable::NONE);
            }
        });
        factory
    }
    fn online_state(&self, l: &Listing) -> &'static str {
        let id = l.post.id();
        if self.site.saved.borrow().contains(&id) {
            "In stash"
        } else if self.site.asked.borrow().contains(&id) {
            "Queued"
        } else if l.favorited {
            "Favorite"
        } else {
            ""
        }
    }
    /// Fill a picture from the file server unless it was reused meanwhile.
    fn online_picture(&self, url: Option<String>, rating: &str, picture: &gtk::Picture) {
        let blur = match self.settings.borrow().blur {
            0 => false,
            1 => rating != "s",
            _ => true,
        };
        if blur {
            picture.add_css_class("blurred");
        } else {
            picture.remove_css_class("blurred");
        }
        picture.remove_css_class("fade-in");
        let Some(url) = url else { return };
        picture.set_widget_name(&url);
        if let Some(t) = self.site.textures.borrow().get(&url) {
            return picture.set_paintable(Some(t));
        }
        let (s, picture) = (self.clone(), picture.clone());
        glib::spawn_future_local(async move {
            // Tiles that only fly past are never requested.
            glib::timeout_future(Duration::from_millis(120)).await;
            if picture.widget_name() != url {
                return;
            }
            let Ok(client) = s.online().await else { return };
            let from = url.clone();
            let Ok(data) = engine::net(async move { client.media(&from, 32 << 20).await }).await
            else {
                return;
            };
            let texture = gio::spawn_blocking(move || {
                gdk::Texture::from_bytes(&glib::Bytes::from_owned(data))
            })
            .await;
            if let Ok(Ok(t)) = texture {
                let mut known = s.site.textures.borrow_mut();
                if known.len() > 400 {
                    known.clear();
                }
                known.insert(url.clone(), t.clone());
                drop(known);
                if picture.widget_name() == url {
                    picture.set_paintable(Some(&t));
                    picture.add_css_class("fade-in");
                }
            }
        });
    }

    fn pool_row(&self, b: &Rc<Browser>, p: &Pool) -> gtk::Box {
        let open = button("Open");
        let (s, weak, pool) = (self.clone(), Rc::downgrade(b), p.clone());
        open.connect_clicked(move |_| {
            if let Some(b) = weak.upgrade() {
                s.open_pool(&b, pool.clone());
            }
        });
        let list = vbox(0);
        let about = format!("{} posts   ·   {}", thousands(p.post_ids.len()), p.category);
        let r = row(&list, &p.title(), &about, &open);
        open.update_property(&[gtk::accessible::Property::Label(&format!(
            "Open {}",
            p.title()
        ))]);
        list.remove(&r);
        r
    }
    fn open_pool(&self, b: &Rc<Browser>, pool: Pool) {
        clear(&b.pool_bar);
        let back = button("Back");
        let (s, weak) = (self.clone(), Rc::downgrade(b));
        back.connect_clicked(move |_| {
            if let Some(b) = weak.upgrade() {
                s.close_pool(&b);
                s.online_more(&b, true);
            }
        });
        b.pool_bar.append(&back);
        let title = label(&pool.title(), &["heading"]);
        title.set_hexpand(true);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        b.pool_bar.append(&title);
        let save = button("Download pool");
        let (s, p) = (self.clone(), pool.clone());
        save.connect_clicked(move |_| {
            let (s, p) = (s.clone(), p.clone());
            confirm(
                &s.get::<adw::ApplicationWindow>("window"),
                &format!("Download “{}”?", p.title()),
                &format!(
                    "{} posts are added to your stash and can be read in order under Pools.",
                    thousands(p.post_ids.len())
                ),
                "Download",
                {
                    let s = s.clone();
                    move || s.save_pool(p.clone())
                },
            );
        });
        b.pool_bar.append(&save);
        b.pool_bar.set_visible(true);
        b.pool.replace(Some(pool));
        self.online_more(b, true);
    }
    fn close_pool(&self, b: &Browser) {
        b.pool.take();
        b.pool_bar.set_visible(false);
    }
    fn save_pool(&self, pool: Pool) {
        let s = self.clone();
        self.notice("Reading the pool…");
        glib::spawn_future_local(async move {
            let client = match s.online().await {
                Ok(c) => c,
                Err(e) => return s.notice(&e),
            };
            let ids = pool.post_ids.clone();
            let rows = engine::net(async move {
                let mut rows = vec![];
                for part in ids.chunks(PAGE) {
                    rows.extend(client.exact(part).await?);
                }
                Ok(rows)
            })
            .await;
            match rows {
                Ok(rows) => s.save_posts(rows, Some(pool)),
                Err(e) => s.notice(&e),
            }
        });
    }
    /// Put posts in front of the download queue.
    fn save_posts(&self, rows: Vec<Listing>, pool: Option<Pool>) {
        let (Some(root), Some(a)) = (self.root.borrow().clone(), self.remote_account()) else {
            return self.notice("Open a stash first");
        };
        let files = self.settings.borrow().files.clone();
        let s = self.clone();
        glib::spawn_future_local(async move {
            let ids: Vec<i64> = rows.iter().map(|l| l.post.id()).collect();
            let saves_pool = pool.is_some();
            let done = engine::with(root, async move |db| {
                let posts: Vec<_> = rows.into_iter().map(|l| (l.post, l.favorited)).collect();
                let n = db.request(&a.name, &posts, &files).await?;
                if let Some(p) = pool {
                    db.save_pool(p.id, &p.title(), &p.post_ids).await?;
                }
                Ok(n)
            })
            .await;
            match done {
                Ok(n) => {
                    s.site.asked.borrow_mut().extend(ids);
                    if n > 0 && !s.sync.running.get() {
                        s.run_task(Task::Transfer);
                    }
                    if saves_pool {
                        s.change_groups(async |_| Ok(()));
                    }
                    s.notice(&match n {
                        0 => "Already in your stash".to_owned(),
                        1 => "Download added".to_owned(),
                        n => format!("{} downloads added", thousands(n)),
                    });
                    s.refresh_online();
                }
                Err(e) => s.notice(&e),
            }
        });
    }

    fn count_saved(&self) {
        let saved = self
            .all()
            .map(|o| item(&o))
            .filter(|r| !r.missing)
            .filter_map(|r| Some(r.post?.id))
            .collect();
        self.site.saved.replace(saved);
    }
    /// Show downloads that finished and changes made from a post.
    pub fn refresh_online(&self) {
        let Page::Online(_) = self.page.get() else {
            return;
        };
        self.count_saved();
        let Some(b) = self.browser() else { return };
        if let Some(d) = b.open.borrow().as_ref()
            && let Some(l) = row_at(&b.store, d.at)
        {
            self.fill_post(&b, &d.side, &l);
        }
        let n = b.store.n_items();
        let asked = self.site.asked.borrow().clone();
        for i in 0..n {
            if row_at(&b.store, i).is_some_and(|l| asked.contains(&l.post.id())) {
                b.store.items_changed(i, 1, 1);
            }
        }
    }
    fn change_post(&self, b: &Browser, id: i64, change: impl FnOnce(&mut Listing)) {
        for i in 0..b.store.n_items() {
            let o = b.store.item(i).and_downcast::<glib::BoxedAnyObject>();
            let Some(o) = o.filter(|o| o.borrow::<Listing>().post.id() == id) else {
                continue;
            };
            change(&mut o.borrow_mut::<Listing>());
            b.store.items_changed(i, 1, 1);
            break;
        }
        self.refresh_online();
    }

    /// Stop playback and return to the grid.
    pub fn close_post(&self) {
        let Some(b) = self.browser() else { return };
        if b.open.take().is_some() {
            clear(&b.detail);
            b.stack.set_visible_child_name("posts");
        }
    }
    fn step_post(&self, by: i32) {
        let Some(b) = self.browser() else { return };
        let at = b.open.borrow().as_ref().map(|d| d.at);
        if let Some(at) = at.and_then(|at| at.checked_add_signed(by))
            && at < b.store.n_items()
        {
            self.open_post_at(at);
            if at + 5 > b.store.n_items() {
                self.online_more(&b, false);
            }
        }
    }
    pub fn open_post_at(&self, at: u32) {
        let Some(b) = self.browser() else { return };
        let Some(l) = row_at(&b.store, at) else {
            return;
        };
        b.open.take();
        clear(&b.detail);
        let left = vbox(0);
        left.add_css_class("viewer");
        left.set_hexpand(true);
        let over = gtk::Overlay::new();
        over.set_vexpand(true);
        let picture = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .build();
        over.set_child(Some(&picture));
        let play = icon_button("play", "Play (Space)");
        play.add_css_class("play");
        play.set_halign(gtk::Align::Center);
        play.set_valign(gtk::Align::Center);
        let kind = library::kind(std::path::Path::new(l.post.url()));
        play.set_visible(kind != library::Kind::Image);
        let s = self.clone();
        play.connect_clicked(move |_| s.play_post());
        over.add_overlay(&play);
        for (name, tip, align, by) in [
            ("previous", "Previous (←)", gtk::Align::Start, -1),
            ("next", "Next (→)", gtk::Align::End, 1),
        ] {
            let step = icon_button(name, tip);
            step.add_css_class("step");
            step.set_halign(align);
            step.set_valign(gtk::Align::Center);
            let s = self.clone();
            step.connect_clicked(move |_| s.step_post(by));
            over.add_overlay(&step);
        }
        left.append(&over);
        b.detail.append(&left);

        let panel = vbox(0);
        panel.add_css_class("panel");
        panel.add_css_class("inspector");
        panel.set_width_request(280);
        let head = hbox(8);
        head.add_css_class("inspector-head");
        let back = button("Back to posts");
        back.add_css_class("flat");
        back.set_valign(gtk::Align::Center);
        let s = self.clone();
        back.connect_clicked(move |_| s.close_post());
        head.append(&back);
        panel.append(&head);
        let body = vbox(10);
        body.add_css_class("inspector-body");
        let side = vbox(8);
        body.append(&side);
        let talk = vbox(8);
        body.append(&talk);
        panel.append(
            &gtk::ScrolledWindow::builder()
                .child(&body)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        );
        b.detail.append(&panel);
        self.fill_post(&b, &side, &l);
        self.show_comments(&talk, l.post.id());
        self.online_picture(
            l.sample.clone().or(l.preview.clone()),
            l.post.rating(),
            &picture,
        );
        b.open.replace(Some(Detail {
            at,
            id: l.post.id(),
            side,
            picture,
            play,
            player: None,
            _file: None,
        }));
        b.stack.set_visible_child_name("detail");
    }

    /// Facts, actions and tags of the open post.
    fn fill_post(&self, b: &Rc<Browser>, side: &gtk::Box, l: &Listing) {
        clear(side);
        let id = l.post.id();
        let title = label(&format!("#{id}"), &["post-title"]);
        title.set_selectable(true);
        side.append(&title);
        let ext = l.post.url().rsplit('.').next().unwrap_or_default();
        side.append(&label(
            &format!(
                "{}   ·   {} × {}   ·   {}",
                ext.to_uppercase(),
                l.size.0,
                l.size.1,
                bytes(l.post.bytes())
            ),
            &["subtle"],
        ));
        let rating = match l.post.rating() {
            "s" => "Safe",
            "q" => "Questionable",
            _ => "Explicit",
        };
        for (k, v) in [
            ("Uploader", l.uploader.as_str()),
            ("Posted", l.post.date()),
            ("Rating", rating),
            ("Score", &format!("{:+}", l.up + l.down)),
            ("Favorites", &thousands(l.favorites.max(0) as usize)),
        ] {
            let r = hbox(12);
            r.append(&label(k, &["subtle"]));
            let v = label(v, &[]);
            v.set_hexpand(true);
            v.set_xalign(1.);
            v.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            r.append(&v);
            side.append(&r);
        }
        let votes = hbox(8);
        votes.set_homogeneous(true);
        for (score, text, count) in [(1, "Upvote", l.up), (-1, "Downvote", -l.down)] {
            let on = l.vote == score;
            let v = gtk::ToggleButton::with_label(&format!("{text} {count}"));
            v.set_active(on);
            let (s, weak) = (self.clone(), Rc::downgrade(b));
            let (next, old) = (if on { 0 } else { score }, l.vote);
            v.connect_clicked(move |v| {
                v.set_sensitive(false);
                let Some(b) = weak.upgrade() else { return };
                s.ask_online(
                    &b,
                    move |c: Online| async move { c.vote(id, next).await },
                    move |s, b| {
                        s.change_post(b, id, |l| {
                            l.up += (next == 1) as i64 - (old == 1) as i64;
                            l.down -= (next == -1) as i64 - (old == -1) as i64;
                            l.vote = next;
                        });
                    },
                );
            });
            votes.append(&v);
        }
        side.append(&votes);
        let keep = hbox(8);
        keep.set_homogeneous(true);
        let on = l.favorited;
        let star = button(if on { "Unfavorite" } else { "Favorite" });
        star.set_tooltip_text(Some(if on {
            "Removes it from your e621 favorites. Files in your stash stay."
        } else {
            "Adds it to your e621 favorites. The next sync downloads it."
        }));
        let (s, weak) = (self.clone(), Rc::downgrade(b));
        star.connect_clicked(move |v| {
            v.set_sensitive(false);
            let Some(b) = weak.upgrade() else { return };
            s.ask_online(
                &b,
                move |c: Online| async move { c.favorite(id, !on).await },
                move |s, b| {
                    s.change_post(b, id, |l| {
                        l.favorited = !on;
                        l.favorites += if on { -1 } else { 1 };
                    });
                    let root = s.root.borrow().clone();
                    let account = b.account.clone();
                    if let Some(root) = root {
                        glib::spawn_future_local(engine::with(root, async move |db| {
                            db.mark_favorite(&account, id, !on).await
                        }));
                    }
                },
            );
        });
        keep.append(&star);
        let state = self.online_state(l);
        let waiting = state == "In stash" || state == "Queued";
        let save = button(if waiting { state } else { "Download" });
        save.set_sensitive(!waiting);
        let (s, row) = (self.clone(), l.clone());
        save.connect_clicked(move |v| {
            v.set_sensitive(false);
            s.save_posts(vec![row.clone()], None);
        });
        keep.append(&save);
        side.append(&keep);
        let web = button("View on e621");
        let s = self.clone();
        web.connect_clicked(move |_| {
            gtk::UriLauncher::new(&format!("https://e621.net/posts/{id}")).launch(
                Some(&s.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                |_| {},
            );
        });
        side.append(&web);
        for pool in l.pools.iter().copied() {
            let open = button(&format!("Open pool #{pool}"));
            let s = self.clone();
            open.connect_clicked(move |_| s.find_pool(pool));
            side.append(&open);
        }
        if !l.description.trim().is_empty() {
            side.append(&label("Description", &["nav-title"]));
            let text = label(&plain(&l.description), &[]);
            text.set_wrap(true);
            text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            text.set_selectable(true);
            side.append(&text);
        }
        for group in search::GROUPS {
            let Some(names) = l.post.tags().get(group).filter(|n| !n.is_empty()) else {
                continue;
            };
            side.append(&label(
                &(group[..1].to_uppercase() + &group[1..]),
                &["nav-title"],
            ));
            let wrap = adw::WrapBox::builder()
                .child_spacing(5)
                .line_spacing(5)
                .build();
            for name in names {
                let chip = button(name);
                search::chip_class(&chip, group);
                chip.set_tooltip_text(Some(&format!("Search e621 for {name}")));
                let (s, name) = (self.clone(), name.clone());
                chip.connect_clicked(move |_| s.search_online(&name));
                wrap.append(&chip);
            }
            side.append(&wrap);
        }
    }
    fn search_online(&self, tag: &str) {
        self.close_post();
        self.go(Page::Online(Feed::Browse));
        if let Some(b) = self.browser() {
            self.close_pool(&b);
            b.entry.set_text(tag);
            self.online_more(&b, true);
        }
    }
    fn find_pool(&self, id: i64) {
        let s = self.clone();
        glib::spawn_future_local(async move {
            let client = match s.online().await {
                Ok(c) => c,
                Err(e) => return s.notice(&e),
            };
            match engine::net(async move { client.pool(id).await }).await {
                Ok(pool) => {
                    s.close_post();
                    s.go(Page::Online(Feed::Pools));
                    if let Some(b) = s.browser() {
                        s.open_pool(&b, pool);
                    }
                }
                Err(e) => s.notice(&e),
            }
        });
    }
    /// One change on e621. The page follows only after the site accepted it.
    fn ask_online<F>(
        &self,
        b: &Rc<Browser>,
        work: impl FnOnce(Online) -> F + 'static,
        done: impl FnOnce(&Explorer, &Rc<Browser>) + 'static,
    ) where
        F: Future<Output = anyhow::Result<()>> + Send + 'static,
    {
        let (s, b) = (self.clone(), b.clone());
        glib::spawn_future_local(async move {
            let result = match s.online().await {
                Ok(c) => engine::net(work(c)).await,
                Err(e) => Err(e),
            };
            match result {
                Ok(()) => done(&s, &b),
                Err(e) => {
                    s.notice(&e);
                    s.refresh_online();
                }
            }
        });
    }

    fn show_comments(&self, talk: &gtk::Box, post: i64) {
        talk.append(&label("Comments", &["nav-title"]));
        let list = vbox(10);
        list.append(&label("Loading…", &["subtle"]));
        talk.append(&list);
        let text = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .accepts_tab(false)
            .height_request(60)
            .css_classes(["note"])
            .build();
        text.update_property(&[gtk::accessible::Property::Label("Your comment")]);
        talk.append(&text);
        let send = button("Post comment publicly");
        send.set_sensitive(false);
        let b = send.clone();
        let read = |t: &gtk::TextBuffer| t.text(&t.start_iter(), &t.end_iter(), false);
        text.buffer()
            .connect_changed(move |t| b.set_sensitive(!read(t).trim().is_empty()));
        talk.append(&send);
        let (s, l) = (self.clone(), list.clone());
        send.connect_clicked(move |send| {
            send.set_sensitive(false);
            let body = read(&text.buffer()).trim().to_owned();
            let (s, l, text) = (s.clone(), l.clone(), text.clone());
            let Some(b) = s.browser() else { return };
            s.ask_online(
                &b,
                move |c: Online| async move { c.comment(post, &body).await },
                move |s, _| {
                    text.buffer().set_text("");
                    s.notice("Comment posted");
                    s.load_comments(&l, post);
                },
            );
        });
        self.load_comments(&list, post);
    }
    fn load_comments(&self, list: &gtk::Box, post: i64) {
        let (s, list) = (self.clone(), list.clone());
        glib::spawn_future_local(async move {
            // Skip posts that are only passed on the way to another one.
            glib::timeout_future(Duration::from_millis(400)).await;
            if !s
                .browser()
                .is_some_and(|b| b.open.borrow().as_ref().is_some_and(|d| d.id == post))
            {
                return;
            }
            let rows: Result<Vec<Comment>, String> = match s.online().await {
                Ok(c) => engine::net(async move { c.comments(post).await }).await,
                Err(e) => Err(e),
            };
            clear(&list);
            let rows = match rows {
                Ok(rows) => rows,
                Err(e) => return list.append(&label(&e, &["subtle"])),
            };
            if rows.is_empty() {
                list.append(&label("No comments yet", &["subtle"]));
            }
            for c in rows {
                let one = vbox(2);
                let day = c.created_at.get(..10).unwrap_or_default();
                let name = c.creator_name.as_deref().unwrap_or("Unknown");
                one.append(&label(
                    &format!("{name}   ·   {day}   ·   {:+}", c.score),
                    &["subtle"],
                ));
                let text = label(&plain(&c.body), &[]);
                text.set_wrap(true);
                text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                text.set_selectable(true);
                one.append(&text);
                list.append(&one);
            }
        });
    }

    /// Load the video or GIF once, then play and pause it.
    fn play_post(&self) {
        let Some(b) = self.browser() else { return };
        let (id, play) = {
            let open = b.open.borrow();
            let Some(d) = open.as_ref() else { return };
            if let Some(p) = &d.player {
                return d.play.set_visible(!p.toggle());
            }
            (d.id, d.play.clone())
        };
        let Some(l) = b
            .open
            .borrow()
            .as_ref()
            .and_then(|d| row_at(&b.store, d.at))
        else {
            return;
        };
        if !play.is_visible() || !play.is_sensitive() {
            return;
        }
        play.set_sensitive(false);
        self.notice("Loading…");
        let s = self.clone();
        glib::spawn_future_local(async move {
            let url = l.post.url().to_owned();
            let file = match s.online().await {
                Ok(c) => {
                    engine::net(async move {
                        anyhow::ensure!(
                            l.post.bytes() <= PLAY_LIMIT as u64,
                            "This file is too large to play here. Download it instead."
                        );
                        let data = c.media(&url, PLAY_LIMIT).await?;
                        let mut file = tempfile::NamedTempFile::new()?;
                        file.write_all(&data)?;
                        Ok(file)
                    })
                    .await
                }
                Err(e) => Err(e),
            };
            play.set_sensitive(true);
            let mut open = b.open.borrow_mut();
            let Some(d) = open.as_mut().filter(|d| d.id == id) else {
                return;
            };
            match file {
                Ok(file) => {
                    let c = s.settings.borrow();
                    let volume = if c.muted { 0 } else { c.volume };
                    let a = s.clone();
                    d.player = Some(viewer::listen(
                        file.path().to_owned(),
                        &d.picture,
                        c.hardware,
                        volume,
                        move |e| a.notice(&format!("Playback unavailable. {e}")),
                    ));
                    d._file = Some(file);
                    d.play.set_visible(false);
                }
                Err(e) => s.notice(&e),
            }
        });
    }

    /// Keys while a page of e621 is shown. None leaves the key to the window.
    pub fn online_key(&self, key: gdk::Key, control: bool, typing: bool) -> Option<bool> {
        let Page::Online(_) = self.page.get() else {
            return None;
        };
        let b = self.browser()?;
        let open = b.open.borrow().is_some();
        match key {
            gdk::Key::f | gdk::Key::l if control => {
                self.close_post();
                b.entry.grab_focus();
            }
            gdk::Key::r if control => self.online_more(&b, true),
            gdk::Key::F5 => self.online_more(&b, true),
            // These act on the library selection, which is not visible here.
            gdk::Key::c | gdk::Key::d if control => return Some(false),
            _ if typing || control || !open => return None,
            gdk::Key::Escape => self.close_post(),
            gdk::Key::Left => self.step_post(-1),
            gdk::Key::Right => self.step_post(1),
            gdk::Key::space => self.play_post(),
            _ => return None,
        }
        Some(true)
    }
    #[cfg(test)]
    pub fn online_rows(&self) -> u32 {
        self.browser().map_or(0, |b| b.store.n_items())
    }
}

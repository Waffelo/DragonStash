//! Browsing e621 in the window. Laid out like the Explorer and the viewer.
use super::*;
use crate::widgets::*;
use engine::Task;
use library::{
    accounts::{Account, secrets},
    sync::remote::{Blacklist, Comment, Listing, Online, PAGE, PICTURE, Pool, plain, trim},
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
    textures: RefCell<Textures>,
    /// Pictures still loading, by the widget that shows them.
    loads: RefCell<HashMap<usize, glib::JoinHandle<()>>>,
    /// Posts in the stash, and posts asked for since the window opened.
    saved: RefCell<HashSet<i64>>,
    asked: RefCell<HashSet<i64>>,
    page: RefCell<Option<Rc<Browser>>>,
}
/// Decoded pictures in memory. The least recently shown ones leave first.
#[derive(Default)]
struct Textures {
    map: HashMap<String, (gdk::Texture, u64)>,
    clock: u64,
    bytes: usize,
}
impl Textures {
    const LIMIT: usize = 192 << 20;
    fn size(t: &gdk::Texture) -> usize {
        t.width() as usize * t.height() as usize * 4
    }
    fn get(&mut self, url: &str) -> Option<gdk::Texture> {
        self.clock += 1;
        let (t, used) = self.map.get_mut(url)?;
        *used = self.clock;
        Some(t.clone())
    }
    fn insert(&mut self, url: String, t: gdk::Texture) {
        let size = Self::size(&t);
        if size > Self::LIMIT / 2 {
            return;
        }
        self.clock += 1;
        if let Some((old, _)) = self.map.insert(url, (t, self.clock)) {
            self.bytes -= Self::size(&old);
        }
        self.bytes += size;
        while self.bytes > Self::LIMIT {
            let oldest = self.map.iter().min_by_key(|(_, v)| v.1);
            let Some(url) = oldest.map(|(url, _)| url.clone()) else {
                break;
            };
            if let Some((t, _)) = self.map.remove(&url) {
                self.bytes -= Self::size(&t);
            }
        }
    }
}
/// One quality of a picture, and whether it is small enough to keep on disk.
type Stage = (String, bool);
/// From the smallest to the sharpest picture of a post.
fn stages(l: &Listing) -> Vec<Stage> {
    let mut all: Vec<Stage> = l.preview.iter().map(|u| (u.clone(), true)).collect();
    all.extend(l.sample.iter().map(|u| (u.clone(), true)));
    let pixels = l.size.0.saturating_mul(l.size.1);
    if moving(l).is_none() && l.post.bytes() <= PICTURE as u64 && pixels <= 40_000_000 {
        all.push((l.post.url().to_owned(), false));
    }
    // Small files are their own sample.
    let mut seen = HashSet::new();
    all.retain(|(url, _)| seen.insert(url.clone()));
    all
}
/// Room on disk for previews and samples.
const DISK: u64 = 256 << 20;

struct Browser {
    feed: Feed,
    account: String,
    query: RefCell<String>,
    order: gtk::DropDown,
    /// Title row, hidden while a post is open.
    head: gtk::Box,
    title: gtk::Label,
    count: gtk::Label,
    save_pool: gtk::Button,
    grid: gtk::GridView,
    tile_height: gtk::Adjustment,
    stack: gtk::Stack,
    store: gio::ListStore,
    scroll: gtk::ScrolledWindow,
    status: RefCell<String>,
    message: gtk::Label,
    mascot: gtk::Image,
    action: gtk::Button,
    pools: gtk::Box,
    detail: gtk::Box,
    pool: RefCell<Option<Pool>>,
    page: Cell<u32>,
    busy: Cell<bool>,
    end: Cell<bool>,
    hidden: Cell<usize>,
    serial: Cell<u64>,
    requested_post: Cell<Option<i64>>,
    open: RefCell<Option<Detail>>,
}
struct Detail {
    at: u32,
    id: i64,
    panel: gtk::Box,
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
/// Badge of a post that moves.
fn moving(l: &Listing) -> Option<&'static str> {
    match library::kind(std::path::Path::new(l.post.url())) {
        library::Kind::Image => None,
        library::Kind::Gif => Some("GIF"),
        library::Kind::Video => Some("▷"),
    }
}
/// A folding part of the inspector, with the same title bar as its tags.
fn fold(parent: &gtk::Box, title: &str, count: usize, body: &impl IsA<gtk::Widget>) {
    let head = search::group_head(title, count);
    head.set_active(true);
    let w = body.clone().upcast::<gtk::Widget>();
    head.connect_toggled(move |h| w.set_visible(h.is_active()));
    parent.append(&head);
    parent.append(body);
}
fn fact(facts: &gtk::Box, name: &str, value: &str) -> gtk::Box {
    let r = hbox(4);
    r.append(&label(name, &["subtle"]));
    let v = label(value, &[]);
    v.set_hexpand(true);
    v.set_xalign(1.);
    v.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    r.append(&v);
    facts.append(&r);
    r
}
fn button(text: &str) -> gtk::Button {
    gtk::Button::with_label(text)
}

impl Feed {
    fn title(self) -> &'static str {
        match self {
            Feed::Browse => "Browse",
            Feed::Favorites => "Starred",
            Feed::Pools => "Browse pools",
        }
    }
}
impl Browser {
    fn set_status(&self, text: &str) {
        self.status.replace(text.into());
    }
    fn name(&self) -> String {
        let pool = self.pool.borrow();
        pool.as_ref()
            .map_or_else(|| self.feed.title().to_owned(), Pool::title)
    }
}

impl Explorer {
    /// What the window around the page has to show: whether a post is open,
    /// where Back leads, and the title.
    pub fn online_chrome(&self) -> Option<(bool, Option<String>, String)> {
        let Page::Online(_) = self.page.get() else {
            return None;
        };
        let b = self.browser()?;
        let open = b.open.borrow();
        if let Some(d) = open.as_ref() {
            let on = self.get::<gtk::ToggleButton>("details_toggle").is_active();
            d.panel.set_visible(on);
            return Some((true, Some(b.name()), format!("#{}", d.id)));
        }
        let back = b.pool.borrow().as_ref().map(|_| b.feed.title().to_owned());
        Some((false, back, String::new()))
    }
    pub fn online_status(&self) -> String {
        let Some(b) = self.browser() else {
            return String::new();
        };
        if let Some(d) = b.open.borrow().as_ref() {
            let of = thousands(b.store.n_items() as usize);
            return format!("{} of {of}", thousands(d.at as usize + 1));
        }
        b.status.borrow().clone()
    }
    /// One step back inside the e621 pages. False if there is none.
    pub fn online_back(&self) -> bool {
        if self.online_chrome().is_none_or(|c| c.1.is_none()) {
            return false;
        }
        let Some(b) = self.browser() else {
            return false;
        };
        if b.open.borrow().is_some() {
            self.close_post();
        } else {
            self.close_pool(&b);
            self.online_more(&b, true);
        }
        true
    }
    pub fn reload_online(&self) -> bool {
        let Page::Online(_) = self.page.get() else {
            return false;
        };
        if let Some(b) = self.browser() {
            self.online_more(&b, true);
        }
        true
    }
    pub fn install_online(&self) {
        let entry = self.get::<gtk::SearchEntry>("online_search");
        if let Some(image) = entry.first_child().and_downcast::<gtk::Image>() {
            image.set_visible(false);
        }
        let glass = icon("search");
        glass.set_margin_start(9);
        glass.set_margin_end(5);
        self.get::<gtk::Box>("online_box").prepend(&glass);
        entry.set_tooltip_text(Some("Press Enter to search"));
        let s = self.clone();
        entry.connect_activate(move |e| {
            if let Some(b) = s.browser() {
                b.query.replace(e.text().trim().to_owned());
                s.close_pool(&b);
                s.online_more(&b, true);
            }
        });
    }
    fn fit_online(&self, b: &Browser) {
        if b.grid.has_css_class("rows") {
            return;
        }
        let c = self.settings.borrow();
        let width = b.scroll.width() - 14;
        if width <= 0 {
            return;
        }
        let n = (width / (c.tile + c.gap)).clamp(1, 40) as u32;
        // GridView divides leftover width among columns. Match that width
        // vertically without replacing the factory or restarting loads.
        b.tile_height.set_value((width / n as i32 - c.gap) as f64);
        if b.grid.max_columns() != n {
            b.grid.set_max_columns(n);
        }
    }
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
        let entry = self.get::<gtk::SearchEntry>("online_search");
        entry.set_placeholder_text(Some(match feed {
            Feed::Browse => "Search e621 tags",
            Feed::Favorites => "Search your e621 favorites",
            Feed::Pools => "Search pools by name",
        }));
        let account = self.remote_account().map(|a| a.name).unwrap_or_default();
        if let Some(b) = self.browser()
            && b.feed == feed
            && b.account == account
        {
            entry.set_text(&b.query.borrow());
            return self.refresh_online();
        }
        entry.set_text("");
        self.close_post();
        let b = self.build_browser(feed, account.clone());
        self.site.page.replace(Some(b.clone()));
        if account.is_empty() {
            return self.online_message(
                &b,
                "Connect an e621 account to browse from here.",
                "Add account…",
                Pose::Waiting,
            );
        }
        self.online_more(&b, true);
    }

    fn build_browser(&self, feed: Feed, account: String) -> Rc<Browser> {
        let root = self.get::<gtk::Box>("online_page");
        clear(&root);
        let head = hbox(8);
        head.add_css_class("library-head");
        let title = label(feed.title(), &["library-title"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        head.append(&title);
        let count = label("", &["subtle"]);
        head.append(&count);
        head.append(&gtk::Box::builder().hexpand(true).build());
        let save_pool = button("Download pool");
        save_pool.set_valign(gtk::Align::Center);
        save_pool.set_visible(false);
        head.append(&save_pool);
        let sort = icon("sort");
        sort.set_visible(feed != Feed::Pools);
        head.append(&sort);
        let order = gtk::DropDown::from_strings(&[
            "Newest first",
            "Highest score",
            "Most favorites",
            "Random",
        ]);
        order.set_width_request(130);
        order.set_valign(gtk::Align::Center);
        order.set_tooltip_text(Some("Sort order"));
        order.update_property(&[gtk::accessible::Property::Label("Sort order")]);
        order.set_visible(feed != Feed::Pools);
        head.append(&order);
        root.append(&head);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let tile_height =
            gtk::Adjustment::new(self.settings.borrow().tile as f64, 1., 2048., 1., 1., 0.);
        let grid = gtk::GridView::builder()
            .model(&gtk::NoSelection::new(Some(store.clone())))
            .factory(&self.online_factory(Some(&tile_height)))
            .min_columns(1)
            .max_columns(8)
            .single_click_activate(true)
            .tab_behavior(gtk::ListTabBehavior::Item)
            .build();
        grid.update_property(&[gtk::accessible::Property::Label("Posts on e621")]);
        let tiles = gtk::ToggleButton::new();
        let rows = gtk::ToggleButton::new();
        rows.set_group(Some(&tiles));
        tiles.set_active(true);
        for (control, name, tip) in [(&tiles, "grid", "Post grid"), (&rows, "list", "Post list")] {
            control.set_valign(gtk::Align::Center);
            set_icon(control, name, tip);
            head.append(control);
            control.set_visible(feed != Feed::Pools);
            if feed == Feed::Pools {
                save_pool
                    .bind_property("visible", control, "visible")
                    .sync_create()
                    .build();
            }
        }
        let s = self.clone();
        grid.connect_activate(move |_, at| s.open_post_at(at));
        let scroll = gtk::ScrolledWindow::builder()
            .child(&grid)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();

        let empty = vbox(12);
        empty.set_valign(gtk::Align::Center);
        empty.set_halign(gtk::Align::Center);
        let mascot = mascot(Pose::Waiting, 160);
        empty.append(&mascot);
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
        pools.set_valign(gtk::Align::Start);
        let pool_body = vbox(0);
        pool_body.add_css_class("pool-list");
        pool_body.append(&pools);
        let pool_page = gtk::ScrolledWindow::builder()
            .child(&pool_body)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let detail = hbox(0);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hhomogeneous(false);
        stack.add_named(&scroll, Some("posts"));
        stack.add_named(&empty, Some("message"));
        stack.add_named(&pool_page, Some("pools"));
        stack.add_named(&detail, Some("detail"));
        root.append(&stack);

        let b = Rc::new(Browser {
            feed,
            account,
            query: Default::default(),
            order: order.clone(),
            head,
            title,
            count,
            save_pool: save_pool.clone(),
            grid: grid.clone(),
            tile_height,
            stack,
            store,
            scroll: scroll.clone(),
            status: Default::default(),
            message,
            mascot,
            action: action.clone(),
            pools,
            detail,
            pool: Default::default(),
            page: Default::default(),
            busy: Default::default(),
            end: Default::default(),
            hidden: Default::default(),
            serial: Default::default(),
            requested_post: Default::default(),
            open: Default::default(),
        });
        let (s, weak) = (self.clone(), Rc::downgrade(&b));
        rows.connect_toggled(move |button| {
            let Some(b) = weak.upgrade() else { return };
            let list = button.is_active();
            if list {
                b.grid.add_css_class("rows");
                b.grid.set_max_columns(1);
            } else {
                b.grid.remove_css_class("rows");
                s.fit_online(&b);
            }
            b.grid
                .set_factory(Some(&s.online_factory((!list).then_some(&b.tile_height))));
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
        order.connect_selected_notify(move |_| again());
        let (s, weak) = (self.clone(), Rc::downgrade(&b));
        save_pool.connect_clicked(move |_| {
            let pool = weak.upgrade().and_then(|b| b.pool.borrow().clone());
            if let Some(p) = pool {
                s.confirm_pool(p);
            }
        });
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
        let (s, weak) = (self.clone(), Rc::downgrade(&b));
        scroll.hadjustment().connect_changed(move |_| {
            if let Some(b) = weak.upgrade() {
                s.fit_online(&b);
            }
        });
        let adj = scroll.vadjustment();
        for signal in ["value-changed", "changed"] {
            let (s, weak) = (self.clone(), Rc::downgrade(&b));
            adj.connect_local(signal, false, move |_| {
                if let Some(b) = weak.upgrade() {
                    s.fit_online(&b);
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
    fn online_message(&self, b: &Browser, text: &str, action: &str, pose: Pose) {
        set_mascot(&b.mascot, pose);
        b.message.set_label(text);
        b.action.set_label(action);
        b.action.set_visible(!action.is_empty());
        b.stack.set_visible_child_name("message");
    }

    /// Load the first or the next page.
    fn online_more(&self, b: &Rc<Browser>, fresh: bool) {
        if fresh {
            b.requested_post.take();
            self.close_post();
            b.serial.set(b.serial.get() + 1);
            b.page.set(0);
            b.end.set(false);
            b.busy.set(false);
            b.hidden.set(0);
            b.store.remove_all();
            clear(&b.pools);
            b.count.set_label("");
            b.title.set_label(&b.name());
            b.save_pool.set_visible(b.pool.borrow().is_some());
            self.chrome();
            self.online_message(b, "Loading…", "", Pose::Searching);
        }
        if b.busy.get() || b.end.get() {
            return;
        }
        b.busy.set(true);
        b.set_status("Loading…");
        self.show_status();
        let (s, b, serial) = (self.clone(), b.clone(), b.serial.get());
        glib::spawn_future_local(async move {
            // A newer search replaced this one before it was sent.
            if b.serial.get() != serial {
                return;
            }
            gio::spawn_blocking(|| trim(&Self::online_dir(), DISK));
            let page = b.page.get() + 1;
            let mut text = b.query.borrow().clone();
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
                    if let Some(id) = b.requested_post.take()
                        && s.page.get() == Page::Online(Feed::Browse)
                        && s.browser().is_some_and(|current| Rc::ptr_eq(&current, &b))
                        && let Some(at) = (0..b.store.n_items())
                            .find(|&at| row_at(&b.store, at).is_some_and(|l| l.post.id() == id))
                    {
                        s.open_post_at(at);
                    }
                }
                Err(e) => {
                    // Stop here until the user asks again.
                    b.end.set(true);
                    b.set_status(&e);
                    s.show_status();
                    if page == 1 {
                        s.online_message(&b, &e, "Try again", Pose::Error);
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
        let listing = b.pools.first_child().is_some() && b.pool.borrow().is_none();
        if listing {
            let n = b.pools.observe_children().n_items() as usize;
            b.count.set_label(&format!(
                "{} pool{}",
                thousands(n),
                if n == 1 { "" } else { "s" }
            ));
            b.set_status("");
        } else {
            b.count.set_label(&format!(
                "{} post{}",
                thousands(n),
                if n == 1 { "" } else { "s" }
            ));
            b.set_status(hidden.trim_start_matches([' ', '·']));
        }
        self.show_status();
        if b.open.borrow().is_some() {
            return;
        }
        if listing {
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
            self.online_message(b, &format!("Nothing found{hidden}"), "", Pose::Waiting);
        }
    }

    fn online_factory(&self, height: Option<&gtk::Adjustment>) -> gtk::SignalListItemFactory {
        let list = height.is_none();
        let height = height.cloned();
        let tile = if list {
            56
        } else {
            self.settings.borrow().tile
        };
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            let frame = gtk::Overlay::new();
            frame.set_size_request(tile, tile);
            if let Some(height) = &height {
                height
                    .bind_property("value", &frame, "height-request")
                    .sync_create()
                    .build();
            }
            frame.set_overflow(gtk::Overflow::Hidden);
            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Cover);
            frame.add_overlay(&picture);
            let badge = label("", &["duration"]);
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::End);
            frame.add_overlay(&badge);
            let state = label("", &["duration"]);
            state.set_halign(gtk::Align::Start);
            state.set_valign(gtk::Align::Start);
            frame.add_overlay(&state);
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            if list {
                let row = hbox(12);
                row.add_css_class("file-row");
                row.append(&frame);
                let info = vbox(3);
                info.set_valign(gtk::Align::Center);
                info.set_hexpand(true);
                for classes in [&["heading"][..], &["subtle"][..]] {
                    let line = label("", classes);
                    line.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    info.append(&line);
                }
                row.append(&info);
                frame.remove_overlay(&state);
                state.remove_css_class("duration");
                state.add_css_class("subtle");
                state.set_valign(gtk::Align::Center);
                row.append(&state);
                li.set_child(Some(&row));
            } else {
                li.set_child(Some(&frame));
            }
        });
        let s = self.clone();
        factory.connect_bind(move |_, obj| {
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let o = li.item().and_downcast::<glib::BoxedAnyObject>().unwrap();
            let l = o.borrow::<Listing>();
            let child = li.child().unwrap();
            let frame = if list {
                child.first_child().unwrap()
            } else {
                child.clone()
            };
            let picture: gtk::Picture = frame.first_child().and_downcast().unwrap();
            let badge: gtk::Label = picture.next_sibling().and_downcast().unwrap();
            let state: gtk::Label = if list {
                let info = frame.next_sibling().unwrap();
                let title: gtk::Label = info.first_child().and_downcast().unwrap();
                let facts: gtk::Label = info.last_child().and_downcast().unwrap();
                let artist = l
                    .post
                    .tags()
                    .get("artist")
                    .map(|a| a.join(", "))
                    .unwrap_or_default();
                title.set_label(&format!("#{}   {artist}", l.post.id()));
                facts.set_label(&format!(
                    "{} × {}   ·   {}   ·   Score {:+}   ·   {} favorites",
                    l.size.0,
                    l.size.1,
                    bytes(l.post.bytes()),
                    l.up + l.down,
                    l.favorites
                ));
                child.last_child().and_downcast().unwrap()
            } else {
                badge.next_sibling().and_downcast().unwrap()
            };
            let text = moving(&l);
            badge.set_visible(text.is_some());
            badge.set_label(text.unwrap_or_default());
            let text = s.online_state(&l);
            state.set_visible(!text.is_empty());
            state.set_label(text);
            li.set_accessible_label(&format!("Post {}", l.post.id()));
            s.online_picture(stages(&l), l.post.rating(), &picture, false, vec![]);
        });
        let s = self.clone();
        factory.connect_unbind(move |_, obj| {
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            if let Some(p) = li
                .child()
                .and_then(|f| if list { f.first_child() } else { Some(f) })
                .and_then(|f| f.first_child())
                .and_downcast::<gtk::Picture>()
            {
                s.stop_picture(&p);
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
    /// Show the best stage in memory at once and sharpen it step by step.
    /// `ahead` is loaded afterwards without being shown.
    fn online_picture(
        &self,
        stages: Vec<Stage>,
        rating: &str,
        picture: &gtk::Picture,
        front: bool,
        ahead: Vec<Stage>,
    ) {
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
        self.stop_picture(picture);
        let known = {
            let mut textures = self.site.textures.borrow_mut();
            let found = stages.iter().enumerate().rev();
            found
                .filter_map(|(i, (url, _))| Some((i, textures.get(url)?)))
                .next()
        };
        let from = match known {
            Some((i, t)) => {
                picture.set_paintable(Some(&t));
                i + 1
            }
            None => 0,
        };
        let frame = picture.parent();
        if from == 0
            && let Some(f) = &frame
        {
            f.add_css_class("loading");
        }
        let key = picture.as_ptr() as usize;
        let (s, picture) = (self.clone(), picture.clone());
        let load = glib::spawn_future_local(async move {
            if !front && from == 0 {
                // Tiles that only fly past are never requested.
                glib::timeout_future(Duration::from_millis(60)).await;
            }
            let mut empty = from == 0;
            for (url, keep) in stages.into_iter().skip(from) {
                // Reuse a sharper cached image. Fetch a sample for a tile only
                // when the preview failed; originals are for the open post.
                if !front && (!empty || !keep) {
                    break;
                }
                // A failed stage leaves the one before it on screen.
                let Some(t) = s.fetch_picture(&url, front, keep).await else {
                    continue;
                };
                if picture.root().is_none() {
                    break;
                }
                picture.set_paintable(Some(&t));
                if std::mem::take(&mut empty) {
                    picture.add_css_class("fade-in");
                    if let Some(f) = picture.parent() {
                        f.remove_css_class("loading");
                    }
                }
            }
            if let Some(f) = picture.parent() {
                f.remove_css_class("loading");
            }
            if empty && !front {
                picture.set_paintable(Some(&paintable("image")));
            }
            // Stepping on cancels this together with the rest.
            for (url, keep) in ahead {
                s.fetch_picture(&url, false, keep).await;
            }
            s.site.loads.borrow_mut().remove(&key);
        });
        self.site.loads.borrow_mut().insert(key, load);
    }
    /// Cancel what is still loading for this widget.
    fn stop_picture(&self, picture: &gtk::Picture) {
        let load = self
            .site
            .loads
            .borrow_mut()
            .remove(&(picture.as_ptr() as usize));
        if let Some(load) = load {
            load.abort();
        }
        if let Some(f) = picture.parent() {
            f.remove_css_class("loading");
        }
    }
    async fn fetch_picture(&self, url: &str, front: bool, keep: bool) -> Option<gdk::Texture> {
        if let Some(t) = self.site.textures.borrow_mut().get(url) {
            return Some(t);
        }
        let client = self.online().await.ok()?;
        let store = (keep && self.settings.borrow().disk_cache).then(Self::online_dir);
        let from = url.to_owned();
        let data = engine::net(async move { client.picture(&from, front, store).await })
            .await
            .ok()?;
        let texture =
            gio::spawn_blocking(move || gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)))
                .await
                .ok()?
                .ok()?;
        self.site
            .textures
            .borrow_mut()
            .insert(url.to_owned(), texture.clone());
        Some(texture)
    }
    fn online_dir() -> PathBuf {
        if cfg!(test) {
            return std::env::temp_dir()
                .join(format!("dragonstash-test-{}/online", std::process::id()));
        }
        glib::user_cache_dir().join("dragonstash/online")
    }
    /// Forget every stored picture from e621.
    pub fn clear_online(&self) {
        self.site.textures.take();
        gio::spawn_blocking(|| {
            let _ = std::fs::remove_dir_all(Self::online_dir());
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
        b.pool.replace(Some(pool));
        self.online_more(b, true);
    }
    fn confirm_pool(&self, p: Pool) {
        let s = self.clone();
        confirm(
            &self.get::<adw::ApplicationWindow>("window"),
            &format!("Download “{}”?", p.title()),
            &format!(
                "{} posts are added to your stash and can be read in order under Pools.",
                thousands(p.post_ids.len())
            ),
            "Download",
            move || s.save_pool(p.clone()),
        );
    }
    fn close_pool(&self, b: &Browser) {
        b.pool.take();
        b.save_pool.set_visible(false);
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

    /// Stop playback and loading. True if a post was open.
    fn leave_post(&self, b: &Browser) -> bool {
        let open = b.open.take();
        if let Some(d) = &open {
            self.stop_picture(&d.picture);
        }
        open.is_some()
    }
    /// Stop playback and return to the grid.
    pub fn close_post(&self) {
        let Some(b) = self.browser() else { return };
        if self.leave_post(&b) {
            clear(&b.detail);
            b.head.set_visible(true);
            b.stack.set_visible_child_name("posts");
            self.chrome();
            self.show_status();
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
        self.leave_post(&b);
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
        left.append(&self.online_film(&b, at));
        b.detail.append(&left);

        let panel = vbox(0);
        panel.add_css_class("panel");
        panel.add_css_class("inspector");
        panel.set_width_request(280);
        let head = hbox(4);
        head.add_css_class("inspector-head");
        let title = label("Inspector", &["heading"]);
        title.set_hexpand(true);
        head.append(&title);
        let more = icon_button("more", "More actions");
        more.set_valign(gtk::Align::Center);
        let (s, weak) = (self.clone(), Rc::downgrade(&b));
        more.connect_clicked(move |w| {
            let row = weak.upgrade().and_then(|b| row_at(&b.store, at));
            if let Some(l) = row {
                popup(w, s.post_menu(&l));
            }
        });
        head.append(&more);
        panel.append(&head);
        let body = vbox(0);
        let side = vbox(0);
        body.append(&side);
        let talk = vbox(0);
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
        // The next posts and the last one open without waiting.
        let near = [at.checked_add(1), at.checked_add(2), at.checked_sub(1)];
        let ahead = near
            .into_iter()
            .flatten()
            .filter_map(|i| row_at(&b.store, i))
            .flat_map(|l| stages(&l).into_iter().filter(|s| s.1).take(2))
            .collect();
        self.online_picture(stages(&l), l.post.rating(), &picture, true, ahead);
        let autoplay = kind == library::Kind::Gif && !picture.has_css_class("blurred");
        b.open.replace(Some(Detail {
            at,
            id: l.post.id(),
            panel,
            side,
            picture,
            play,
            player: None,
            _file: None,
        }));
        b.head.set_visible(false);
        b.stack.set_visible_child_name("detail");
        self.chrome();
        self.show_status();
        if autoplay {
            self.play_post();
        }
    }

    /// Neighbors of the open post, like the filmstrip of the local viewer.
    fn online_film(&self, b: &Rc<Browser>, at: u32) -> gtk::ScrolledWindow {
        let film = hbox(4);
        film.set_halign(gtk::Align::Center);
        let window = self.get::<adw::ApplicationWindow>("window");
        let count = ((window.width() - 280) / 82).clamp(5, 24) as u32;
        let n = b.store.n_items();
        let first = at.saturating_sub(count / 2).min(n.saturating_sub(count));
        for i in first..(first + count).min(n) {
            let Some(l) = row_at(&b.store, i) else { break };
            let (frame, picture) = thumb(78);
            if let Some(text) = moving(&l) {
                let badge = label(text, &["duration"]);
                badge.set_halign(gtk::Align::End);
                badge.set_valign(gtk::Align::End);
                frame.add_overlay(&badge);
            }
            self.online_picture(stages(&l), l.post.rating(), &picture, false, vec![]);
            let one = gtk::Button::builder()
                .child(&frame)
                .tooltip_text(format!("Post {}", l.post.id()))
                .build();
            let name = format!("Post {}", l.post.id());
            one.update_property(&[gtk::accessible::Property::Label(&name)]);
            if i == at {
                one.add_css_class("current");
            }
            let s = self.clone();
            one.connect_clicked(move |_| s.open_post_at(i));
            film.append(&one);
        }
        gtk::ScrolledWindow::builder()
            .child(&film)
            .css_classes(["film"])
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .build()
    }
    fn post_menu(&self, l: &Listing) -> Vec<Choice> {
        let (s, id) = (self.clone(), l.post.id());
        let mut menu: Vec<Choice> = vec![(
            "external",
            "View post in browser".into(),
            Box::new(move || s.view_online(id)),
        )];
        for pool in l.pools.iter().copied() {
            let s = self.clone();
            menu.push((
                "list",
                format!("Open pool #{pool}"),
                Box::new(move || s.find_pool(pool)),
            ));
        }
        menu
    }
    fn view_online(&self, id: i64) {
        gtk::UriLauncher::new(&format!("https://e621.net/posts/{id}")).launch(
            Some(&self.get::<adw::ApplicationWindow>("window")),
            gio::Cancellable::NONE,
            |_| {},
        );
    }
    /// Facts, actions and tags of the open post.
    fn fill_post(&self, b: &Rc<Browser>, side: &gtk::Box, l: &Listing) {
        clear(side);
        let id = l.post.id();
        let top = vbox(8);
        top.add_css_class("inspector-body");
        side.append(&top);
        let line = hbox(6);
        let title = label(&format!("#{id}"), &["post-title"]);
        title.set_selectable(true);
        line.append(&title);
        let external = icon_button("external", "View post in browser");
        let s = self.clone();
        external.connect_clicked(move |_| s.view_online(id));
        line.append(&external);
        line.append(&gtk::Box::builder().hexpand(true).build());
        let on = l.favorited;
        let star = gtk::ToggleButton::builder().active(on).build();
        star.add_css_class("flat");
        star.add_css_class("star");
        if on {
            set_icon(&star, "heart-filled", "Remove from e621 favorites");
        } else {
            set_icon(&star, "heart", "Add to e621 favorites");
        }
        let (s, weak) = (self.clone(), Rc::downgrade(b));
        star.connect_clicked(move |v| {
            v.set_sensitive(false);
            if let Some(b) = weak.upgrade() {
                s.favorite_online(&b, id, !on);
            }
        });
        line.append(&star);
        top.append(&line);
        let ext = l.post.url().rsplit('.').next().unwrap_or_default();
        top.append(&label(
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
        fact(&top, "Uploader", &l.uploader);
        fact(&top, "Posted", l.post.date());
        fact(&top, "Rating", rating);
        fact(&top, "Favorites", &thousands(l.favorites.max(0) as usize));
        let score = fact(&top, "Score", &format!("{:+}", l.up + l.down));
        for (value, name, text) in [(1, "up", "Upvote"), (-1, "down", "Downvote")] {
            let on = l.vote == value;
            let v = gtk::ToggleButton::builder().active(on).build();
            v.add_css_class("flat");
            v.add_css_class("accent-toggle");
            let tip = if on {
                "Remove vote".into()
            } else {
                text.to_owned()
            };
            set_icon(&v, name, &tip);
            let (s, weak) = (self.clone(), Rc::downgrade(b));
            let (next, old) = (if on { 0 } else { value }, l.vote);
            v.connect_clicked(move |v| {
                v.set_sensitive(false);
                if let Some(b) = weak.upgrade() {
                    s.vote_online(&b, id, old, next);
                }
            });
            score.append(&v);
        }
        let buttons = hbox(8);
        buttons.set_homogeneous(true);
        let state = self.online_state(l);
        let waiting = state == "In stash" || state == "Queued";
        let save = button(if waiting { state } else { "Download" });
        save.set_sensitive(!waiting);
        let (s, row) = (self.clone(), l.clone());
        save.connect_clicked(move |v| {
            v.set_sensitive(false);
            s.save_posts(vec![row.clone()], None);
        });
        buttons.append(&save);
        let comments = button("Comments");
        let target = side.next_sibling().map(|w| w.downgrade());
        comments.connect_clicked(move |_| {
            if let Some(talk) = target.as_ref().and_then(|t| t.upgrade())
                && let Some(head) = talk.first_child().and_downcast::<gtk::ToggleButton>()
            {
                head.set_active(true);
                head.grab_focus();
            }
        });
        buttons.append(&comments);
        top.append(&buttons);

        for group in search::GROUPS {
            let Some(names) = l.post.tags().get(group).filter(|n| !n.is_empty()) else {
                continue;
            };
            let wrap = adw::WrapBox::builder()
                .child_spacing(5)
                .line_spacing(5)
                .css_classes(["tag-wrap"])
                .build();
            for name in names {
                let chip = hbox(0);
                search::chip_class(&chip, group);
                let find = gtk::Button::builder()
                    .child(&search::chip_label(name))
                    .tooltip_text(format!("Search e621 for {name}"))
                    .css_classes(["flat"])
                    .build();
                let (s, name) = (self.clone(), name.clone());
                find.connect_clicked(move |_| s.search_online(&name));
                chip.append(&find);
                wrap.append(&chip);
            }
            let title = group[..1].to_uppercase() + &group[1..];
            fold(side, &title, names.len(), &wrap);
        }
        if !l.description.trim().is_empty() {
            let text = label(&plain(&l.description), &["inspector-body"]);
            text.set_wrap(true);
            text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
            text.set_selectable(true);
            fold(side, "Description", 0, &text);
        }
    }
    fn vote_online(&self, b: &Rc<Browser>, id: i64, old: i64, next: i64) {
        self.ask_online(
            b,
            move |c: Online| async move { c.vote(id, next).await },
            move |s, b| {
                s.change_post(b, id, |l| {
                    l.up += (next == 1) as i64 - (old == 1) as i64;
                    l.down -= (next == -1) as i64 - (old == -1) as i64;
                    l.vote = next;
                });
            },
        );
    }
    fn favorite_online(&self, b: &Rc<Browser>, id: i64, on: bool) {
        self.ask_online(
            b,
            move |c: Online| async move { c.favorite(id, on).await },
            move |s, b| {
                s.change_post(b, id, |l| {
                    l.favorited = on;
                    l.favorites += if on { 1 } else { -1 };
                });
                let (root, account) = (s.root.borrow().clone(), b.account.clone());
                if let Some(root) = root {
                    glib::spawn_future_local(engine::with(root, async move |db| {
                        db.mark_favorite(&account, id, on).await
                    }));
                }
            },
        );
    }
    pub fn view_stashed_post(&self, id: i64) {
        if self.remote_account().is_none() {
            self.go(Page::Online(Feed::Browse));
            return;
        }
        self.search_online(&format!("id:{id}"));
        if let Some(b) = self.browser() {
            b.requested_post.set(Some(id));
        }
    }
    fn search_online(&self, tag: &str) {
        self.close_post();
        self.go(Page::Online(Feed::Browse));
        if let Some(b) = self.browser() {
            self.close_pool(&b);
            b.query.replace(tag.into());
            self.get::<gtk::SearchEntry>("online_search").set_text(tag);
            self.online_more(&b, true);
        }
    }
    pub fn find_pool(&self, id: i64) {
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
        let body = vbox(8);
        body.add_css_class("inspector-body");
        fold(talk, "Comments", 0, &body);
        let talk = &body;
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
                        let data = c.media(&url, PLAY_LIMIT, true).await?;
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
            let Some(d) = open.as_mut().filter(|d| d.id == id && d.play == play) else {
                return;
            };
            match file {
                Ok(file) => {
                    s.stop_picture(&d.picture);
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
                self.get::<gtk::SearchEntry>("online_search").grab_focus();
            }
            gdk::Key::r if control => self.online_more(&b, true),
            gdk::Key::F5 => self.online_more(&b, true),
            // These act on the library selection, which is not visible here.
            gdk::Key::c | gdk::Key::d if control => return Some(false),
            _ if typing || control || !open => return None,
            gdk::Key::Escape => self.close_post(),
            gdk::Key::Left | gdk::Key::a | gdk::Key::A => self.step_post(-1),
            gdk::Key::Right | gdk::Key::d | gdk::Key::D => self.step_post(1),
            gdk::Key::w | gdk::Key::W | gdk::Key::s | gdk::Key::S => {
                let delta = if matches!(key, gdk::Key::w | gdk::Key::W) {
                    5
                } else {
                    -5
                };
                let volume = {
                    let c = self.settings.borrow();
                    let current = if c.muted { 0u32 } else { c.volume };
                    current.saturating_add_signed(delta).min(100)
                };
                if let Some(player) = b.open.borrow().as_ref().and_then(|d| d.player.as_ref()) {
                    player.set_volume(volume);
                }
                self.configure(|c| {
                    c.volume = volume;
                    c.muted = false;
                });
                self.notice(&format!("Volume {volume}%"));
            }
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

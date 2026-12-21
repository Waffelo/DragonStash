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
/// Pools without an order are listed by their last change. e621 cannot sort
/// them any other way that fits, so the rest rank pools by their posts.
const ORDERS: [(&str, &str); 7] = [
    ("Newest first", ""),
    ("Highest score", "order:score"),
    ("Most favorites", "order:favcount"),
    ("Random", "order:random"),
    ("Popular · 24 hours", "age:<1d order:score"),
    ("Popular · 2 weeks", "age:<14d order:score"),
    ("Hot", "order:hot"),
];
const POPULAR: u32 = 4;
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

struct PoolTile {
    pool: Pool,
    cover: Option<Listing>,
}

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
    tile_size: gtk::Adjustment,
    stack: gtk::Stack,
    store: gio::ListStore,
    scroll: gtk::ScrolledWindow,
    status: RefCell<String>,
    message: gtk::Label,
    mascot: gtk::Image,
    action: gtk::Button,
    pools: gio::ListStore,
    pool_grid: gtk::GridView,
    pool_size: gtk::Adjustment,
    pool_scroll: gtk::ScrolledWindow,
    pool_return: Cell<Option<(u32, bool, u32)>>,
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
    controls: Option<viewer::Transport>,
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
    fn loading_text(&self) -> &'static str {
        match self.feed {
            Feed::Pools if self.pool.borrow().is_some() => "Loading posts in this pool…",
            Feed::Pools => "Finding pools on e621…",
            Feed::Favorites => "Loading your e621 favorites…",
            Feed::Browse if !self.query.borrow().is_empty() => "Searching e621…",
            Feed::Browse => match self.order.selected() {
                POPULAR => "Loading popular posts from the last 24 hours…",
                5 => "Loading popular posts from the last 2 weeks…",
                _ => "Loading posts from e621…",
            },
        }
    }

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
            if !d.play.is_sensitive() {
                return "Loading media…".into();
            }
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
            if let Some((page, end, at)) = b.pool_return.take() {
                b.serial.set(b.serial.get() + 1);
                b.busy.set(false);
                b.page.set(page);
                b.end.set(end);
                b.store.remove_all();
                b.title.set_label(&b.name());
                self.show_pool_grid(&b);
                b.pool_grid.scroll_to(at, gtk::ListScrollFlags::FOCUS, None);
                self.chrome();
            } else {
                self.online_more(&b, true);
            }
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
                s.submit_online(&b, e.text().trim());
            }
        });
    }
    fn submit_online(&self, b: &Rc<Browser>, query: &str) {
        self.close_pool(b);
        let previous = b.query.replace(query.to_owned());
        if b.feed == Feed::Pools {
            // Only the plain pool list can be searched by name.
            b.order.set_sensitive(query.is_empty());
            b.order.set_tooltip_text(Some(if query.is_empty() {
                "Sort order"
            } else {
                "Name searches show the newest pools first"
            }));
        }
        // A new search should find older posts too, particularly direct ID lookups.
        if b.feed != Feed::Favorites && previous != query {
            let current = b.order.selected();
            let next = if query.is_empty() {
                POPULAR
            } else if current >= POPULAR || b.feed == Feed::Pools {
                0
            } else {
                current
            };
            if next != current {
                b.order.set_selected(next); // The order handler starts the request.
                return;
            }
        }
        self.online_more(b, true);
    }
    pub fn online_grid_visible(&self) -> bool {
        self.browser().is_some_and(|b| {
            !b.grid.has_css_class("rows") || (b.feed == Feed::Pools && b.pool.borrow().is_none())
        })
    }

    pub fn resize_online(&self) {
        if let Some(b) = self.browser() {
            b.tile_size.set_value(self.settings.borrow().tile as f64);
            self.fit_grid(&b.grid, &b.scroll);
            self.resize_browser_grid(&b, true);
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
        head.append(&sort);
        let names = ORDERS.map(|(name, _)| name);
        let order = gtk::DropDown::from_strings(match feed {
            Feed::Favorites => &names[..POPULAR as usize],
            Feed::Browse | Feed::Pools => &names,
        });
        if feed != Feed::Favorites {
            order.set_selected(POPULAR);
        }
        order.set_width_request(130);
        order.set_valign(gtk::Align::Center);
        order.set_tooltip_text(Some("Sort order"));
        order.update_property(&[gtk::accessible::Property::Label("Sort order")]);
        if feed == Feed::Pools {
            // An open pool keeps its reading order.
            for control in [sort.upcast_ref::<gtk::Widget>(), order.upcast_ref()] {
                save_pool
                    .bind_property("visible", control, "visible")
                    .sync_create()
                    .invert_boolean()
                    .build();
            }
        }
        head.append(&order);
        root.append(&head);

        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let tile_size =
            gtk::Adjustment::new(self.settings.borrow().tile as f64, 1., 2048., 1., 1., 0.);
        let grid = gtk::GridView::builder()
            .model(&gtk::SingleSelection::new(Some(store.clone())))
            .factory(&self.online_factory(Some(&tile_size), false))
            .min_columns(1)
            .max_columns(8)
            .single_click_activate(false)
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
        let pools = gio::ListStore::new::<glib::BoxedAnyObject>();
        let pool_size = gtk::Adjustment::new(tile_size.value(), 1., 2048., 1., 1., 0.);
        let pool_grid = gtk::GridView::builder()
            .model(&gtk::SingleSelection::new(Some(pools.clone())))
            .factory(&self.online_factory(Some(&pool_size), true))
            .min_columns(1)
            .max_columns(8)
            .single_click_activate(false)
            .tab_behavior(gtk::ListTabBehavior::Item)
            .build();
        pool_grid.update_property(&[gtk::accessible::Property::Label("Pools on e621")]);
        let pool_scroll = gtk::ScrolledWindow::builder()
            .child(&pool_grid)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .build();
        let detail = hbox(0);
        let stack = gtk::Stack::new();
        stack.set_vexpand(true);
        stack.set_hhomogeneous(false);
        stack.add_named(&scroll, Some("posts"));
        stack.add_named(&empty, Some("message"));
        stack.add_named(&pool_scroll, Some("pools"));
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
            tile_size,
            stack,
            store,
            scroll,
            status: Default::default(),
            message,
            mascot,
            action: action.clone(),
            pools,
            pool_grid,
            pool_size,
            pool_scroll,
            pool_return: Cell::new(None),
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
            } else {
                b.grid.remove_css_class("rows");
            }
            s.fit_grid(&b.grid, &b.scroll);
            b.grid.set_factory(Some(
                &s.online_factory((!list).then_some(&b.tile_size), false),
            ));
            s.chrome();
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
        b.pool_grid.connect_activate(move |_, at| {
            let Some(b) = weak.upgrade() else { return };
            let Some(item) = b.pools.item(at).and_downcast::<glib::BoxedAnyObject>() else {
                return;
            };
            b.pool_return.set(Some((b.page.get(), b.end.get(), at)));
            s.open_pool(&b, item.borrow::<PoolTile>().pool.clone());
        });
        for pools in [false, true] {
            let scroll = if pools { &b.pool_scroll } else { &b.scroll };
            let (s, weak) = (self.clone(), Rc::downgrade(&b));
            scroll.hadjustment().connect_changed(move |_| {
                if let Some(b) = weak.upgrade() {
                    s.resize_browser_grid(&b, pools);
                }
            });
            let adj = scroll.vadjustment();
            for signal in ["value-changed", "changed"] {
                let (s, weak) = (self.clone(), Rc::downgrade(&b));
                adj.connect_local(signal, false, move |_| {
                    if let Some(b) = weak.upgrade() {
                        s.resize_browser_grid(&b, pools);
                        let pane = if pools { &b.pool_scroll } else { &b.scroll };
                        let a = pane.vadjustment();
                        let near = a.value() + a.page_size() * 2. > a.upper();
                        let store = if pools { &b.pools } else { &b.store };
                        if near
                            && store.n_items() > 0
                            && pane.is_mapped()
                            && pools == (b.feed == Feed::Pools && b.pool.borrow().is_none())
                        {
                            s.online_more(&b, false);
                        }
                    }
                    None
                });
            }
        }
        b
    }
    fn resize_browser_grid(&self, b: &Browser, pools: bool) {
        if pools {
            self.fit_grid(&b.pool_grid, &b.pool_scroll);
            // GridView spreads spare horizontal space across the columns.
            let width = b.pool_scroll.width() - 14;
            if width > 0 {
                let edge = width / b.pool_grid.max_columns() as i32 - self.settings.borrow().gap;
                b.pool_size.set_value(edge as f64);
            }
        } else {
            self.fit_grid(&b.grid, &b.scroll);
        }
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
            if b.pool.borrow().is_none() {
                b.pool_return.take();
                b.pools.remove_all();
            }
            b.count.set_label("");
            b.title.set_label(&b.name());
            b.save_pool.set_visible(b.pool.borrow().is_some());
            self.chrome();
            self.online_message(b, b.loading_text(), "", Pose::Searching);
        }
        if b.busy.get() || b.end.get() {
            return;
        }
        b.busy.set(true);
        b.set_status(if fresh {
            b.loading_text()
        } else {
            "Loading more…"
        });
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
                let order = ORDERS[b.order.selected() as usize].1;
                text = format!("{text} {order}").trim().to_owned();
            }
            let client = s.online().await;
            let feed = b.feed;
            let result = match client {
                Err(e) => Err(e),
                Ok(c) if listing_pools => {
                    let order = ORDERS[b.order.selected() as usize].1;
                    let hide = s.site.blacklist.borrow().clone();
                    engine::net(async move {
                        if !order.is_empty() {
                            return c.ranked_pools(order, page, &hide).await;
                        }
                        let pools = c.pools(&text, page).await?;
                        // One batch per page, prioritizing the first post of each pool.
                        let mut ids = Vec::new();
                        for index in 0..3 {
                            for p in &pools {
                                if ids.len() < PAGE
                                    && let Some(&id) = p.post_ids.get(index)
                                    && !ids.contains(&id)
                                {
                                    ids.push(id);
                                }
                            }
                        }
                        let covers = c.exact(&ids).await.unwrap_or_default();
                        Ok((covers, pools))
                    })
                    .await
                }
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
        if b.feed == Feed::Pools && b.pool.borrow().is_none() {
            let hide = self.site.blacklist.borrow();
            let covers: HashMap<_, _> = rows
                .into_iter()
                .filter(|l| {
                    !hide.hides(l)
                        && l.post.available()
                        && (l.preview.is_some() || l.sample.is_some())
                })
                .map(|l| (l.post.id(), l))
                .collect();
            drop(hide);
            let mut known: HashSet<i64> = (0..b.pools.n_items())
                .filter_map(|i| b.pools.item(i).and_downcast::<glib::BoxedAnyObject>())
                .map(|o| o.borrow::<PoolTile>().pool.id)
                .collect();
            let tiles: Vec<_> = pools
                .into_iter()
                .filter(|pool| known.insert(pool.id))
                .map(|pool| {
                    let cover = pool.post_ids.iter().find_map(|id| covers.get(id)).cloned();
                    glib::BoxedAnyObject::new(PoolTile { pool, cover })
                })
                .collect();
            b.pools.extend_from_slice(&tiles);
            if tiles.is_empty() && !end && !b.page.get().is_multiple_of(5) {
                // Popular posts often share pools already shown, so look further.
                self.online_more(b, false);
            } else if b.pools.n_items() == 0 {
                self.online_message(b, "No pools found", "", Pose::Waiting);
            } else {
                self.show_pool_grid(b);
            }
            return;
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
        b.count.set_label(&format!(
            "{} post{}",
            thousands(n),
            if n == 1 { "" } else { "s" }
        ));
        b.set_status(hidden.trim_start_matches([' ', '·']));
        self.show_status();
        if b.open.borrow().is_some() {
            return;
        }
        if n > 0 {
            b.stack.set_visible_child_name("posts");
        } else if !end && b.page.get() < 5 {
            // A page can be hidden completely, so look a little further.
            self.online_more(b, false);
        } else {
            self.online_message(b, &format!("Nothing found{hidden}"), "", Pose::Waiting);
        }
    }

    fn online_factory(
        &self,
        size: Option<&gtk::Adjustment>,
        pools: bool,
    ) -> gtk::SignalListItemFactory {
        let list = size.is_none();
        let size = size.cloned();
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            let frame = gtk::Overlay::new();
            if let Some(size) = &size {
                // Keep the loaded pictures bound while dragging the footer slider.
                for property in ["width-request", "height-request"] {
                    size.bind_property("value", &frame, property)
                        .sync_create()
                        .build();
                }
            } else {
                frame.set_size_request(44, 44);
            }
            frame.set_overflow(gtk::Overflow::Hidden);
            let picture = gtk::Picture::new();
            picture.set_content_fit(gtk::ContentFit::Cover);
            frame.add_overlay(&picture);
            let li = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let check = icon("check");
            check.add_css_class("check");
            check.set_halign(gtk::Align::Start);
            check.set_valign(gtk::Align::Start);
            check.set_can_target(false);
            if pools {
                let fallback = icon("list");
                fallback.set_pixel_size(32);
                fallback.set_halign(gtk::Align::Center);
                fallback.set_valign(gtk::Align::Center);
                fallback.set_margin_bottom(42);
                fallback.add_css_class("subtle");
                frame.add_overlay(&fallback);
                frame.add_overlay(&check);
                let caption = vbox(2);
                caption.add_css_class("pool-caption");
                caption.set_valign(gtk::Align::End);
                let name = label("", &["heading"]);
                name.set_wrap(true);
                name.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                name.set_lines(2);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                caption.append(&name);
                let info = label("", &["pool-info"]);
                info.set_ellipsize(gtk::pango::EllipsizeMode::End);
                caption.append(&info);
                frame.add_overlay(&caption);
                li.set_child(Some(&frame));
                return;
            }
            let badge = label("", &["duration"]);
            badge.set_halign(gtk::Align::End);
            badge.set_valign(gtk::Align::End);
            frame.add_overlay(&badge);
            let state = label("", &["duration"]);
            state.set_halign(gtk::Align::End);
            state.set_valign(gtk::Align::Start);
            frame.add_overlay(&state);
            frame.add_overlay(&check);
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
            let child = li.child().unwrap();
            let frame = if list {
                child.first_child().unwrap()
            } else {
                child.clone()
            };
            let picture: gtk::Picture = frame.first_child().and_downcast().unwrap();
            if pools {
                let tile = o.borrow::<PoolTile>();
                let p = &tile.pool;
                let caption = frame.last_child().unwrap();
                let title: gtk::Label = caption.first_child().and_downcast().unwrap();
                let info: gtk::Label = caption.last_child().and_downcast().unwrap();
                let n = p.post_ids.len();
                let mut facts = format!("{} post{}", thousands(n), if n == 1 { "" } else { "s" });
                if !p.category.is_empty() {
                    facts.push_str(&format!("   ·   {}", p.category));
                }
                title.set_label(&p.title());
                info.set_label(&facts);
                let tip = format!("{} — {facts}", p.title());
                frame.set_tooltip_text(Some(&tip));
                li.set_accessible_label(&tip);
                picture
                    .next_sibling()
                    .unwrap()
                    .set_visible(tile.cover.is_none());
                if let Some(l) = &tile.cover {
                    s.online_picture(stages(l), l.post.rating(), &picture, false, vec![]);
                }
                return;
            }
            let l = o.borrow::<Listing>();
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
    /// Free decoded pictures while e621 is not shown. Tiles keep their own, and
    /// previews and samples come back from disk. Without a disk cache they would
    /// have to be downloaded again, so they stay.
    pub fn free_online(&self) {
        if !self.settings.borrow().disk_cache {
            return;
        }
        self.site.textures.take();
        // Let the open post let go of its picture first.
        glib::timeout_add_local_once(Duration::from_secs(1), memory::trim);
    }
    /// Forget every stored picture from e621.
    pub fn clear_online(&self) {
        self.site.textures.take();
        gio::spawn_blocking(|| {
            let _ = std::fs::remove_dir_all(Self::online_dir());
        });
    }

    fn show_pool_grid(&self, b: &Rc<Browser>) {
        let n = b.pools.n_items() as usize;
        b.count.set_label(&format!(
            "{} pool{}",
            thousands(n),
            if n == 1 { "" } else { "s" }
        ));
        b.set_status("");
        b.stack.set_visible_child_name("pools");
        self.show_status();
        if !b.end.get() && b.page.get() == 1 && n < PAGE {
            self.online_more(b, false);
        }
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
                "{} posts are added to your stash and can be read in order under Saved pools.",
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
            if let Some(selection) = b.grid.model().and_downcast::<gtk::SingleSelection>()
                && selection.selected() != gtk::INVALID_LIST_POSITION
            {
                b.grid
                    .scroll_to(selection.selected(), gtk::ListScrollFlags::FOCUS, None);
            }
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
        if let Some(selection) = b.grid.model() {
            selection.select_item(at, true);
        }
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
        let controls = (kind == library::Kind::Video).then(|| {
            let controls = self.post_controls(&b);
            left.append(&controls.bar);
            controls
        });
        if kind != library::Kind::Image {
            let click = gtk::GestureClick::new();
            click.set_button(1);
            let s = self.clone();
            click.connect_released(move |_, _, _, _| s.play_post());
            picture.add_controller(click);
        }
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
            controls,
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
            self.get::<gtk::SearchEntry>("online_search").set_text(tag);
            self.submit_online(&b, tag);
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

    fn post_controls(&self, b: &Rc<Browser>) -> viewer::Transport {
        let controls = viewer::transport();
        let level = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0., 100., 5.);
        level.set_width_request(90);
        level.update_property(&[gtk::accessible::Property::Label("Volume")]);
        controls.bar.append(&level);
        let s = self.clone();
        controls.play.connect_clicked(move |_| s.play_post());
        let weak = Rc::downgrade(b);
        controls.timeline.connect_change_value(move |_, _, to| {
            if let Some(b) = weak.upgrade()
                && let Some(p) = b.open.borrow().as_ref().and_then(|d| d.player.as_ref())
            {
                p.seek(to);
            }
            glib::Propagation::Stop
        });
        controls.timeline.set_sensitive(false);
        viewer::show_time(&controls.timeline, &controls.time, 0., 0.);
        let s = self.clone();
        level.connect_change_value(move |_, _, value| {
            s.configure(|c| {
                c.volume = value.clamp(0., 100.) as u32;
                c.muted = false;
            });
            glib::Propagation::Stop
        });
        let s = self.clone();
        controls.mute.connect_clicked(move |_| s.toggle_post_mute());
        let settings = self.settings.borrow();
        let slider = level;
        let mute = controls.mute.clone();
        let update = move |volume: u32, muted: bool| {
            slider.set_value(if muted { 0. } else { volume as f64 });
            set_icon(
                &mute,
                if muted || volume == 0 {
                    "muted"
                } else {
                    "volume"
                },
                if muted { "Unmute (M)" } else { "Mute (M)" },
            );
        };
        update(settings.volume, settings.muted);
        let (weak, owner) = (Rc::downgrade(b), Rc::downgrade(&self.0));
        let bar = controls.bar.downgrade();
        let mut last = (settings.volume, settings.muted);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let (Some(b), Some(owner)) = (weak.upgrade(), owner.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            let open = b.open.borrow();
            let Some(d) = open.as_ref() else {
                return glib::ControlFlow::Break;
            };
            let Some(ui) = d
                .controls
                .as_ref()
                .filter(|ui| Some(&ui.bar) == bar.upgrade().as_ref())
            else {
                return glib::ControlFlow::Break;
            };
            let c = owner.settings.borrow();
            if last != (c.volume, c.muted) {
                last = (c.volume, c.muted);
                update(c.volume, c.muted);
                if let Some(p) = &d.player {
                    p.set_volume(if c.muted { 0 } else { c.volume });
                }
            }
            if let Some(p) = &d.player {
                let (at, length) = p.progress();
                ui.timeline.set_sensitive(length > 0.);
                viewer::show_time(&ui.timeline, &ui.time, at, length);
            }
            glib::ControlFlow::Continue
        });
        controls
    }

    fn toggle_post_mute(&self) {
        self.configure(|c| {
            c.muted = !c.muted;
            if !c.muted && c.volume == 0 {
                c.volume = 10;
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
                let playing = p.toggle();
                d.play.set_visible(!playing);
                if let Some(ui) = &d.controls {
                    if playing {
                        set_icon(&ui.play, "pause", "Pause (Space)");
                    } else {
                        set_icon(&ui.play, "play", "Play (Space)");
                    }
                }
                return;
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
        self.show_status();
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
                    if let Some(ui) = &d.controls {
                        set_icon(&ui.play, "pause", "Pause (Space)");
                    }
                }
                Err(e) => s.notice(&e),
            }
            drop(open);
            s.show_status();
        });
    }

    /// Keys while a page of e621 is shown. None leaves the key to the window.
    pub fn online_key(
        &self,
        key: gdk::Key,
        control: bool,
        shift: bool,
        typing: bool,
    ) -> Option<bool> {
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
            _ if typing || control => return None,
            _ if !open => {
                if shift {
                    return None;
                }
                let grid = match b.stack.visible_child_name().as_deref() {
                    Some("posts") => &b.grid,
                    Some("pools") => &b.pool_grid,
                    _ => return None,
                };
                let selection = grid.model().and_downcast::<gtk::SingleSelection>()?;
                let count = selection.n_items();
                if count == 0 {
                    return None;
                }
                let at = selection.selected().min(count - 1);
                let columns = grid.max_columns();
                let next = match key {
                    gdk::Key::w | gdk::Key::W if at >= columns => at - columns,
                    gdk::Key::s | gdk::Key::S if at / columns < (count - 1) / columns => {
                        (at + columns).min(count - 1)
                    }
                    gdk::Key::a | gdk::Key::A if !at.is_multiple_of(columns) => at - 1,
                    gdk::Key::d | gdk::Key::D
                        if !(at + 1).is_multiple_of(columns) && at + 1 < count =>
                    {
                        at + 1
                    }
                    gdk::Key::w
                    | gdk::Key::W
                    | gdk::Key::a
                    | gdk::Key::A
                    | gdk::Key::s
                    | gdk::Key::S
                    | gdk::Key::d
                    | gdk::Key::D => at,
                    gdk::Key::space | gdk::Key::Return | gdk::Key::KP_Enter => {
                        let window = self.get::<adw::ApplicationWindow>("window");
                        if !grid.has_focus()
                            && !gtk::prelude::GtkWindowExt::focus(&window)
                                .is_some_and(|w| w.is_ancestor(grid))
                        {
                            return None;
                        }
                        grid.emit_by_name::<()>("activate", &[&at]);
                        return Some(true);
                    }
                    _ => return None,
                };
                selection.set_selected(next);
                grid.scroll_to(next, gtk::ListScrollFlags::FOCUS, None);
            }
            gdk::Key::Escape => self.close_post(),
            gdk::Key::Left
            | gdk::Key::Right
            | gdk::Key::a
            | gdk::Key::A
            | gdk::Key::d
            | gdk::Key::D
                if shift =>
            {
                if let Some(p) = b.open.borrow().as_ref().and_then(|d| d.player.as_ref()) {
                    let back = matches!(key, gdk::Key::Left | gdk::Key::a | gdk::Key::A);
                    p.seek(p.progress().0 + if back { -5. } else { 5. });
                }
            }
            gdk::Key::m if b.open.borrow().as_ref()?.controls.is_some() => self.toggle_post_mute(),
            gdk::Key::Left | gdk::Key::a | gdk::Key::A => self.step_post(-1),
            gdk::Key::Right | gdk::Key::d | gdk::Key::D => self.step_post(1),
            gdk::Key::w
            | gdk::Key::W
            | gdk::Key::s
            | gdk::Key::S
            | gdk::Key::Up
            | gdk::Key::Down => {
                let delta = if matches!(key, gdk::Key::w | gdk::Key::W | gdk::Key::Up) {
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
    pub fn exercise_online_selection(&self) {
        let b = self.browser().unwrap();
        let selection = b
            .grid
            .model()
            .and_downcast::<gtk::SingleSelection>()
            .unwrap();
        assert!(!b.grid.is_single_click_activate());
        b.grid.grab_focus();
        let none = gdk::ModifierType::empty();
        for (key, at) in [
            (gdk::Key::d, 1),
            (gdk::Key::d, 1),
            (gdk::Key::w, 1),
            (gdk::Key::a, 0),
            (gdk::Key::s, 0),
        ] {
            assert!(self.key(key, none));
            assert_eq!(selection.selected(), at);
        }
        self.get::<gtk::SearchEntry>("online_search").grab_focus();
        assert!(!self.key(gdk::Key::d, none));
        assert_eq!(selection.selected(), 0);
        b.grid.grab_focus();
        assert!(self.key(gdk::Key::space, none));
        assert_eq!(b.open.borrow().as_ref().unwrap().at, 0);
        assert!(self.key(gdk::Key::d, none));
        assert_eq!(b.open.borrow().as_ref().unwrap().at, 1);
        assert!(self.key(gdk::Key::Escape, none));
        assert!(b.open.borrow().is_none());
        assert_eq!(selection.selected(), 1);
        assert!(self.key(gdk::Key::a, none));
    }
    #[cfg(test)]
    pub fn exercise_pool_grid(&self) {
        let b = self.browser().unwrap();
        let cover = |at| {
            let item = b
                .pools
                .item(at)
                .and_downcast::<glib::BoxedAnyObject>()
                .unwrap();
            item.borrow::<PoolTile>()
                .cover
                .as_ref()
                .map(|l| l.post.id())
        };
        assert_eq!(b.order.selected(), POPULAR);
        b.order.set_selected(0);
        crate::smoke::pump(4000, || !b.end.get());
        assert_eq!(cover(0), Some(2));
        assert_eq!(cover(1), Some(1));
        assert_eq!(cover(2), None);
        assert!(b.pool_grid.is_mapped());
        b.pool_grid.emit_by_name::<()>("activate", &[&0u32]);
        crate::smoke::pump(2000, || b.store.n_items() == 0);
        assert_eq!(row_at(&b.store, 0).unwrap().post.id(), 2);
        assert!(self.online_back());
        assert_eq!(b.stack.visible_child_name().as_deref(), Some("pools"));
        assert_eq!(b.pools.n_items(), 4);
        // Ranked by their posts, without repeating a pool.
        for at in [1, POPULAR, 6] {
            b.order.set_selected(at);
            crate::smoke::pump(4000, || !b.end.get());
            let ids: Vec<_> = (0..b.pools.n_items())
                .filter_map(|i| b.pools.item(i).and_downcast::<glib::BoxedAnyObject>())
                .map(|o| o.borrow::<PoolTile>().pool.id)
                .collect();
            assert_eq!(ids, [10, 7]);
            assert_eq!(cover(0), Some(1));
        }
        crate::smoke::shot(self, "pools-hot");
        b.pool_grid.emit_by_name::<()>("activate", &[&0u32]);
        assert!(!b.order.is_visible());
        crate::smoke::pump(2000, || b.store.n_items() == 0);
        assert!(self.online_back());
        assert!(b.order.is_visible());
        assert_eq!(b.order.selected(), 6);
        // A name search cannot be ranked.
        self.submit_online(&b, "moon");
        assert_eq!(b.order.selected(), 0);
        assert!(!b.order.is_sensitive());
        crate::smoke::pump(4000, || !b.end.get());
        assert_eq!(b.pools.n_items(), 4);
        self.submit_online(&b, "");
        assert!(b.order.is_sensitive());
        assert_eq!(b.order.selected(), POPULAR);
    }
    #[cfg(test)]
    pub fn exercise_post_controls(&self) {
        let browser = self.browser().unwrap();
        browser.order.set_selected(5);
        crate::smoke::pump(2000, || browser.store.n_items() == 0);
        self.open_post_at(0);
        let play = browser
            .open
            .borrow()
            .as_ref()
            .unwrap()
            .controls
            .as_ref()
            .unwrap()
            .play
            .clone();
        play.emit_clicked();
        crate::smoke::pump(4000, || {
            browser
                .open
                .borrow()
                .as_ref()
                .unwrap()
                .player
                .as_ref()
                .is_none_or(|p| p.progress().1 == 0.)
        });
        play.emit_clicked();
        let open = browser.open.borrow();
        let d = open.as_ref().unwrap();
        assert!(d.play.is_visible());
        let player = d.player.as_ref().unwrap();
        assert!(player.progress().1 > 0.);
        assert!(self.key(gdk::Key::A, gdk::ModifierType::SHIFT_MASK));
        assert_eq!(player.progress().0, 0.);
        assert!(self.key(gdk::Key::D, gdk::ModifierType::SHIFT_MASK));
        assert!(player.progress().0 > 0.9);
        player.seek(0.5);
        let muted = self.settings.borrow().muted;
        d.controls.as_ref().unwrap().mute.emit_clicked();
        assert_ne!(self.settings.borrow().muted, muted);
        d.controls.as_ref().unwrap().mute.emit_clicked();
    }

    #[cfg(test)]
    pub fn online_rows(&self) -> u32 {
        self.browser().map_or(0, |b| b.store.n_items())
    }
}

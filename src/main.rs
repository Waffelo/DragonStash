mod cache;
mod grid;
mod library;
mod media;
mod preferences;
mod scheduler;
mod search;
mod transfers;
mod viewer;
use adw::prelude::*;
use gtk::{gdk, gio, glib};
use library::Item;
use scheduler::{Pool, Response};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

#[derive(Clone)]
struct Explorer(Rc<State>);
impl std::ops::Deref for Explorer {
    type Target = State;
    fn deref(&self) -> &State {
        &self.0
    }
}
struct State {
    ui: gtk::Builder,
    root: RefCell<Option<PathBuf>>,
    pages: gio::ListStore,
    selection: gtk::SingleSelection,
    filtered: gtk::FilterListModel,
    search: search::Search,
    settings: RefCell<preferences::Settings>,
    pool: Pool,
    tiles: grid::Tiles,
}
fn item(o: &glib::Object) -> Item {
    o.downcast_ref::<glib::BoxedAnyObject>()
        .unwrap()
        .borrow::<Item>()
        .clone()
}
enum Event {
    Start,
    Page(Vec<Item>),
    Index(search::Index),
    Done(Option<String>),
}

impl Explorer {
    fn get<T: glib::object::IsA<glib::Object>>(&self, id: &str) -> T {
        self.ui.object(id).unwrap_or_else(|| panic!("Missing {id}"))
    }
    fn busy(&self, busy: bool) {
        self.get::<gtk::Button>("open").set_sensitive(!busy);
        for id in ["refresh", "import", "downloads"] {
            self.get::<gtk::Button>(id)
                .set_sensitive(!busy && self.root.borrow().is_some());
        }
    }
    fn load(&self, root: PathBuf, files: Vec<PathBuf>) {
        self.busy(true);
        self.get::<gtk::Label>("status").set_label("Reading stash…");
        let (tx, rx) = async_channel::bounded(3);
        let path = root.clone();
        std::thread::spawn(move || {
            let run = || -> anyhow::Result<()> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(2)
                    .build()?;
                let db = runtime.block_on(library::open(&path))?;
                let result = if files.is_empty() {
                    Ok(())
                } else {
                    runtime.block_on(db.import(files))
                };
                let mut all = Vec::new();
                let mut after = 0;
                loop {
                    let page = runtime.block_on(db.page(after, 256))?;
                    if after == 0 {
                        tx.send_blocking(Event::Start)?;
                    }
                    let Some(last) = page.last() else { break };
                    after = last.id;
                    all.extend_from_slice(&page);
                    tx.send_blocking(Event::Page(page))?;
                }
                tx.send_blocking(Event::Index(search::index(&all)))?;
                result
            };
            let _ = tx.send_blocking(Event::Done(run().err().map(|e| format!("{e:#}"))));
        });
        let s = self.clone();
        glib::spawn_future_local(async move {
            let (mut n, mut missing) = (0, 0);
            let status = s.get::<gtk::Label>("status");
            while let Ok(event) = rx.recv().await {
                match event {
                    Event::Start => {
                        s.pages.remove_all();
                        s.root.replace(Some(root.clone()));
                        s.get::<gtk::SearchEntry>("search").set_text("");
                        s.get::<gtk::ToggleButton>("all").set_active(true);
                        s.filter();
                    }
                    Event::Page(rows) => {
                        n += rows.len();
                        missing += rows.iter().filter(|r| r.missing).count();
                        let page = gio::ListStore::new::<glib::BoxedAnyObject>();
                        page.extend_from_slice(
                            &rows
                                .into_iter()
                                .map(glib::BoxedAnyObject::new)
                                .collect::<Vec<_>>(),
                        );
                        s.pages.append(&page);
                        status.set_label(&format!("Reading stash…  {n} files"));
                        glib::timeout_future(Duration::from_millis(1)).await;
                    }
                    Event::Index(index) => {
                        s.search.set_index(index);
                        s.get::<gtk::ToggleButton>("all")
                            .set_label(&format!("All files    {n}"));
                        s.get::<gtk::ToggleButton>("missing")
                            .set_label(&format!("Missing    {missing}"));
                        s.search
                            .inspect(s.selection.selected_item().as_ref().map(item).as_ref());
                    }
                    Event::Done(err) => {
                        status.set_label(
                            &err.unwrap_or_else(|| format!("{n} files    ·    {}", root.display())),
                        );
                        status.set_tooltip_text(Some(&status.text()));
                        break;
                    }
                }
            }
            s.busy(false);
            s.schedule();
        });
    }
    fn filter(&self) {
        self.reset_generation();
        let matches = search::predicate(&self.get::<gtk::SearchEntry>("search").text());
        let missing = self.get::<gtk::ToggleButton>("missing").is_active();
        self.filtered
            .set_filter(Some(&gtk::CustomFilter::new(move |obj| {
                let row = obj
                    .downcast_ref::<glib::BoxedAnyObject>()
                    .unwrap()
                    .borrow::<Item>();
                (!missing || row.missing) && matches(&row)
            })));
        self.visibility();
        self.schedule();
    }
    fn visibility(&self) {
        let stack = self.get::<gtk::Stack>("stack");
        if self.filtered.n_items() > 0 {
            stack.set_visible_child(&self.get::<gtk::ScrolledWindow>("gallery"));
        } else {
            let empty = self.get::<gtk::Label>("empty");
            if self.root.borrow().is_some() {
                empty.set_label(if self.pages.n_items() == 0 {
                    "Import images to start your library"
                } else {
                    "No matching files"
                });
            }
            stack.set_visible_child(&empty);
        }
    }
    fn connect(&self) {
        self.install_grid();
        let s = self.clone();
        self.get::<gtk::Button>("downloads")
            .connect_clicked(move |_| transfers::show(s.clone()));
        let s = self.clone();
        self.filtered
            .connect_items_changed(move |_, _, _, _| s.visibility());
        let s = self.clone();
        self.selection
            .connect_selected_item_notify(move |_| s.inspect());
        let s = self.clone();
        self.get::<gtk::Button>("settings")
            .connect_clicked(move |_| {
                let a = s.clone();
                let b = s.clone();
                preferences::show(
                    &s.get("window"),
                    s.settings.borrow().clone(),
                    s.pool.usage(),
                    move |settings| {
                        a.pool.configure(&settings);
                        a.settings.replace(settings);
                        a.stop_hover();
                        a.schedule();
                    },
                    move |rebuild| b.pool.clear(rebuild),
                );
            });
        let s = self.clone();
        self.get::<adw::ApplicationWindow>("window")
            .connect_close_request(move |_| {
                s.stop_hover();
                s.pool.stop();
                glib::Propagation::Proceed
            });
        let window = self.get::<adw::ApplicationWindow>("window");
        for (id, panel) in [("nav_toggle", "nav"), ("details_toggle", "inspector")] {
            self.get::<gtk::ToggleButton>(id)
                .bind_property("active", &self.get::<gtk::Box>(panel), "visible")
                .sync_create()
                .build();
        }
        let s = self.clone();
        self.get::<gtk::SearchEntry>("search")
            .connect_search_changed(move |_| s.filter());
        let s = self.clone();
        self.get::<gtk::ToggleButton>("missing")
            .connect_toggled(move |_| s.filter());
        let s = self.clone();
        self.get::<gtk::Button>("refresh")
            .connect_clicked(move |_| {
                if let Some(root) = s.root.borrow().clone() {
                    s.load(root, vec![]);
                }
            });
        let s = self.clone();
        let parent = window.clone();
        self.get::<gtk::Button>("open").connect_clicked(move |_| {
            let s = s.clone();
            gtk::FileDialog::builder()
                .title("Choose or create a stash folder")
                .build()
                .select_folder(Some(&parent), gio::Cancellable::NONE, move |res| {
                    if let Some(root) = res.ok().and_then(|f| f.path()) {
                        s.load(root, vec![]);
                    }
                });
        });
        let s = self.clone();
        self.get::<gtk::Button>("import").connect_clicked(move |_| {
            let s = s.clone();
            let images = gtk::FileFilter::new();
            images.add_pixbuf_formats();
            images.add_mime_type("video/*");
            images.set_name(Some("Images and videos"));
            let filters = gio::ListStore::new::<gtk::FileFilter>();
            filters.append(&images);
            gtk::FileDialog::builder()
                .title("Import images")
                .filters(&filters)
                .build()
                .open_multiple(Some(&window), gio::Cancellable::NONE, move |res| {
                    if let (Ok(files), Some(root)) = (res, s.root.borrow().clone()) {
                        s.load(
                            root,
                            files
                                .iter::<gio::File>()
                                .filter_map(|f| f.ok()?.path())
                                .collect(),
                        );
                    }
                });
        });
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
        }
    });
    app.run_with_args(&["dragonstash"])
}

fn show(app: Option<&adw::Application>) -> Explorer {
    adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceDark);
    let css = gtk::CssProvider::new();
    css.load_from_string(include_str!("../data/style.css"));
    gtk::style_context_add_provider_for_display(
        &gdk::Display::default().unwrap(),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let ui = gtk::Builder::from_string(include_str!(concat!(env!("OUT_DIR"), "/explorer.ui")));
    let pages = gio::ListStore::new::<gio::ListStore>();
    let model = gtk::FlattenListModel::new(Some(pages.clone()));
    let filtered = gtk::FilterListModel::new(Some(model), None::<gtk::Filter>);
    let selection = gtk::SingleSelection::new(Some(filtered.clone()));
    let search = search::install(
        &ui.object("search").unwrap(),
        &ui.object("tag_box").unwrap(),
    );
    let cache_dir = glib::user_cache_dir().join("dragonstash/thumbnails-v2");
    let (pool, rx) = Pool::start(cache_dir);
    let explorer = Explorer(Rc::new(State {
        ui,
        root: Default::default(),
        pages,
        filtered,
        selection,
        search,
        settings: Default::default(),
        pool,
        tiles: Default::default(),
    }));
    let s = explorer.clone();
    glib::spawn_future_local(async move {
        let mut count = 0;
        while let Ok(event) = rx.recv().await {
            match event {
                Response::Loaded(settings) => {
                    s.settings.replace(settings);
                    s.get::<gtk::Button>("settings").set_sensitive(true);
                }
                Response::Ready {
                    tickets,
                    job,
                    result,
                } => s.present(&tickets, job, result),
                Response::Cleared(result, rebuild) => {
                    s.get::<gtk::Label>("status").set_label(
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
    explorer.connect();
    window.present();
    explorer
}

#[test]
#[ignore = "requires a graphical desktop"]
fn explorer_smoke() {
    adw::init().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("stash");
    let input = dir.path().join("input");
    assert!(
        std::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tools/fixtures.py"))
            .arg(&input)
            .args(["--count", "300"])
            .status()
            .unwrap()
            .success()
    );
    let mut files: Vec<_> = (0..300)
        .map(|i| input.join(format!("Summit {i:04}.png")))
        .collect();
    std::fs::write(
        input.join("Summit 0002.json"),
        r#"{"tags":{"general":["moon","sky"]}}"#,
    )
    .unwrap();
    let s = show(None);
    let window = s.get::<adw::ApplicationWindow>("window");
    let wait = || {
        let ctx = glib::MainContext::default();
        let mut start = std::time::Instant::now();
        let limit = start;
        while !s.get::<gtk::Button>("open").is_sensitive() || start.elapsed().as_millis() < 500 {
            if !s.get::<gtk::Button>("open").is_sensitive() {
                start = std::time::Instant::now();
            }
            assert!(limit.elapsed().as_secs() < 20);
            ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    files.push(files[0].clone());
    s.load(root.clone(), files);
    wait();
    assert_eq!(s.filtered.n_items(), 300);
    assert!(s.get::<gtk::Picture>("preview").paintable().is_some());
    let grid = s.get::<gtk::GridView>("grid");
    assert!(
        s.tiles
            .bound
            .borrow()
            .values()
            .any(|b| b.picture.width() > 0 && b.picture.width() < 220 && b.quality >= 256)
    );
    s.selection.set_selected(2);
    assert_eq!(s.get::<gtk::Label>("filename").text(), "Summit 0002.png");
    if let Some(path) = std::env::var_os("DRAGONSTASH_SCREENSHOT") {
        wait();
        let shot = gtk::Snapshot::new();
        gtk::WidgetPaintable::new(Some(&window)).snapshot(
            &shot,
            window.width() as f64,
            window.height() as f64,
        );
        window
            .renderer()
            .unwrap()
            .render_texture(shot.to_node().unwrap(), None)
            .save_to_png(path)
            .unwrap();
    }
    assert!(s.tiles.bound.borrow().len() < 300);
    assert!(
        s.tiles
            .bound
            .borrow()
            .values()
            .filter(|b| b.quality > 0)
            .count()
            < 80
    );
    s.exercise_recycling();
    let adj = s.get::<gtk::ScrolledWindow>("gallery").vadjustment();
    for fraction in [0.8, 0.2, 0.9, 0.4, 0.] {
        adj.set_value(adj.upper() * fraction);
        for _ in 0..15 {
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    window.set_default_size(1024, 690);
    let entry = s.get::<gtk::SearchEntry>("search");
    entry.set_text("tag:moon -tag:sun");
    wait();
    assert_eq!(s.filtered.n_items(), 1);
    assert_eq!(s.get::<gtk::Label>("filename").text(), "Summit 0002.png");
    assert!(s.tiles.bound.borrow().values().all(|b| b.quality >= 256));
    entry.set_text("");
    wait();
    grid.emit_by_name::<()>("activate", &[&2u32]);
    wait();
    let viewer = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|w| w.downcast::<adw::Window>().ok())
        .find(|w| w.is_visible() && w.title().as_deref() == Some("DragonStash Viewer"))
        .unwrap();
    let controls = viewer.observe_controllers();
    let keys = controls
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|o| o.downcast::<gtk::EventControllerKey>().ok())
        .find(|c| c.propagation_phase() == gtk::PropagationPhase::Capture)
        .unwrap();
    for key in [
        gdk::Key::Right,
        gdk::Key::plus,
        gdk::Key::_0,
        gdk::Key::Escape,
    ] {
        assert!(
            keys.emit_by_name::<bool>("key-pressed", &[&key, &0u32, &gdk::ModifierType::empty()])
        );
    }
    wait();
    assert_eq!(s.selection.selected(), 3);
    assert!(!viewer.is_visible());
    std::fs::remove_file(root.join("Summit 0002.png")).unwrap();
    s.load(root, vec![]);
    wait();
    s.get::<gtk::ToggleButton>("missing").set_active(true);
    assert_eq!(s.get::<gtk::Label>("filename").text(), "Summit 0002.png");
    assert!(s.get::<gtk::Picture>("preview").paintable().is_none());
    let movies = dir.path().join("movies");
    let mut paths = Vec::new();
    for ext in ["gif", "webm"] {
        let path = input.join(format!("motion.{ext}"));
        assert!(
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
                .status()
                .unwrap()
                .success()
        );
        paths.push(path);
    }
    s.load(movies, paths);
    wait();
    wait();
    s.exercise_hover();
    let provider = dir.path().join("provider");
    assert!(
        std::process::Command::new("python3")
            .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tools/fixtures.py"))
            .arg(&provider)
            .args(["--provider", "--count", "3"])
            .status()
            .unwrap()
            .success()
    );
    transfers::smoke(s.clone(), provider);
    window.close();
}

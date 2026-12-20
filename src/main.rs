mod library;

use adw::prelude::*;
use gtk::{gdk, gdk_pixbuf::Pixbuf, gio, glib};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
};

struct Preview {
    bytes: glib::Bytes,
    width: i32,
    height: i32,
    stride: usize,
    alpha: bool,
}

fn decode(path: &Path) -> Option<Preview> {
    let p = Pixbuf::from_file_at_scale(path, 360, 360, true).ok()?;
    Some(Preview {
        bytes: p.read_pixel_bytes(),
        width: p.width(),
        height: p.height(),
        stride: p.rowstride() as usize,
        alpha: p.has_alpha(),
    })
}

struct Row {
    item: library::Item,
    texture: Option<gdk::MemoryTexture>,
}

#[derive(Clone)]
struct Explorer {
    ui: gtk::Builder,
    root: Rc<RefCell<Option<PathBuf>>>,
    rows: Rc<RefCell<Vec<Row>>>,
}

impl Explorer {
    fn get<T: glib::object::IsA<glib::Object>>(&self, id: &str) -> T {
        self.ui
            .object(id)
            .unwrap_or_else(|| panic!("Missing widget {id}"))
    }

    fn busy(&self, busy: bool) {
        self.get::<gtk::Button>("open").set_sensitive(!busy);
        for id in ["refresh", "import"] {
            self.get::<gtk::Button>(id)
                .set_sensitive(!busy && self.root.borrow().is_some());
        }
    }

    fn load(&self, root: PathBuf, files: Vec<PathBuf>) {
        self.busy(true);
        self.get::<gtk::Label>("status").set_label("Reading stash…");
        let (tx, rx) = async_channel::bounded(6);
        let path = root.clone();
        // One batch at a time. A bounded channel keeps decoded buffers under backpressure.
        std::thread::spawn(move || {
            let run = || -> anyhow::Result<()> {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(2)
                    .build()?;
                let db = runtime.block_on(library::open(&path))?;
                let result = runtime.block_on(db.import(files));
                let items = runtime.block_on(db.list())?;
                tx.send_blocking(Event::Start)?;
                for item in items {
                    let preview = if item.missing {
                        None
                    } else {
                        decode(&path.join(&item.path))
                    };
                    tx.send_blocking(Event::Tile(item, preview))?;
                }
                result
            };
            let _ = tx.send_blocking(Event::Done(run().err().map(|e| format!("{e:#}"))));
        });
        let this = self.clone();
        glib::spawn_future_local(async move {
            let status = this.get::<gtk::Label>("status");
            let grid = this.get::<gtk::FlowBox>("grid");
            status.set_label("Loading…");
            while let Ok(event) = rx.recv().await {
                match event {
                    Event::Start => {
                        grid.remove_all();
                        this.rows.borrow_mut().clear();
                        this.root.replace(Some(root.clone()));
                        this.get::<gtk::SearchEntry>("search").set_text("");
                        this.get::<gtk::ToggleButton>("all").set_active(true);
                        this.filter();
                    }
                    Event::Tile(item, p) => this.add(item, p),
                    Event::Done(err) => {
                        this.filter();
                        let count = this.rows.borrow().len();
                        status.set_label(&err.unwrap_or_else(|| {
                            format!("{count} files    ·    {}", root.display())
                        }));
                        status.set_tooltip_text(Some(&status.text()));
                        break;
                    }
                }
            }
            this.busy(false);
        });
    }

    fn add(&self, item: library::Item, preview: Option<Preview>) {
        let texture = preview.map(|p| {
            gdk::MemoryTexture::new(
                p.width,
                p.height,
                if p.alpha {
                    gdk::MemoryFormat::R8g8b8a8
                } else {
                    gdk::MemoryFormat::R8g8b8
                },
                &p.bytes,
                p.stride,
            )
        });
        let overlay = gtk::Overlay::new();
        overlay.set_tooltip_text(Some(&item.path.to_string_lossy()));
        if let Some(t) = &texture {
            let picture = gtk::Picture::for_paintable(t);
            picture.set_content_fit(gtk::ContentFit::Cover);
            overlay.add_overlay(&picture);
        } else {
            overlay.set_child(Some(&gtk::Label::new(Some(if item.missing {
                "Missing file"
            } else {
                "No preview"
            }))));
        }
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_halign(gtk::Align::Start);
        check.set_valign(gtk::Align::Start);
        check.add_css_class("check");
        overlay.add_overlay(&check);
        let frame = gtk::AspectFrame::new(0.5, 0.5, 1.0, false);
        frame.set_child(Some(&overlay));
        frame.set_size_request(172, 172);
        self.rows.borrow_mut().push(Row { item, texture });
        let grid = self.get::<gtk::FlowBox>("grid");
        grid.append(&frame);
        if self.rows.borrow().len() == 1 {
            self.get::<gtk::Stack>("stack")
                .set_visible_child(&self.get::<gtk::ScrolledWindow>("gallery"));
            grid.select_child(&grid.child_at_index(0).unwrap());
        }
    }

    fn inspect(&self) {
        let grid = self.get::<gtk::FlowBox>("grid");
        let rows = self.rows.borrow();
        let row = grid
            .selected_children()
            .first()
            .and_then(|c| rows.get(c.index() as usize));
        self.get::<gtk::Picture>("preview")
            .set_paintable(row.and_then(|r| r.texture.as_ref()));
        let name = self.get::<gtk::Label>("filename");
        let info = self.get::<gtk::Label>("metadata");
        if let Some(r) = row {
            name.set_label(&r.item.path.to_string_lossy());
            info.set_label(&format!(
                "Library ID   #{}\n\n{}",
                r.item.id,
                if r.item.missing {
                    "Missing file"
                } else if r.texture.is_some() {
                    "Available locally"
                } else {
                    "Preview unavailable"
                }
            ));
        } else {
            name.set_label("Select a file");
            info.set_label("");
        }
    }

    fn filter(&self) {
        let rows = self.rows.borrow();
        let missing = self.get::<gtk::ToggleButton>("missing");
        let n = rows.iter().filter(|r| r.item.missing).count();
        missing.set_label(&format!("Missing    {n}"));
        self.get::<gtk::ToggleButton>("all")
            .set_label(&format!("All files    {}", rows.len()));
        let query = self.get::<gtk::SearchEntry>("search").text().to_lowercase();
        let only_missing = missing.is_active();
        let grid = self.get::<gtk::FlowBox>("grid");
        let mut first = None;
        for (i, r) in rows.iter().enumerate() {
            let show = (!only_missing || r.item.missing)
                && r.item
                    .path
                    .to_string_lossy()
                    .to_lowercase()
                    .contains(&query);
            let tile = grid.child_at_index(i as i32).unwrap();
            tile.set_visible(show);
            if show && first.is_none() {
                first = Some(tile);
            }
        }
        let stack = self.get::<gtk::Stack>("stack");
        if let Some(tile) = first {
            stack.set_visible_child(&self.get::<gtk::ScrolledWindow>("gallery"));
            if !grid.selected_children().iter().any(|c| c.is_visible()) {
                grid.select_child(&tile);
            }
        } else {
            grid.unselect_all();
            let empty = self.get::<gtk::Label>("empty");
            if self.root.borrow().is_some() {
                empty.set_label(if rows.is_empty() {
                    "Import images to start your library"
                } else {
                    "No matching files"
                });
            }
            stack.set_visible_child(&empty);
        }
        self.inspect();
    }

    fn connect(&self) {
        let window = self.get::<adw::ApplicationWindow>("window");
        for (id, panel) in [("nav_toggle", "nav"), ("details_toggle", "inspector")] {
            self.get::<gtk::ToggleButton>(id)
                .bind_property("active", &self.get::<gtk::Box>(panel), "visible")
                .sync_create()
                .build();
        }
        let s = self.clone();
        self.get::<gtk::FlowBox>("grid")
            .connect_selected_children_changed(move |_| s.inspect());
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
            images.set_name(Some("Images"));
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
enum Event {
    Start,
    Tile(library::Item, Option<Preview>),
    Done(Option<String>),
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
    let explorer = Explorer {
        ui,
        root: Default::default(),
        rows: Default::default(),
    };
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
            .status()
            .unwrap()
            .success()
    );
    let mut files: Vec<_> = (0..24)
        .map(|i| input.join(format!("Summit {i:04}.png")))
        .collect();
    let s = show(None);
    let window = s.get::<adw::ApplicationWindow>("window");
    let wait = || {
        let ctx = glib::MainContext::default();
        let start = std::time::Instant::now();
        while !s.get::<gtk::Button>("open").is_sensitive() || start.elapsed().as_millis() < 500 {
            assert!(start.elapsed().as_secs() < 10);
            ctx.iteration(false);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    files.push(files[0].clone());
    s.load(root.clone(), files);
    wait();
    assert_eq!(s.rows.borrow().len(), 24);
    assert!(s.get::<gtk::Picture>("preview").paintable().is_some());
    let grid = s.get::<gtk::FlowBox>("grid");
    assert!(grid.child_at_index(0).unwrap().width() < 220);
    grid.select_child(&grid.child_at_index(2).unwrap());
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
    std::fs::remove_file(root.join("Summit 0002.png")).unwrap();
    s.load(root, vec![]);
    wait();
    s.get::<gtk::ToggleButton>("missing").set_active(true);
    assert_eq!(s.get::<gtk::Label>("filename").text(), "Summit 0002.png");
    assert!(s.get::<gtk::Picture>("preview").paintable().is_none());
    window.close();
}

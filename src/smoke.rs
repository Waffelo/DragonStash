//! Drives the real window through every page. Needs a graphical desktop.
use super::*;
use std::{path::Path, process::Command, time::Instant};

/// Save the window when DRAGONSTASH_SCREENSHOTS names a folder.
pub fn shot(s: &Explorer, name: &str) {
    audit(s, name);
    snapshot(&s.get::<adw::ApplicationWindow>("window"), name);
}

fn snapshot(window: &impl IsA<gtk::Widget>, name: &str) {
    let Some(dir) = std::env::var_os("DRAGONSTASH_SCREENSHOTS") else {
        return;
    };
    pump(400, || false);
    let picture = gtk::Snapshot::new();
    let (w, h) = (window.width() as f64, window.height() as f64);
    gtk::WidgetPaintable::new(Some(window)).snapshot(&picture, w, h);
    std::fs::create_dir_all(&dir).unwrap();
    window
        .native()
        .unwrap()
        .renderer()
        .unwrap()
        .render_texture(picture.to_node().unwrap(), None)
        .save_to_png(Path::new(&dir).join(format!("{name}.png")))
        .unwrap();
}
/// Controls on screen, without the parts they are built from.
fn controls(w: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
    if !w.is_mapped() {
        return;
    }
    let one = w.is::<gtk::Button>()
        || w.is::<gtk::MenuButton>()
        || w.is::<gtk::Editable>()
        || w.is::<gtk::TextView>()
        || w.is::<gtk::Switch>()
        || w.is::<gtk::CheckButton>()
        || w.is::<gtk::DropDown>()
        || w.is::<gtk::Scale>()
        || w.is::<gtk::GridView>()
        || w.is::<gtk::ListView>();
    // Window and dialog close buttons belong to the desktop and libadwaita.
    if w.is::<gtk::WindowControls>() || w.is::<gtk::Button>() && w.has_css_class("close") {
        return;
    }
    if one {
        return found.push(w.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        controls(&c, found);
        child = c.next_sibling();
    }
}
fn text_inside(w: &gtk::Widget) -> Option<String> {
    if let Some(l) = w.downcast_ref::<gtk::Label>() {
        return Some(l.text().to_string()).filter(|t| !t.trim().is_empty());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(t) = text_inside(&c) {
            return Some(t);
        }
        child = c.next_sibling();
    }
    None
}
thread_local! {
    /// Findings from every page, reported together at the end.
    static PROBLEMS: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
}
fn text_anywhere(w: &gtk::Widget, text: &str) -> bool {
    if !w.is_mapped() {
        return false;
    }
    if w.downcast_ref::<gtk::Label>()
        .is_some_and(|l| l.text() == text)
    {
        return true;
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if text_anywhere(&c, text) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}
/// Every control needs a spoken name and must be reachable with Tab.
fn audit(s: &Explorer, page: &str) {
    // GTK leaves controls without a position out of the Tab order.
    pump(100, || false);
    let note = |text: String| {
        println!("AUDIT {page}: {text}");
        PROBLEMS.with_borrow_mut(|p| p.push(format!("{page}: {text}")));
    };
    let window = s.get::<adw::ApplicationWindow>("window");
    let before = gtk::prelude::GtkWindowExt::focus(&window);
    let mut found = vec![];
    // A dialog is modal, so only its own controls count.
    match window.visible_dialog() {
        Some(d) => controls(d.upcast_ref(), &mut found),
        None => controls(window.upcast_ref(), &mut found),
    }
    let mut reached: Vec<gtk::Widget> = vec![];
    gtk::prelude::GtkWindowExt::set_focus(&window, None::<&gtk::Widget>);
    for _ in 0..600 {
        if !window.child_focus(gtk::DirectionType::TabForward) {
            break;
        }
        let Some(f) = gtk::prelude::GtkWindowExt::focus(&window) else {
            break;
        };
        if reached.contains(&f) {
            break;
        }
        reached.push(f);
    }
    for w in found {
        let about = format!(
            "{} {:?} {:?} tip={:?}",
            w.type_(),
            w.css_classes(),
            text_inside(&w),
            w.tooltip_text()
        );
        let button = w.is::<gtk::Button>() || w.is::<gtk::CheckButton>();
        let named = gtk::test_accessible_has_property(&w, gtk::AccessibleProperty::Label)
            || gtk::test_accessible_has_relation(&w, gtk::AccessibleRelation::LabelledBy)
            || button && text_inside(&w).is_some();
        if !named {
            note(format!("unnamed {about}"));
        }
        if w.is_sensitive() && !reached.iter().any(|f| *f == w || f.is_ancestor(&w)) {
            note(format!("no tab {about}"));
        }
    }
    println!("AUDIT {page}: {} tab stops", reached.len());
    gtk::prelude::GtkWindowExt::set_focus(&window, before.as_ref());
}
pub(super) fn pump(ms: u128, busy: impl Fn() -> bool) {
    let ctx = glib::MainContext::default();
    let (mut quiet, limit) = (Instant::now(), Instant::now());
    while quiet.elapsed().as_millis() < ms {
        if busy() {
            quiet = Instant::now();
        }
        assert!(limit.elapsed().as_secs() < 25, "The window stayed busy");
        ctx.iteration(false);
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn fixtures(dir: &Path, args: &[&str]) {
    let status = Command::new("python3")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tools/fixtures.py"))
        .arg(dir)
        .args(args)
        .status();
    assert!(status.unwrap().success());
}
fn movie(path: &Path) {
    let status = Command::new("ffmpeg")
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc=size=80x48:rate=5:duration=1")
        .arg(path)
        .status();
    assert!(status.unwrap().success());
}

#[test]
#[ignore = "requires a graphical desktop"]
fn about_branding() {
    adw::init().unwrap();
    let s = show(None);
    s.about();
    pump(500, || false);
    let window = s.get::<adw::ApplicationWindow>("window");
    snapshot(&window, "about-initial");
    let dialog = window.visible_dialog().unwrap();
    let toolbar = dialog
        .child()
        .unwrap()
        .downcast::<adw::ToolbarView>()
        .unwrap();
    let page = toolbar
        .content()
        .unwrap()
        .downcast::<gtk::ScrolledWindow>()
        .unwrap();
    assert_eq!(
        page.vadjustment().value(),
        0.,
        "About should open at the logo"
    );
    dialog.force_close();
    window.close();
}

#[test]
#[ignore = "requires a graphical desktop"]
fn explorer_smoke() {
    adw::init().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (root, input) = (dir.path().join("stash"), dir.path().join("input"));
    fixtures(&input, &["--count", "300"]);
    std::fs::write(
        input.join("Summit 0297.json"),
        r#"{"tags":{"artist":["emberfall"],"species":["dragon"],"general":["moon","sky"]}}"#,
    )
    .unwrap();
    let mut files: Vec<_> = (0..300)
        .map(|i| input.join(format!("Summit {i:04}.png")))
        .collect();
    files.push(files[0].clone());
    let s = show(None);
    for (name, width, height) in [
        ("branding/logo.png", 1536, 1024),
        ("branding/icons/titlebar-64.png", 64, 64),
        (
            "icons/512x512/apps/io.github.dragonstash.DragonStash.png",
            512,
            512,
        ),
        ("branding/states/stash-empty.png", 550, 356),
        ("branding/states/stash-found.png", 560, 358),
        ("branding/states/searching.png", 598, 374),
        ("branding/states/file-missing.png", 424, 382),
        ("branding/states/error.png", 558, 336),
    ] {
        let bytes = gio::resources_lookup_data(
            &format!("/io/github/dragonstash/DragonStash/{name}"),
            gio::ResourceLookupFlags::NONE,
        )
        .unwrap();
        let texture = gdk::Texture::from_bytes(&bytes).unwrap();
        assert_eq!(
            (texture.width(), texture.height()),
            (width, height),
            "{name}"
        );
    }
    assert!(
        gtk::IconTheme::for_display(&gdk::Display::default().unwrap())
            .has_icon("io.github.dragonstash.DragonStash")
    );
    let window = s.get::<adw::ApplicationWindow>("window");
    let wait = || pump(500, || s.working.get());
    shot(&s, "welcome");
    s.load(root.clone(), files);
    wait();
    let name = || {
        let row = s.at(s.current().unwrap()).unwrap();
        row.path.to_str().unwrap().to_owned()
    };
    assert_eq!(
        (s.filtered.n_items(), name().as_str()),
        (300, "Summit 0299.png")
    );
    assert!(s.inspector.picture.paintable().is_some());
    s.selection.select_item(2, true);
    wait();
    shot(&s, "explorer");
    s.go(Page::Setup);
    shot(&s, "setup-found");
    s.go(Page::Library(View::All));
    for (name, open) in [
        ("statistics", Explorer::statistics as fn(&Explorer)),
        ("about", Explorer::about),
    ] {
        open(&s);
        shot(&s, name);
        window.visible_dialog().unwrap().force_close();
        pump(300, || false);
    }
    s.exercise_context_click(1);
    s.selection.select_item(2, true);
    let nav = s.get::<gtk::Box>("nav");
    let collapse = find_button(nav.upcast_ref(), "Collapse Library").unwrap();
    collapse.emit_clicked();
    assert!(find_button(nav.upcast_ref(), "Expand Library").is_some());
    collapse.emit_clicked();
    // Virtualized, sharp and bounded.
    assert!(s.tiles.bound.borrow().len() < 300);
    let sharp = |s: &Explorer| {
        s.tiles
            .bound
            .borrow()
            .values()
            .filter(|b| b.quality > 0)
            .count()
    };
    assert!((1..80).contains(&sharp(&s)));
    s.exercise_recycling();
    let adj = s.get::<gtk::ScrolledWindow>("gallery").vadjustment();
    for fraction in [0.8, 0.2, 0.9, 0.4, 0.] {
        adj.set_value(adj.upper() * fraction);
        pump(15, || false);
    }

    // Personal edits apply to the whole selection and survive a reload.
    s.selection.select_item(4, false);
    s.star(true);
    wait();
    s.tag("My Pick", true);
    wait();
    s.go(Page::Library(View::Starred));
    wait();
    assert_eq!(s.filtered.n_items(), 2);
    s.go(Page::Library(View::All));
    // A known word becomes a colored tag, an unknown one stays a name search.
    let entry = s.get::<gtk::SearchEntry>("search");
    entry.set_text("moon -tag:sun tag:my_pick ");
    wait();
    assert_eq!(
        (s.filtered.n_items(), name().as_str()),
        (1, "Summit 0297.png")
    );
    assert_eq!(s.search.query(), "tag:moon -tag:sun tag:my_pick");
    assert!(entry.text().is_empty());
    shot(&s, "search");
    s.search.set_query("");
    let filters = s.get::<gtk::Button>("filter_help");
    filters.emit_clicked();
    pump(200, || false);
    let pop = filters.last_child().and_downcast::<gtk::Popover>().unwrap();
    snapshot(&pop, "filters");
    let mut widgets = vec![];
    controls(pop.upcast_ref(), &mut widgets);
    let find = widgets
        .iter()
        .find_map(|w| w.downcast_ref::<gtk::SearchEntry>())
        .unwrap();
    find.set_text("berf");
    pump(400, || false);
    find_button(pop.upcast_ref(), "Include emberfall")
        .unwrap()
        .emit_clicked();
    assert_eq!(s.search.query(), "tag:emberfall");
    assert_eq!(s.filtered.n_items(), 1);
    find_button(pop.upcast_ref(), "Exclude emberfall")
        .unwrap()
        .emit_clicked();
    assert_eq!(s.search.query(), "-tag:emberfall");
    assert_eq!(s.filtered.n_items(), 299);
    snapshot(&pop, "filters-excluded");
    find_button(pop.upcast_ref(), "Clear all")
        .unwrap()
        .emit_clicked();
    assert_eq!(s.search.query(), "");
    wait();
    adj.set_value(900.);
    s.selection.select_item(20, true);
    let kept = name();
    s.refresh();
    wait();
    assert_eq!(name(), kept);
    assert!(
        (adj.value() - 900.).abs() < 1.,
        "scroll moved to {}",
        adj.value()
    );
    assert_eq!(s.all().filter(|o| item(o).starred).count(), 2);

    // Viewer keys, shared inspector and the way back.
    s.open_viewer(2);
    wait();
    shot(&s, "viewer");
    s.viewer.borrow().clone().unwrap().exercise_pan();
    assert!(s.key(gdk::Key::F1, gdk::ModifierType::empty()));
    shot(&s, "shortcut-help");
    assert!(!s.key(gdk::Key::Right, gdk::ModifierType::empty()));
    window.visible_dialog().unwrap().force_close();
    pump(300, || false);
    assert!(s.viewer.borrow().is_some());
    let none = gdk::ModifierType::empty();
    for key in [
        gdk::Key::Right,
        gdk::Key::a,
        gdk::Key::d,
        gdk::Key::plus,
        gdk::Key::_0,
    ] {
        assert!(s.key(key, none));
    }
    wait();
    assert!(s.key(gdk::Key::Escape, none));
    assert!(s.viewer.borrow().is_none());
    assert_eq!(s.current(), Some(3));
    wait();
    let columns = s.get::<gtk::GridView>("grid").max_columns();
    for (key, at) in [
        (gdk::Key::a, 2),
        (gdk::Key::s, 2 + columns),
        (gdk::Key::d, 3 + columns),
        (gdk::Key::w, 3),
    ] {
        assert!(s.key(key, none));
        assert_eq!(s.current(), Some(at));
    }
    wait();
    assert!(s.key(gdk::Key::space, none));
    assert!(s.viewer.borrow().is_some());
    assert!(s.key(gdk::Key::Escape, none));
    assert_eq!(s.current(), Some(3));
    s.get::<gtk::SearchEntry>("search").grab_focus();
    assert!(!s.key(gdk::Key::a, none));
    assert!(!s.key(gdk::Key::space, none));
    assert_eq!(s.current(), Some(3));
    s.get::<gtk::GridView>("grid").grab_focus();

    s.configure(|c| c.list = true);
    wait();
    shot(&s, "list");
    assert!(sharp(&s) > 0);
    s.configure(|c| c.list = false);
    for (i, tab) in [
        "appearance",
        "storage",
        "playback",
        "performance",
        "privacy",
        "shortcuts",
    ]
    .iter()
    .enumerate()
    {
        s.go(Page::Preferences);
        s.show_preferences(i);
        shot(&s, tab);
    }
    s.go(Page::Library(View::All));
    s.configure(|c| c.theme = 1);
    shot(&s, "light");
    s.configure(|c| c.theme = 0);
    s.set_narrow(true);
    s.get::<gtk::ToggleButton>("details_toggle")
        .set_active(true);
    shot(&s, "narrow");
    s.set_narrow(false);
    wait();

    std::fs::remove_file(root.join("Summit 0297.png")).unwrap();
    s.refresh();
    wait();
    s.go(Page::Library(View::Missing));
    wait();
    assert_eq!(name(), "Summit 0297.png");
    assert!(s.inspector.picture.paintable().is_none());
    assert!(s.at(0).unwrap().starred);

    let movies: Vec<_> = ["gif", "webm"]
        .iter()
        .map(|e| input.join(format!("motion.{e}")))
        .collect();
    movies.iter().for_each(|p| movie(p));
    s.load(dir.path().join("movies"), movies);
    wait();
    wait();
    s.exercise_hover();
    s.configure(|c| c.autoplay = true);
    pump(1200, || false);
    assert_eq!(s.tiles.auto.borrow().len(), 2);
    let film = (0..2)
        .find(|&i| s.at(i).unwrap().path.extension().unwrap() == "webm")
        .unwrap();
    s.open_viewer(1 - film);
    pump(550, || false);
    assert!(s.viewer.borrow().as_ref().unwrap().clock().is_some());
    assert!(s.key(gdk::Key::space, none));
    s.close_viewer();
    s.open_viewer(film);
    wait();
    assert!(s.tiles.auto.borrow().is_empty());
    let v = s.viewer.borrow().clone().unwrap();
    assert!(v.clock().is_none());
    assert!(s.key(gdk::Key::space, none));
    pump(700, || false);
    let (at, length) = v.clock().unwrap();
    assert!(at > 0. && (0.9..1.3).contains(&length), "{at} of {length}");
    v.toggle();
    pump(200, || false);
    v.seek(0.6);
    pump(400, || false);
    let (at, _) = v.clock().unwrap();
    assert!((at - 0.6).abs() < 0.11, "paused seek landed at {at}");
    assert!(s.key(gdk::Key::D, gdk::ModifierType::SHIFT_MASK));
    assert!(v.clock().unwrap().0 > 0.9);
    assert!(s.key(gdk::Key::A, gdk::ModifierType::SHIFT_MASK));
    assert_eq!(v.clock().unwrap().0, 0.);
    v.seek(0.6);
    v.set_volume(40, false);
    shot(&s, "player");
    let level = |w: &gtk::Widget| w.compute_bounds(&v.widget).unwrap();
    let (slider, speaker, bar) = v.volume_parts();
    v.louder(0);
    pump(300, || false);
    let (slider, speaker, bar) = (level(&slider), level(&speaker), level(&bar));
    assert!(
        (slider.x() - speaker.x()).abs() < 2.,
        "{slider:?} {speaker:?}"
    );
    assert!(
        (slider.y() + slider.height() - bar.y()).abs() < 2.,
        "{slider:?} {bar:?}"
    );
    assert_eq!(s.settings.borrow().volume, 40);
    v.mute();
    assert!(s.settings.borrow().muted);
    v.louder(5);
    assert_eq!(
        (s.settings.borrow().volume, s.settings.borrow().muted),
        (5, false)
    );
    s.close_viewer();
    s.configure(|c| c.autoplay = false);
    wait();
    s.key(gdk::Key::plus, gdk::ModifierType::CONTROL_MASK);
    assert_eq!(s.settings.borrow().tile, 184);
    s.key(gdk::Key::_0, gdk::ModifierType::CONTROL_MASK);
    s.key(gdk::Key::r, gdk::ModifierType::CONTROL_MASK);
    assert!(s.working.get());
    wait();
    s.get::<gtk::Button>("connection_button").emit_clicked();
    assert_eq!(s.page.get(), Page::Sync);
    let provider = dir.path().join("provider");
    fixtures(&provider, &["--provider", "--count", "3"]);
    syncing::smoke(&s, provider, &wait);
    pool_order(&s, &wait);
    live_rows(&s, &root, dir.path(), &wait);
    browse(&s, &wait);
    // An empty folder offers setup, and a backup brings the index back.
    let (empty, saved) = (dir.path().join("empty"), dir.path().join("saved.sqlite"));
    std::fs::create_dir(&empty).unwrap();
    let dest = saved.clone();
    glib::MainContext::default()
        .block_on(engine::with(root.clone(), async move |db| {
            db.backup(&dest).await
        }))
        .unwrap();
    s.load(empty, vec![]);
    wait();
    assert_eq!(s.page.get(), Page::Setup);
    shot(&s, "setup");
    s.restore_from(saved);
    wait();
    wait();
    assert_eq!(s.page.get(), Page::Library(View::All));
    assert_eq!(s.model.n_items(), 306);
    dropped_imports(&s, dir.path(), &wait);
    window.close();
    PROBLEMS.with_borrow(|p| assert!(p.is_empty(), "{}", p.join("\n")));
}

fn dropped_imports(s: &Explorer, dir: &Path, wait: &dyn Fn()) {
    let source = dir.join("custom-drop.png");
    let image =
        gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, 256, 256).unwrap();
    image.fill(0x584a27ff);
    image.savev(&source, "png", &[]).unwrap();
    let bad = dir.join("bad-drop.png");
    std::fs::write(&bad, b"not an image").unwrap();
    let window = s.get::<adw::ApplicationWindow>("window");
    let target = window
        .observe_controllers()
        .iter::<glib::Object>()
        .filter_map(Result::ok)
        .find_map(|o| o.downcast::<gtk::DropTarget>().ok())
        .unwrap();
    let drop = |files: &[gio::File]| {
        let value = glib::BoxedValue(gdk::FileList::from_array(files).to_value());
        target.emit_by_name::<bool>("drop", &[&value, &0f64, &0f64])
    };
    assert!(!drop(&[gio::File::for_uri(
        "https://example.invalid/image.png"
    )]));
    s.busy(true);
    assert!(!drop(&[gio::File::for_path(&source)]));
    s.busy(false);
    assert!(drop(&[gio::File::for_path(&source)]));
    wait();
    assert_eq!(s.model.n_items(), 307);
    let at = (0..s.filtered.n_items())
        .find(|&at| s.at(at).unwrap().path == Path::new("custom-drop.png"))
        .unwrap();
    s.selection.select_item(at, true);
    wait();
    let id = s.at(at).unwrap().id;
    assert!(s.at(at).unwrap().manually_imported);
    let mut widgets = vec![];
    controls(&s.get::<gtk::Box>("inspector").upcast(), &mut widgets);
    let add = widgets
        .iter()
        .filter_map(|w| w.downcast_ref::<gtk::Button>())
        .find(|b| text_inside(b.upcast_ref()).as_deref() == Some("Add personal tag"))
        .unwrap();
    add.emit_clicked();
    widgets.clear();
    controls(&s.get::<gtk::Box>("inspector").upcast(), &mut widgets);
    let entry = widgets
        .iter()
        .filter_map(|w| w.downcast_ref::<gtk::Entry>())
        .find(|e| e.placeholder_text().as_deref() == Some("Personal tag"))
        .unwrap();
    entry.set_text("Custom Artwork");
    entry.emit_activate();
    wait();
    let note = widgets
        .iter()
        .find_map(|w| w.downcast_ref::<gtk::TextView>())
        .unwrap();
    note.buffer().set_text("Drawn by hand");
    s.save_note();
    wait();
    s.change_groups(async |db| db.add_collection("Dropped files").await.map(|_| ()));
    wait();
    let collection = s
        .groups
        .borrow()
        .collections
        .iter()
        .find(|c| c.name == "Dropped files")
        .unwrap()
        .id;
    s.go(Page::Library(View::Collection(collection)));
    assert!(drop(&[
        gio::File::for_path(&bad),
        gio::File::for_path(&source)
    ]));
    wait();
    assert_eq!(s.page.get(), Page::Library(View::Collection(collection)));
    assert_eq!(s.filtered.n_items(), 1);
    let row = s.at(0).unwrap();
    assert_eq!(row.id, id);
    assert_eq!(row.note, "Drawn by hand");
    assert!(row.tags.list().contains(&("personal", "custom_artwork")));
    assert!(
        s.notice
            .borrow()
            .as_ref()
            .unwrap()
            .contains("0 added, 1 already in stash, 1 failed")
    );
    shot(s, "imported-collection");
    s.get::<gtk::Button>("filter_help").emit_clicked();
    pump(200, || false);
    let pop = s
        .get::<gtk::Button>("filter_help")
        .last_child()
        .and_downcast::<gtk::Popover>()
        .unwrap();
    widgets.clear();
    controls(pop.upcast_ref(), &mut widgets);
    let source_filter = widgets
        .iter()
        .filter_map(|w| w.downcast_ref::<gtk::DropDown>())
        .find(|d| d.tooltip_text().as_deref() == Some("Filter by media origin"))
        .unwrap();
    source_filter.set_selected(2);
    assert_eq!(s.filtered.n_items(), 0);
    assert_eq!(s.search.query(), "source:e621");
    source_filter.set_selected(1);
    assert_eq!(s.filtered.n_items(), 1);
    assert_eq!(s.search.query(), "source:local");
    snapshot(&pop, "source-filter");
    snapshot(&window, "source-filter-window");
    s.configure(|c| c.theme = 1);
    snapshot(&pop, "source-filter-light");
    s.configure(|c| c.theme = 0);
    pop.popdown();
    pump(200, || false);
    window.set_default_size(720, 820);
    pump(200, || false);
    s.get::<gtk::Button>("filter_help").emit_clicked();
    pump(200, || false);
    let pop = s
        .get::<gtk::Button>("filter_help")
        .last_child()
        .and_downcast::<gtk::Popover>()
        .unwrap();
    snapshot(&pop, "source-filter-narrow");
    snapshot(&window, "imported-narrow");
    pop.popdown();
    window.set_default_size(1200, 820);
    pump(200, || false);
    audit(s, "source-filter-closed");
    s.refresh();
    wait();
    assert_eq!(s.filtered.n_items(), 1);
    assert!(s.at(0).unwrap().manually_imported);
    s.search.set_query("");
}

/// A downloaded pool is read in its own order, whatever the grid's sort is.
fn pool_order(s: &Explorer, wait: &dyn Fn()) {
    let mut ids: Vec<i64> = s.all().filter_map(|o| Some(item(&o).post?.id)).collect();
    ids.sort_unstable();
    ids.dedup();
    let order = vec![ids[1], ids[2], 999_999, ids[0]];
    let posts = order.clone();
    s.change_groups(async move |db| db.save_pool(7, "Moon Comic", &posts).await);
    wait();
    s.go(Page::Library(View::All));
    let at = (0..s.filtered.n_items())
        .find(|&at| s.at(at).unwrap().post.is_some_and(|p| p.id == order[3]))
        .unwrap();
    s.selection.select_item(at, true);
    wait();
    shot(s, "pool-inspector");
    find_button(&s.get("inspector"), "Open pool: Moon Comic (4 of 4)")
        .unwrap()
        .emit_clicked();
    assert_eq!(s.page.get(), Page::Library(View::Pool(7)));
    assert_eq!(s.current(), Some(2));
    let shown: Vec<_> = (0..s.filtered.n_items())
        .map(|i| s.at(i).unwrap().post.unwrap().id)
        .collect();
    assert_eq!(shown, [order[0], order[1], order[3]]);
    shot(s, "pool");
    s.go(Page::Library(View::All));
}
/// The e621 pages against a local stand-in.
fn browse(s: &Explorer, wait: &dyn Fn()) {
    use library::sync::remote::{Blacklist, mock};
    use online::Feed;
    s.go(Page::Online(Feed::Browse));
    wait();
    shot(s, "browse-empty");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("online.webm");
    movie(&path);
    let (client, log) = mock(std::fs::read(path).unwrap());
    let mut account = library::accounts::Account {
        name: "e621:fixture".into(),
        remote: true,
        source: "fixture".into(),
        automatic: false,
        on_launch: false,
        interval: 86400,
        options: Default::default(),
        last_attempt: 0,
        last_success: 0,
        last_full: 0,
    };
    account.last_full = library::organize::now();
    s.groups.borrow_mut().accounts.push(account);
    s.use_online("e621:fixture", client, Blacklist::parse("spider"));
    let asked = |text: &str| log.lock().unwrap().iter().any(|l| l.starts_with(text));
    let until = |text: &str| pump(400, || !asked(text));
    s.go(Page::Online(Feed::Favorites));
    until("GET /favorites.json?page=2");
    assert_eq!(s.online_rows(), 1);
    s.go(Page::Online(Feed::Browse));
    until("GET /posts.json?tags=age%3A%3C1d+order%3Ascore&page=2");
    until("GET /data/preview/2.jpg");
    assert_eq!(s.online_rows(), 2);
    shot(s, "browse");
    let sizes = s.get::<gtk::Box>("size_box");
    assert!(sizes.is_visible());
    let original = s.settings.borrow().tile;
    find_button(sizes.upcast_ref(), "Larger")
        .unwrap()
        .emit_clicked();
    assert_eq!(s.settings.borrow().tile, original + 12);
    shot(s, "browse-larger");
    assert!(s.key(gdk::Key::minus, gdk::ModifierType::CONTROL_MASK));
    assert_eq!(s.settings.borrow().tile, original);
    let root = s.get::<gtk::Box>("online_page");
    find_button(root.upcast_ref(), "Post list")
        .unwrap()
        .emit_clicked();
    shot(s, "browse-list");
    assert!(!sizes.is_visible());
    find_button(root.upcast_ref(), "Post grid")
        .unwrap()
        .emit_clicked();
    assert!(sizes.is_visible());
    s.open_post_at(0);
    assert!(!sizes.is_visible());
    until("GET /comments.json");
    // Small first, then sharper, each only once.
    until("GET /data/1.png");
    let order = |text: &str| log.lock().unwrap().iter().position(|l| l == text).unwrap();
    assert!(order("GET /data/preview/1.jpg") < order("GET /data/sample/1.jpg"));
    assert!(order("GET /data/sample/1.jpg") < order("GET /data/1.png"));
    until("GET /data/sample/2.jpg");
    shot(s, "post");
    let press = |text: &str| {
        let root = s.get::<gtk::Box>("online_page");
        let b = find_button(root.upcast_ref(), text).unwrap_or_else(|| panic!("No {text}"));
        b.emit_clicked();
    };
    press("Upvote");
    until("POST /posts/1/votes.json score=1");
    press("Remove vote");
    until("DELETE /posts/1/votes.json");
    press("Add to e621 favorites");
    until("POST /favorites.json post_id=1");
    press("Remove from e621 favorites");
    until("DELETE /favorites/1.json");
    s.close_post();
    s.open_post_at(0);
    pump(500, || false);
    for url in [
        "GET /data/preview/1.jpg",
        "GET /data/sample/1.jpg",
        "GET /data/1.png",
    ] {
        let log = log.lock().unwrap();
        assert_eq!(log.iter().filter(|l| *l == url).count(), 1, "{url}");
    }
    s.close_post();
    s.exercise_online_selection();
    s.exercise_post_controls();
    shot(s, "online-player");
    s.view_stashed_post(1);
    pump(1000, || !s.online_chrome().is_some_and(|(open, _, _)| open));
    assert_eq!(s.online_chrome().unwrap().2, "#1");
    s.find_pool(7);
    until("GET /posts.json?tags=id%3A2%2C1");
    shot(s, "browse-pool");
    assert_eq!(s.online_rows(), 2, "{:#?}", log.lock().unwrap());
    assert!(s.online_back());
    until("GET /posts.json?tags=inpool%3Atrue+age%3A%3C1d+order%3Ascore&page=2");
    shot(s, "pools");
    s.exercise_pool_grid();
    s.groups.borrow_mut().accounts.retain(|a| !a.remote);
    s.forget_online();
    s.go(Page::Library(View::All));
}
fn find_button(w: &gtk::Widget, text: &str) -> Option<gtk::Button> {
    if let Some(b) = w.downcast_ref::<gtk::Button>()
        && (b.label().as_deref() == Some(text) || b.tooltip_text().as_deref() == Some(text))
    {
        return Some(b.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(b) = find_button(&c, text) {
            return Some(b);
        }
        child = c.next_sibling();
    }
    None
}
/// Files saved by a sync appear without moving what is on screen.
fn live_rows(s: &Explorer, root: &Path, dir: &Path, wait: &dyn Fn()) {
    s.load(root.to_owned(), vec![]);
    wait();
    s.go(Page::Library(View::All));
    let more = dir.join("more");
    fixtures(&more, &["--count", "306"]);
    std::fs::write(
        more.join("Summit 0300.json"),
        r#"{"tags":{"general":["inside"]}}"#,
    )
    .unwrap();
    let add = |names: std::ops::Range<usize>| {
        let files = names
            .map(|i| more.join(format!("Summit {i:04}.png")))
            .collect();
        glib::MainContext::default()
            .block_on(engine::with(root.to_owned(), async move |db| {
                db.import(files).await
            }))
            .unwrap();
        s.grow();
        pump(500, || s.live.running.get());
    };
    let adj = s.get::<gtk::ScrolledWindow>("gallery").vadjustment();
    let pill = s.get::<gtk::Button>("new_files");
    assert_eq!((s.filtered.n_items(), adj.value()), (300, 0.));
    add(300..301);
    assert_eq!((s.filtered.n_items(), adj.value()), (301, 0.));
    assert!(s.at(0).unwrap().path.ends_with("Summit 0300.png"));
    assert!(!pill.is_visible());

    adj.set_value(900.);
    pump(400, || false);
    // Which tile is where, as seen by the user.
    let seen = || {
        let gallery = s.get::<gtk::ScrolledWindow>("gallery");
        let mut tiles: Vec<_> = s
            .tiles
            .bound
            .borrow()
            .values()
            .filter_map(|b| {
                let r = b.picture.compute_bounds(&gallery)?;
                let shown = r.y() + r.height() > 0. && r.y() < gallery.height() as f32;
                shown.then(|| (r.y() as i32, r.x() as i32, b.source.path.clone()))
            })
            .collect();
        tiles.sort();
        tiles
    };
    let before = (adj.value(), seen());
    assert!(before.0 > 800. && before.1.len() > 5);
    add(301..306);
    assert_eq!(s.filtered.n_items(), 301);
    assert_eq!(pill.label().as_deref(), Some("Show 5 new files"));
    assert_eq!((adj.value(), seen()), before);
    shot(s, "new-files");
    // The full reload after a sync keeps the view as well.
    let missing = || s.all().filter(|o| item(o).missing).count();
    let lost = missing();
    let cover = |text: &str| {
        let gallery = s.get::<gtk::ScrolledWindow>("gallery");
        text_anywhere(gallery.upcast_ref(), text)
    };
    let gone = root.join("Summit 0000.png");
    std::fs::rename(&gone, dir.join("gone.png")).unwrap();
    s.refresh();
    wait();
    assert!(pill.is_visible() && s.filtered.n_items() == 301);
    assert_eq!((adj.value(), seen()), before);
    assert_eq!(missing(), lost + 1);
    std::fs::rename(dir.join("gone.png"), &gone).unwrap();
    s.grow();
    pump(500, || s.live.running.get());
    assert_eq!(missing(), lost);
    assert_eq!((adj.value(), seen()), before);

    // A missing tile goes from the placeholder to a filling bar.
    s.go(Page::Library(View::Missing));
    let row = s.at(0).unwrap();
    pump(300, || false);
    assert!(cover("Missing file"));
    s.sync.running.set(true);
    s.tiles.returning.borrow_mut().insert(row.path.clone());
    s.show_waits();
    assert!(cover("Waiting to download"));
    s.coming(&library::sync::Progress {
        id: 1,
        name: row.path.to_str().unwrap().into(),
        bytes: 60,
        total: 100,
        file: 1,
        files: 1,
        speed: 1e6,
    });
    assert!(cover("60%"));
    pump(900, || false);
    shot(s, "downloading");
    s.sync.running.set(false);
    s.show_waits();
    s.go(Page::Library(View::All));
    s.selection.select_item(1, true);
    s.copy_image();
    let window = s.get::<adw::ApplicationWindow>("window");
    let formats = || window.clipboard().formats();
    pump(300, || false);
    assert!(formats().contain_mime_type("image/png"));
    s.copy_file();
    assert!(formats().contains_type(gdk::FileList::static_type()));
    let found = embed::Found {
        program: Some("DragonStash".into()),
        post: Some("42".into()),
        tags: vec![("general".into(), "sky".into())],
        raw: "<x:xmpmeta/>".into(),
        ..Default::default()
    };
    let dialog = s.metadata_dialog(&s.at(1).unwrap(), Ok(Some(found)));
    shot(s, "metadata");
    dialog.force_close();
    pump(300, || false);

    // Writing from the menu changes the file on disk.
    let at = (0..s.filtered.n_items())
        .find(|&i| s.at(i).unwrap().path.ends_with("Summit 0300.png"))
        .unwrap();
    s.selection.select_item(at, true);
    s.write_tags();
    pump(500, || s.sync.running.get() || s.working.get());
    let data = std::fs::read(root.join("Summit 0300.png")).unwrap();
    let found = embed::read(&data).unwrap().unwrap();
    assert_eq!(found.program.as_deref(), Some("DragonStash"));
    assert_eq!(found.keywords, ["inside"]);

    adj.set_value(0.);
    pump(500, || false);
    assert_eq!((s.filtered.n_items(), adj.value()), (306, 0.));
    assert!(!pill.is_visible());
    assert!(s.at(0).unwrap().path.ends_with("Summit 0305.png"));
}

/// Timings on a generated index. Run alone, in a release build:
/// DRAGONSTASH_BENCH=100000 tools/headless.sh cargo test --release --locked large_library -- --ignored --nocapture
#[test]
#[ignore = "benchmark, requires a graphical desktop"]
fn large_library() {
    let count: i64 = std::env::var("DRAGONSTASH_BENCH")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(10_000);
    adw::init().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (root, input) = (dir.path().join("stash"), dir.path().join("input"));
    fixtures(&input, &["--count", "300"]);
    std::fs::create_dir_all(root.join("m")).unwrap();
    for i in 0..count {
        let source = input.join(format!("Summit {:04}.png", i % 300));
        std::fs::hard_link(source, root.join(format!("m/{i:06}.png"))).unwrap();
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        use sqlx::{ConnectOptions, Connection};
        drop(library::open(&root).await.unwrap());
        let mut db = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(root.join(".dragonstash/stash.sqlite"))
            .connect()
            .await
            .unwrap();
        // Forty deterministic tags per file out of two thousand, and a post for each.
        for sql in [
            "WITH n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i+1<?1)
             INSERT INTO media(id,path,sha256,added) SELECT i+1,printf('m/%06d.png',i),randomblob(32),1 FROM n",
            "WITH n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i+1<2000 AND ?1>0)
             INSERT INTO tags(id,category,name) SELECT i+1,'general',printf('tag_%04d',i) FROM n",
            "WITH k(j) AS (SELECT 0 UNION ALL SELECT j+1 FROM k WHERE j<39 AND ?1>0)
             INSERT OR IGNORE INTO media_tags SELECT id,(id*(j*37+1)+j*j*101)%2000+1 FROM media,k",
            "INSERT INTO sync_runs(id,account,status) SELECT 1,'e621:bench','done' WHERE ?1>0",
            "INSERT INTO favorites(account,post_id,record,last_seen)
             SELECT 'e621:bench',id,json_object('id',id,'rating','s','score',id%500,'text',hex(zeroblob(500))),1
             FROM media WHERE id<=?1",
            "INSERT INTO transfers(account,post_id,variant,filename,size,digest,status,local_hash)
             SELECT 'e621:bench',id,'original',path,1,hex(sha256),'done',sha256 FROM media WHERE id<=?1",
        ] {
            sqlx::query(sql).bind(count).execute(&mut db).await.unwrap();
        }
        db.close().await.unwrap();
    });
    let memory = |field: &str| {
        let text = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = text.lines().find(|l| l.starts_with(field)).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            / 1024
    };
    let cpu = || {
        let text = std::fs::read_to_string("/proc/self/stat").unwrap();
        let rest: Vec<_> = text
            .rsplit(')')
            .next()
            .unwrap()
            .split_whitespace()
            .collect();
        rest[11].parse::<u64>().unwrap() + rest[12].parse::<u64>().unwrap()
    };
    drop(rt);
    let start = Instant::now();
    let s = show(None);
    s.load(root, vec![]);
    let ctx = glib::MainContext::default();
    let sharp = || {
        let gallery = s.get::<gtk::ScrolledWindow>("gallery");
        s.tiles.bound.borrow().values().any(|b| {
            b.quality > 0
                && b.picture
                    .compute_bounds(&gallery)
                    .is_some_and(|r| r.height() > 1.)
        })
    };
    let mut first = None;
    while s.working.get() {
        ctx.iteration(true);
        if first.is_none() && sharp() {
            first = Some(start.elapsed());
        }
    }
    let loaded = start.elapsed();
    pump(800, || false);
    let settled = (memory("VmRSS"), memory("RssAnon"), memory("VmHWM"));
    let mut queries = vec![];
    for text in ["tag:tag_0042", "tag:tag_0042 -tag:tag_0100", "m/0000", ""] {
        // Median of seven, alternating with the full list like real typing.
        let mut times = vec![];
        for _ in 0..7 {
            s.search.set_query("");
            pump(250, || false);
            let at = Instant::now();
            s.search.set_query(text);
            times.push(at.elapsed().as_millis());
            pump(250, || false);
        }
        times.sort_unstable();
        queries.push(format!(
            "{text:?} median {} ms, worst {} ms, {} files",
            times[3],
            times[6],
            s.filtered.n_items()
        ));
    }
    let at = Instant::now();
    s.configure(|c| c.sort = 2);
    let sorted = at.elapsed();
    s.configure(|c| c.sort = 0);
    pump(300, || false);
    // Frame intervals while jumping through the whole library.
    let adj = s.get::<gtk::ScrolledWindow>("gallery").vadjustment();
    let frames = Rc::new(RefCell::new(vec![]));
    let (log, last) = (frames.clone(), Cell::new(0));
    let steps = Cell::new(0);
    let running = Rc::new(Cell::new(true));
    let on = running.clone();
    s.get::<gtk::GridView>("grid")
        .add_tick_callback(move |_, clock| {
            let now = clock.frame_time();
            if last.get() > 0 {
                log.borrow_mut().push((now - last.get()) as f64 / 1000.);
            }
            last.set(now);
            steps.set(steps.get() + 1);
            // Out for two seconds, then straight back.
            let way = if steps.get() < 120 { 140. } else { -140. };
            adj.set_value(adj.value() + way);
            if steps.get() < 240 {
                return glib::ControlFlow::Continue;
            }
            on.set(false);
            glib::ControlFlow::Break
        });
    while running.get() {
        ctx.iteration(true);
    }
    let mut times = frames.borrow().clone();
    times.sort_by(f64::total_cmp);
    let at = |p: f64| times[((times.len() - 1) as f64 * p) as usize];
    pump(1500, || false);
    // Sleep in the main loop rather than in this test's polling helper.
    let before = cpu();
    glib::timeout_add_local_once(Duration::from_secs(4), || {});
    let idle = Instant::now();
    while idle.elapsed().as_secs() < 4 {
        ctx.iteration(true);
    }
    let used = (cpu() - before) as f64 / 4.;
    let after = (memory("VmRSS"), memory("RssAnon"), memory("VmHWM"));
    let at_open = Instant::now();
    s.open_viewer(0);
    let opened = at_open.elapsed();
    s.close_viewer();
    let at_refresh = Instant::now();
    s.refresh();
    while s.working.get() {
        ctx.iteration(true);
    }
    let refreshed = at_refresh.elapsed();
    pump(800, || false);
    println!(
        "files {count}\nfirst preview {:?}\nloaded {loaded:?}\nqueries {queries:#?}\nsort {sorted:?}",
        first.unwrap_or_default()
    );
    println!(
        "frames {} p50 {:.1} ms p95 {:.1} ms max {:.1} ms",
        times.len(),
        at(0.5),
        at(0.95),
        at(1.)
    );
    println!("idle cpu {used:.1}%\nviewer opens {opened:?}\nrefresh {refreshed:?}");
    let last = (memory("VmRSS"), memory("RssAnon"), memory("VmHWM"));
    println!(
        "MiB (resident, private, peak): loaded {settled:?} scrolled {after:?} refreshed {last:?}"
    );
    s.get::<adw::ApplicationWindow>("window").close();
}

/// Preview cost of each file in a folder. Run alone, in a release build:
/// DRAGONSTASH_MEDIA=/folder cargo test --release --locked media_costs -- --ignored --nocapture
#[test]
#[ignore = "benchmark, requires a folder of media"]
fn media_costs() {
    let dir = std::env::var_os("DRAGONSTASH_MEDIA").expect("Set DRAGONSTASH_MEDIA");
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        for edge in [256, 2048] {
            let mut times = vec![];
            let mut result = String::new();
            for _ in 0..5 {
                let at = Instant::now();
                result = match crate::media::decode(&path, edge) {
                    Ok(p) => format!("{}x{}", p.width, p.height),
                    Err(e) => format!("FAILED {e:#}"),
                };
                times.push(at.elapsed().as_millis());
            }
            times.sort_unstable();
            println!(
                "cost {name} @{edge}: median {} ms, worst {} ms, {result}",
                times[2], times[4]
            );
        }
    }
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status.lines().find(|l| l.starts_with("VmHWM")).unwrap();
    println!("cost {peak}");
}

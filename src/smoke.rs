//! Drives the real window through every page. Needs a graphical desktop.
use super::*;
use std::{path::Path, process::Command, time::Instant};

/// Save the window when DRAGONSTASH_SCREENSHOTS names a folder.
pub fn shot(s: &Explorer, name: &str) {
    let Some(dir) = std::env::var_os("DRAGONSTASH_SCREENSHOTS") else {
        return;
    };
    pump(400, || false);
    let window = s.get::<adw::ApplicationWindow>("window");
    let picture = gtk::Snapshot::new();
    let (w, h) = (window.width() as f64, window.height() as f64);
    gtk::WidgetPaintable::new(Some(&window)).snapshot(&picture, w, h);
    std::fs::create_dir_all(&dir).unwrap();
    window
        .renderer()
        .unwrap()
        .render_texture(picture.to_node().unwrap(), None)
        .save_to_png(Path::new(&dir).join(format!("{name}.png")))
        .unwrap();
}
fn pump(ms: u128, busy: impl Fn() -> bool) {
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
    let entry = s.get::<gtk::SearchEntry>("search");
    entry.set_text("tag:my_pick tag:moon -tag:sun");
    wait();
    assert_eq!(
        (s.filtered.n_items(), name().as_str()),
        (1, "Summit 0297.png")
    );
    entry.set_text("");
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
    let none = gdk::ModifierType::empty();
    for key in [gdk::Key::Right, gdk::Key::plus, gdk::Key::_0] {
        assert!(s.key(key, none));
    }
    wait();
    assert!(s.key(gdk::Key::Escape, none));
    assert!(s.viewer.borrow().is_none());
    assert_eq!(s.current(), Some(3));
    wait();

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
    let provider = dir.path().join("provider");
    fixtures(&provider, &["--provider", "--count", "3"]);
    syncing::smoke(&s, provider, &wait);
    window.close();
}

use super::*;
use library::sync::{Options, Provider};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

enum Action {
    Repair,
    Preview,
    Scan,
    Run,
    History,
    Export(PathBuf),
}
#[derive(Clone)]
struct Form {
    remote: gtk::CheckButton,
    username: gtk::Entry,
    key: gtk::PasswordEntry,
    parent: Explorer,
    window: adw::Window,
    input: Rc<RefCell<Option<PathBuf>>>,
    opts: gtk::Box,
    buttons: gtk::Box,
    pause: gtk::Button,
    sample: gtk::CheckButton,
    rating: gtk::DropDown,
    tags: gtk::Entry,
    ext: gtk::Entry,
    size: gtk::SpinButton,
    template: gtk::Entry,
    output: gtk::Label,
    status: gtk::Label,
    stop: Arc<AtomicBool>,
}
impl Form {
    fn run(&self, action: Action) {
        if !self.buttons.is_sensitive() {
            return;
        }
        let Some(root) = self.parent.root.borrow().clone() else {
            return;
        };
        let input = self.input.borrow().clone();
        let remote = self.remote.is_active();
        let username = self.username.text().to_string();
        let key = self.key.text().to_string();

        let o = Options {
            sample: self.sample.is_active(),
            rating: ["", "s", "q", "e"][self.rating.selected() as usize].into(),
            tags: self.tags.text().into(),
            ext: self.ext.text().trim().into(),
            max_bytes: self.size.value() as u64 * 1048576,
            template: self.template.text().into(),
        };
        let reload = matches!(action, Action::Run | Action::Scan);
        self.buttons.set_sensitive(false);
        self.opts.set_sensitive(false);
        self.pause
            .set_sensitive(matches!(action, Action::Run | Action::Scan));
        self.stop.store(false, Ordering::Relaxed);
        self.status.set_label("Working…");
        let stop = self.stop.clone();
        let (tx, rx) = async_channel::bounded(2);
        std::thread::spawn(move || {
            let run = || -> anyhow::Result<String> {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .max_blocking_threads(2)
                    .build()?;
                rt.block_on(async {
                    let db = library::open(&root).await?;
                    if matches!(action, Action::History) {
                        return db.summary().await;
                    }
                    let p = if remote {
                        Provider::connect(
                            &username,
                            &key,
                            !matches!(action, Action::Run | Action::Repair),
                            &stop,
                        )
                        .await?
                    } else {
                        Provider::open(&input.ok_or_else(|| {
                            anyhow::anyhow!("Choose a provider fixture folder first")
                        })?)?
                    };
                    match action {
                        Action::Preview => return p.preview(&o),
                        Action::Repair => db.repair(&p, &stop).await?,
                        Action::Scan => db.reconcile(&p, &o, &stop).await?,
                        Action::Run => {
                            db.transfer(&p, &stop, |text| {
                                let _ = tx.try_send(Err(text));
                            })
                            .await?
                        }
                        Action::Export(path) => {
                            p.export(&path, &o)?;
                            return Ok(format!("Saved {}", path.display()));
                        }
                        Action::History => unreachable!(),
                    }
                    db.summary().await
                })
            };
            let result = run().unwrap_or_else(|e| format!("{e:#}"));
            let _ = tx.send_blocking(Ok(result));
        });
        let f = self.clone();
        glib::spawn_future_local(async move {
            while let Ok(value) = rx.recv().await {
                match value {
                    Err(progress) => f.status.set_label(&progress),
                    Ok(message) => {
                        f.status.set_label("");
                        f.output.set_label(&message);
                        break;
                    }
                }
            }
            f.buttons.set_sensitive(true);
            f.opts.set_sensitive(true);
            f.pause.set_sensitive(false);
            if reload && let Some(root) = f.parent.root.borrow().clone() {
                f.parent.load(root, vec![]);
            }
        });
    }
}
pub(super) fn show(parent: Explorer) {
    build(parent);
}
fn build(parent: Explorer) -> Form {
    let window = adw::Window::builder()
        .title("Sync & downloads")
        .transient_for(&parent.get::<adw::ApplicationWindow>("window"))
        .modal(true)
        .default_width(730)
        .default_height(610)
        .build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 10);
    body.append(&adw::HeaderBar::new());
    let content = gtk::Box::new(gtk::Orientation::Vertical, 10);
    content.set_margin_start(18);
    content.set_margin_end(18);
    content.set_margin_bottom(18);
    body.append(&content);
    let opts = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&opts);
    let account = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let remote = gtk::CheckButton::with_label("e621");
    let username = gtk::Entry::builder()
        .placeholder_text("Username")
        .sensitive(false)
        .build();
    let key = gtk::PasswordEntry::builder()
        .placeholder_text("API key · session only")
        .sensitive(false)
        .hexpand(true)
        .build();
    account.append(&remote);
    account.append(&username);
    account.append(&key);
    opts.append(&account);
    let source = gtk::Button::with_label("Choose offline provider folder (favorites.json)");
    opts.append(&source);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    opts.append(&row);
    let rating = gtk::DropDown::from_strings(&["All ratings", "Safe", "Questionable", "Explicit"]);
    let ext = gtk::Entry::builder()
        .placeholder_text("Type, e.g. png")
        .width_chars(12)
        .build();
    let tags = gtk::Entry::builder()
        .placeholder_text("Tags, e.g. sky -rain")
        .hexpand(true)
        .build();
    row.append(&rating);
    row.append(&ext);
    row.append(&tags);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    opts.append(&row);
    let size = gtk::SpinButton::with_range(0., 65536., 1.);
    let sample = gtk::CheckButton::with_label("Prefer sample if available");
    row.append(&gtk::Label::new(Some("Max MiB (0 = unlimited)")));
    row.append(&size);
    row.append(&sample);
    let template = gtk::Entry::builder()
        .text("{id} - {artist}.{ext}")
        .tooltip_text("Use {id}, {artist}, {tags}, {ext} and optional subfolders")
        .build();
    opts.append(&template);
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    content.append(&buttons);
    let status = gtk::Label::new(None);
    status.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    let pause = gtk::Button::with_label("Pause");
    pause.set_sensitive(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    status.set_hexpand(true);
    row.append(&status);
    row.append(&pause);
    content.append(&row);
    let output = gtk::Label::builder()
        .selectable(true)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .xalign(0.)
        .yalign(0.)
        .build();
    content.append(
        &gtk::ScrolledWindow::builder()
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&output)
            .build(),
    );
    for w in [
        username.clone().upcast::<gtk::Widget>(),
        key.clone().upcast(),
    ] {
        remote
            .bind_property("active", &w, "sensitive")
            .sync_create()
            .build();
    }
    remote
        .bind_property("active", &source, "sensitive")
        .invert_boolean()
        .sync_create()
        .build();
    remote
        .bind_property("active", &sample, "sensitive")
        .invert_boolean()
        .sync_create()
        .build();
    sample.set_tooltip_text(Some(
        "Fixture variants only. Account downloads use verified originals.",
    ));
    let f = Form {
        remote,
        username,
        key,
        parent,
        window: window.clone(),
        opts,
        buttons: buttons.clone(),
        sample,
        rating,
        tags,
        ext,
        size,
        template,
        output,
        status,
        pause: pause.clone(),
        stop: Default::default(),
        input: Default::default(),
    };
    let stop = f.stop.clone();
    pause.connect_clicked(move |_| stop.store(true, Ordering::Relaxed));
    let g = f.clone();
    source.connect_clicked(move |b| {
        let f = g.clone();
        let b = b.clone();
        gtk::FileDialog::new().select_folder(Some(&g.window), gio::Cancellable::NONE, move |res| {
            if let Some(path) = res.ok().and_then(|f| f.path()) {
                b.set_label(&path.to_string_lossy());
                f.input.replace(Some(path));
                f.run(Action::Preview);
            }
        });
    });
    for label in [
        "Preview",
        "Scan favorites",
        "Run / retry",
        "Repair",
        "Queue & history",
        "Export JSON",
    ] {
        let button = gtk::Button::with_label(label);
        buttons.append(&button);
        let g = f.clone();
        button.connect_clicked(move |_| match label {
            "Preview" => g.run(Action::Preview),
            "Scan favorites" => g.run(Action::Scan),
            "Run / retry" => g.run(Action::Run),
            "Repair" => g.run(Action::Repair),
            "Queue & history" => g.run(Action::History),
            _ => {
                let f = g.clone();
                gtk::FileDialog::builder()
                    .initial_name("favorites-export.json")
                    .build()
                    .save(Some(&g.window), gio::Cancellable::NONE, move |res| {
                        if let Some(path) = res.ok().and_then(|f| f.path()) {
                            f.run(Action::Export(path));
                        }
                    });
            }
        });
    }
    let g = f.clone();
    window.connect_close_request(move |_| {
        if !g.buttons.is_sensitive() {
            g.stop.store(true, Ordering::Relaxed);
            return glib::Propagation::Stop;
        }
        g.key.set_text("");
        glib::Propagation::Proceed
    });
    window.set_content(Some(&body));
    window.present();
    f.run(Action::History);
    f
}

#[cfg(test)]
pub(super) fn smoke(parent: Explorer, provider: PathBuf) {
    let f = build(parent);
    let wait = || {
        let ctx = glib::MainContext::default();
        let start = std::time::Instant::now();
        while !f.buttons.is_sensitive()
            || !f.parent.get::<gtk::Button>("open").is_sensitive()
            || start.elapsed().as_millis() < 150
        {
            assert!(start.elapsed().as_secs() < 10);
            ctx.iteration(false);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    wait();
    f.input.replace(Some(provider));
    f.run(Action::Preview);
    wait();
    assert!(f.output.text().contains("3 files"), "{}", f.output.text());
    f.run(Action::Scan);
    wait();
    assert!(f.output.text().contains("3 queued"), "{}", f.output.text());
    f.run(Action::Run);
    wait();
    assert!(f.output.text().contains("3 done"), "{}", f.output.text());
    assert_eq!(f.parent.filtered.n_items(), 5);
    f.window.close();
}

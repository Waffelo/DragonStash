//! Details and personal edits for the selected files.
use super::*;
use crate::widgets::*;

pub struct Inspector {
    pub picture: gtk::Picture,
    frame: gtk::AspectFrame,
    title: gtk::Label,
    external: gtk::Button,
    star: gtk::ToggleButton,
    pub meta: gtk::Label,
    facts: gtk::Box,
    pub tags: gtk::Box,
    more: gtk::Button,
    note: gtk::TextView,
    /// File and text the note editor was filled from.
    noted: RefCell<Option<(i64, String)>>,
    quiet: Cell<bool>,
    add: gtk::Button,
    entry: gtk::Entry,
}

impl Inspector {
    pub fn new(ui: &gtk::Builder) -> Self {
        let root: gtk::Box = ui.object("inspector").unwrap();
        let head = hbox(4);
        head.add_css_class("inspector-head");
        let title = label("Inspector", &["heading"]);
        title.set_hexpand(true);
        head.append(&title);
        let more = icon_button("more", "More actions");
        more.set_valign(gtk::Align::Center);
        head.append(&more);
        root.append(&head);

        let body = vbox(8);
        body.add_css_class("inspector-body");
        let picture = gtk::Picture::builder()
            .can_shrink(true)
            .content_fit(gtk::ContentFit::Contain)
            .build();
        let frame = gtk::AspectFrame::builder()
            .ratio(1.)
            .obey_child(false)
            .height_request(240)
            .child(&picture)
            .build();
        body.append(&frame);
        let line = hbox(6);
        let title = label("Select a file", &["post-title"]);
        title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        title.set_selectable(true);
        line.append(&title);
        let external = icon_button("external", "View post in browser");
        line.append(&external);
        line.append(&gtk::Box::builder().hexpand(true).build());
        let star = gtk::ToggleButton::new();
        star.add_css_class("flat");
        star.add_css_class("star");
        line.append(&star);
        body.append(&line);
        let meta = label("", &["subtle"]);
        meta.set_wrap(true);
        body.append(&meta);
        let facts = vbox(8);
        body.append(&facts);

        let tags = vbox(0);
        tags.set_margin_top(4);
        let content = vbox(0);
        content.append(&body);
        content.append(&tags);
        let notes = vbox(6);
        notes.add_css_class("inspector-body");
        notes.append(&label("Note", &["nav-title"]));
        let note = gtk::TextView::builder()
            .wrap_mode(gtk::WrapMode::WordChar)
            .height_request(54)
            .accepts_tab(false)
            .css_classes(["note"])
            .build();
        note.update_property(&[gtk::accessible::Property::Label("Personal note")]);
        notes.append(&note);
        content.append(&notes);
        root.append(
            &gtk::ScrolledWindow::builder()
                .child(&content)
                .vexpand(true)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        );
        let foot = vbox(0);
        foot.add_css_class("add-tag");
        let add = gtk::Button::new();
        add.add_css_class("flat");
        let r = hbox(10);
        r.add_css_class("accent-text");
        r.append(&icon("plus"));
        r.append(&label("Add personal tag", &[]));
        add.set_child(Some(&r));
        let entry = gtk::Entry::builder()
            .placeholder_text("Personal tag")
            .visible(false)
            .build();
        entry.update_property(&[gtk::accessible::Property::Label("Personal tag")]);
        foot.append(&add);
        foot.append(&entry);
        root.append(&foot);
        Self {
            picture,
            frame,
            title,
            external,
            star,
            meta,
            facts,
            tags,
            more,
            note,
            noted: Default::default(),
            quiet: Cell::new(false),
            add,
            entry,
        }
    }
}

impl Explorer {
    pub fn install_inspector(&self) {
        let i = &self.inspector;
        let s = self.clone();
        i.star.connect_toggled(move |b| {
            if !s.inspector.quiet.get() {
                s.star(b.is_active());
            }
        });
        let s = self.clone();
        i.external.connect_clicked(move |_| s.open_post());
        let s = self.clone();
        i.add.connect_clicked(move |b| {
            b.set_visible(false);
            s.inspector.entry.set_visible(true);
            s.inspector.entry.grab_focus();
        });
        let s = self.clone();
        i.entry.connect_activate(move |e| {
            let name = e.text();
            e.set_text("");
            if name.trim().is_empty() {
                s.end_tag_entry();
            } else {
                s.tag(&name, true);
            }
        });
        let keys = gtk::EventControllerKey::new();
        let s = self.clone();
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                s.end_tag_entry();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        i.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let s = self.clone();
        focus.connect_leave(move |_| s.save_note());
        i.note.add_controller(focus);
        let s = self.clone();
        i.more.connect_clicked(move |b| {
            popup(b, s.item_menu());
        });
    }
    fn end_tag_entry(&self) {
        self.inspector.entry.set_visible(false);
        self.inspector.add.set_visible(true);
        self.inspector.add.grab_focus();
    }

    pub fn inspect(&self) {
        self.save_note();
        let i = &self.inspector;
        let row = self.current().and_then(|at| self.at(at));
        let many = self.selection.selection().size();
        let viewing = self.viewer.borrow().is_some();
        i.frame.set_visible(!viewing);
        self.preview(row.as_ref().filter(|_| !viewing));
        let s = self.clone();
        self.search.inspect(
            row.as_ref(),
            self.settings.borrow().tag_counts,
            Rc::new(move |name| s.tag(name, false)),
        );
        clear(&i.facts);
        for w in [
            i.star.upcast_ref::<gtk::Widget>(),
            i.note.upcast_ref(),
            i.add.upcast_ref(),
            i.entry.upcast_ref(),
        ] {
            w.set_sensitive(row.is_some());
        }
        let post = row.as_ref().and_then(|r| r.post.clone());
        i.external.set_visible(
            post.as_ref()
                .is_some_and(|p| p.account.starts_with("e621:")),
        );
        i.quiet.set(true);
        let on = row.as_ref().is_some_and(|r| r.starred);
        i.star.set_active(on);
        set_icon(
            &i.star,
            if on { "heart-filled" } else { "heart" },
            if on {
                "Remove from Favorites"
            } else {
                "Add to Favorites"
            },
        );
        i.quiet.set(false);
        let note = row.as_ref().map_or("", |r| &r.note);
        i.note.buffer().set_text(note);
        i.noted
            .replace(row.as_ref().map(|r| (r.id, r.note.clone())));
        let Some(row) = row else {
            i.title.set_label("Select a file");
            i.meta.set_label("");
            return;
        };
        let name = row.path.file_name().unwrap_or_default().to_string_lossy();
        i.title.set_label(
            &post
                .as_ref()
                .map_or_else(|| name.to_string(), |p| format!("#{}", p.id)),
        );
        i.title.set_tooltip_text(row.path.to_str());
        let ext = row.path.extension().unwrap_or_default().to_string_lossy();
        let mut parts = vec![ext.to_uppercase()];
        if many > 1 {
            parts.insert(0, format!("{many} selected, showing first"));
        }
        if row.missing {
            parts.push("Missing file".into());
        } else {
            parts.push(bytes(row.size));
        }
        if post.as_ref().is_some_and(|p| p.active == 0) {
            parts.push("Not a favorite on e621".into());
        }
        i.meta.set_label(&parts.join("   ·   "));
        if !row.missing {
            self.show_dimensions(&row, parts, 1 + (many > 1) as usize);
        }
        if let Some(post) = &post {
            for pool in &self.groups.borrow().pools {
                let Some(index) = pool.post_ids.iter().position(|&id| id == post.id) else {
                    continue;
                };
                let line = hbox(8);
                let name = label(&format!("Pool: {}", pool.name), &[]);
                name.set_hexpand(true);
                name.set_ellipsize(gtk::pango::EllipsizeMode::End);
                line.append(&name);
                let position = format!("{} of {}", index + 1, pool.post_ids.len());
                line.append(&label(&position, &["subtle"]));
                let open = gtk::Button::builder().child(&line).build();
                let tip = format!("Open pool: {} ({position})", pool.name);
                open.set_tooltip_text(Some(&tip));
                open.update_property(&[gtk::accessible::Property::Label(&tip)]);
                let (s, id, file) = (self.clone(), pool.id, row.id);
                open.connect_clicked(move |_| {
                    s.go(Page::Library(View::Pool(id)));
                    if let Some(at) = s.position(file) {
                        s.selection.select_item(at, true);
                        s.get::<gtk::GridView>("grid").scroll_to(
                            at,
                            gtk::ListScrollFlags::FOCUS,
                            None,
                        );
                    }
                });
                i.facts.append(&open);
            }
        }
        if row.manually_imported {
            let r = hbox(12);
            r.append(&label("Import method", &["subtle"]));
            let value = label("Manual", &[]);
            value.set_hexpand(true);
            value.set_xalign(1.);
            r.append(&value);
            i.facts.append(&r);
        }
        if viewing {
            let added = (row.added > 0)
                .then(|| {
                    glib::DateTime::from_unix_local(row.added)
                        .ok()?
                        .format("%e %b %Y")
                        .ok()
                })
                .flatten()
                .map_or("Before tracking".into(), |d| d.trim().to_owned());
            let score = post.as_ref().and_then(|p| p.score);
            for (k, v) in [
                ("File name", name.to_string()),
                ("Added", added),
                ("Score", score.map_or("–".into(), |n| format!("{n:+}"))),
                (
                    "Source",
                    if row.source() == "local" {
                        "Local import"
                    } else {
                        row.source()
                    }
                    .into(),
                ),
            ] {
                let r = hbox(12);
                r.append(&label(k, &["subtle"]));
                let v = label(&v, &[]);
                v.set_hexpand(true);
                v.set_xalign(1.);
                v.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                r.append(&v);
                i.facts.append(&r);
            }
            let buttons = hbox(8);
            buttons.set_homogeneous(true);
            let open = gtk::Button::with_label("Open folder");
            let s = self.clone();
            open.connect_clicked(move |_| s.open_folder());
            buttons.append(&open);
            if i.external.is_visible()
                && let Some(id) = post.as_ref().map(|p| p.id)
            {
                let view = gtk::Button::with_label("View post");
                let s = self.clone();
                view.connect_clicked(move |_| s.view_stashed_post(id));
                buttons.append(&view);
            }
            i.facts.append(&buttons);
        }
    }
    fn show_dimensions(&self, row: &Item, mut parts: Vec<String>, at: usize) {
        let (id, path) = (row.id, self.full_path(row));
        let s = self.clone();
        glib::spawn_future_local(async move {
            let size = gio::spawn_blocking(move || media::size(&path)).await;
            if let Ok(Some((w, h))) = size
                && s.current()
                    .and_then(|at| s.at(at))
                    .is_some_and(|r| r.id == id)
            {
                parts.insert(at, format!("{w} × {h}"));
                s.inspector.meta.set_label(&parts.join("   ·   "));
            }
        });
    }
    pub fn full_path(&self, row: &Item) -> PathBuf {
        self.root
            .borrow()
            .clone()
            .unwrap_or_default()
            .join(&row.path)
    }
    fn open_folder(&self) {
        if let Some(row) = self.current().and_then(|at| self.at(at)) {
            let file = gio::File::for_path(self.full_path(&row));
            let s = self.clone();
            gtk::FileLauncher::new(Some(&file)).open_containing_folder(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                move |r| {
                    if r.is_err() {
                        s.notice("The file manager could not open this folder");
                    }
                },
            );
        }
    }
    fn open_post(&self) {
        let post = self
            .current()
            .and_then(|at| self.at(at))
            .and_then(|r| r.post);
        if let Some(p) = post.filter(|p| p.account.starts_with("e621:")) {
            gtk::UriLauncher::new(&format!("https://e621.net/posts/{}", p.id)).launch(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                |_| {},
            );
        }
    }

    /// Write to the database first, then update the rows already on screen.
    fn edit<F>(&self, op: F, change: impl Fn(&Explorer, &mut Item) + 'static)
    where
        F: AsyncFnOnce(&library::Library, &[i64]) -> anyhow::Result<()> + Send + 'static,
    {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        let objects = self.chosen();
        if objects.is_empty() {
            return;
        }
        let ids: Vec<_> = objects.iter().map(item_id).collect();
        let s = self.clone();
        glib::spawn_future_local(async move {
            match engine::with(root, async move |db| op(db, &ids).await).await {
                Ok(()) => {
                    for o in &objects {
                        let row = o.downcast_ref::<glib::BoxedAnyObject>().unwrap();
                        change(&s, &mut row.borrow_mut::<Item>());
                    }
                    s.refilter();
                    s.recount();
                    s.inspect();
                }
                Err(e) => {
                    s.notice(&e);
                    s.inspect();
                }
            }
        });
    }
    pub fn star(&self, on: bool) {
        self.edit(
            async move |db, ids| db.star(ids, on).await,
            move |_, row| row.starred = on,
        );
    }
    pub fn tag(&self, text: &str, on: bool) {
        let Some(name) = library::organize::clean_tag(text) else {
            return self.notice("Use a tag without line breaks or a leading minus");
        };
        let tag = name.clone();
        self.edit(
            async move |db, ids| db.tag(ids, &name, on).await,
            move |s, row| {
                if row.tags.set("personal", &tag, on) {
                    s.search.adjust(&tag, if on { 1 } else { -1 });
                }
            },
        );
    }
    pub fn collect(&self, collection: i64, on: bool) {
        self.edit(
            async move |db, ids| db.collect(collection, ids, on).await,
            move |_, row| {
                row.collections.retain(|c| *c != collection);
                if on {
                    row.collections.push(collection);
                }
            },
        );
    }
    /// Notes belong to the file they were typed for, even if selection moved on.
    pub fn save_note(&self) {
        let buffer = self.inspector.note.buffer();
        let text = buffer
            .text(&buffer.start_iter(), &buffer.end_iter(), false)
            .trim()
            .to_owned();
        let Some((id, old)) = self.inspector.noted.borrow().clone() else {
            return;
        };
        let Some(root) = self.root.borrow().clone().filter(|_| text != old) else {
            return;
        };
        self.inspector.noted.replace(Some((id, text.clone())));
        for o in self.all() {
            let row = o.downcast_ref::<glib::BoxedAnyObject>().unwrap();
            if row.borrow::<Item>().id == id {
                row.borrow_mut::<Item>().note = text.clone();
                break;
            }
        }
        let s = self.clone();
        glib::spawn_future_local(async move {
            if let Err(e) = engine::with(root, async move |db| db.note(id, &text).await).await {
                s.notice(&e);
            }
        });
    }

    pub fn item_menu(&self) -> Vec<Choice> {
        let rows: Vec<Item> = self.chosen().iter().map(item).collect();
        let Some(first) = rows.first() else {
            return vec![("", "Select a file first".into(), Box::new(|| {}))];
        };
        let act = |f: Box<dyn Fn(&Explorer)>| -> Box<dyn Fn()> {
            let s = self.clone();
            Box::new(move || f(&s))
        };
        let on = !rows.iter().all(|r| r.starred);
        let mut menu: Vec<Choice> = vec![
            (
                if on { "heart" } else { "heart-filled" },
                if on {
                    "Add to Favorites"
                } else {
                    "Remove from Favorites"
                }
                .into(),
                act(Box::new(move |s| s.star(on))),
            ),
            ("copy", "Copy file".into(), act(Box::new(|s| s.copy_file()))),
            (
                "bookmark",
                "Write tags into file".into(),
                act(Box::new(|s| s.write_tags())),
            ),
            (
                "info",
                "File metadata…".into(),
                act(Box::new(|s| s.show_metadata())),
            ),
            (
                "folder",
                "Open folder".into(),
                act(Box::new(|s| s.open_folder())),
            ),
        ];
        if first.kind() == library::Kind::Image && !first.missing {
            menu.insert(
                1,
                (
                    "copy",
                    "Copy image".into(),
                    act(Box::new(|s| s.copy_image())),
                ),
            );
        }
        if first
            .post
            .as_ref()
            .is_some_and(|p| p.account.starts_with("e621:"))
        {
            menu.push((
                "external",
                "View post".into(),
                act(Box::new(|s| s.open_post())),
            ));
        }
        menu.push(("", "Collections".into(), Box::new(|| {})));
        for c in self.groups.borrow().collections.iter() {
            let (id, inside) = (c.id, rows.iter().all(|r| r.collections.contains(&c.id)));
            menu.push((
                if inside { "check" } else { "folder" },
                c.name.clone(),
                act(Box::new(move |s| s.collect(id, !inside))),
            ));
        }
        menu.push((
            "plus",
            "New collection…".into(),
            act(Box::new(|s| s.new_collection(true))),
        ));
        menu
    }
}

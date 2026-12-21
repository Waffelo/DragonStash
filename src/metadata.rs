//! Copying a file to the clipboard and showing what is written inside it.
use super::*;
use std::path::Path;

/// Largest file read into memory for these actions.
const LIMIT: u64 = 128 << 20;

fn load(path: &Path) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(path.metadata()?.len() <= LIMIT, "This file is too large");
    Ok(std::fs::read(path)?)
}
/// PNG is the one format chats and browsers reliably accept.
fn png(path: &Path) -> anyhow::Result<glib::Bytes> {
    let data = load(path)?;
    if embed::kind(&data) == Some(embed::Kind::Png) {
        return Ok(glib::Bytes::from_owned(data));
    }
    Ok(viewer::texture(&media::decode(path, 4096)?).save_to_png_bytes())
}

impl Explorer {
    fn one(&self) -> Option<(Item, PathBuf)> {
        let row = self.chosen().first().map(item)?;
        let path = self.full_path(&row);
        Some((row, path))
    }
    pub fn copy_image(&self) {
        let Some((row, path)) = self.one() else {
            return;
        };
        if row.missing {
            return self.notice("This file is missing");
        }
        if row.kind() != library::Kind::Image {
            return self.copy_file();
        }
        let s = self.clone();
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || png(&path)).await {
                Ok(Ok(bytes)) => {
                    let content = gdk::ContentProvider::for_bytes("image/png", &bytes);
                    s.to_clipboard(&content, "Image copied");
                }
                Ok(Err(e)) => s.notice(&format!("{e:#}")),
                Err(_) => s.notice("The image could not be copied"),
            }
        });
    }
    /// All selected files, for file managers and apps that accept uploads.
    pub fn copy_file(&self) {
        let files: Vec<_> = self
            .chosen()
            .iter()
            .map(item)
            .filter(|r| !r.missing)
            .map(|r| gio::File::for_path(self.full_path(&r)))
            .collect();
        if files.is_empty() {
            return self.notice("This file is missing");
        }
        let text = match files.len() {
            1 => "File copied".to_owned(),
            n => format!("{} files copied", thousands(n)),
        };
        let list = gdk::FileList::from_array(&files);
        let content = gdk::ContentProvider::for_value(&list.to_value());
        self.to_clipboard(&content, &text);
    }
    fn to_clipboard(&self, content: &gdk::ContentProvider, done: &str) {
        let window = self.get::<adw::ApplicationWindow>("window");
        match window.clipboard().set_content(Some(content)) {
            Ok(()) => self.notice(done),
            Err(_) => self.notice("The clipboard is not available"),
        }
    }

    /// Put the library's tags inside the selected files themselves.
    pub fn write_tags(&self) {
        let ids: Vec<i64> = self.chosen().iter().map(item_id).collect();
        if !ids.is_empty() {
            self.run_task(engine::Task::Embed(Some(ids)));
        }
    }
    pub fn show_metadata(&self) {
        let Some((row, path)) = self.one() else {
            return;
        };
        if row.missing {
            return self.notice("This file is missing");
        }
        let s = self.clone();
        glib::spawn_future_local(async move {
            let found = gio::spawn_blocking(move || embed::read(&load(&path)?)).await;
            let found =
                found.unwrap_or_else(|_| Err(anyhow::anyhow!("The file could not be read")));
            s.metadata_dialog(&row, found);
        });
    }
    pub fn metadata_dialog(
        &self,
        row: &Item,
        found: anyhow::Result<Option<embed::Found>>,
    ) -> adw::Dialog {
        let body = vbox(8);
        body.add_css_class("page-body");
        let (text, class, found) = match found {
            Err(e) => (format!("{e:#}"), "subtle", None),
            Ok(None) => ("This file has no embedded metadata.".into(), "subtle", None),
            Ok(Some(f)) if f.program.is_none() => (
                "This file has metadata from another program, but no DragonStash tags.".into(),
                "subtle",
                Some(f),
            ),
            Ok(Some(f)) => {
                let mut library = row.tags.list();
                library.retain(|t| t.0 != "personal");
                let mut inside: Vec<_> = f
                    .tags
                    .iter()
                    .map(|(group, name)| (group.as_str(), name.as_str()))
                    .filter(|t| t.0 != "personal")
                    .collect();
                inside.sort_unstable();
                if inside == library {
                    (
                        "The tags in this file match your library.".into(),
                        "good",
                        Some(f),
                    )
                } else {
                    (
                        "The tags in this file differ from your library.".into(),
                        "bad",
                        Some(f),
                    )
                }
            }
        };
        let status = label(&text, &[class]);
        status.set_wrap(true);
        body.append(&status);
        let write = gtk::Button::with_label("Write tags into this file");
        write.set_halign(gtk::Align::Start);
        write.set_visible(class != "good");
        body.append(&write);
        if let Some(f) = found {
            let g = card(&body, "Details");
            let fact = |name: &str, value: &str| {
                let l = label(value, &["subtle"]);
                l.set_selectable(true);
                l.set_wrap(true);
                l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                l.set_hexpand(true);
                l.set_xalign(1.);
                row_of(&g, name, &l);
            };
            for (name, value) in [
                ("Program", &f.program),
                ("Post", &f.post),
                ("Source", &f.link),
                ("Original checksum", &f.checksum),
            ] {
                if let Some(value) = value {
                    fact(name, value);
                }
            }
            let mut groups: Vec<&str> = f.tags.iter().map(|t| t.0.as_str()).collect();
            groups.dedup();
            for group in groups {
                let names: Vec<_> = f
                    .tags
                    .iter()
                    .filter(|t| t.0 == group)
                    .map(|t| t.1.as_str())
                    .collect();
                fact(
                    &(group[..1].to_uppercase() + &group[1..]),
                    &names.join(", "),
                );
            }
            if !f.keywords.is_empty() {
                fact("Keywords for other apps", &f.keywords.join(", "));
            }
            let raw = gtk::TextView::builder()
                .editable(false)
                .monospace(true)
                .wrap_mode(gtk::WrapMode::WordChar)
                .css_classes(["note"])
                .build();
            raw.buffer().set_text(&f.raw);
            raw.update_property(&[gtk::accessible::Property::Label("Raw metadata")]);
            let raw = gtk::ScrolledWindow::builder()
                .child(&raw)
                .min_content_height(180)
                .build();
            body.append(
                &gtk::Expander::builder()
                    .label("Raw metadata")
                    .child(&raw)
                    .build(),
            );
        }
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(
            &gtk::ScrolledWindow::builder()
                .child(&body)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .build(),
        ));
        let dialog = adw::Dialog::builder()
            .title("File metadata")
            .content_width(560)
            .child(&view)
            .build();
        let (s, d, id) = (self.clone(), dialog.clone(), row.id);
        write.connect_clicked(move |_| {
            d.close();
            s.run_task(engine::Task::Embed(Some(vec![id])));
        });
        dialog.present(Some(&self.get::<adw::ApplicationWindow>("window")));
        dialog
    }
}
fn row_of(card: &gtk::Box, title: &str, value: &gtk::Label) {
    row(card, title, "", value);
}

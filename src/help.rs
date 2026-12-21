//! On-demand summaries. Diagnostics contain only build and runtime details.
use super::*;
use library::{Kind, organize::now};

fn fact(group: &gtk::Box, name: &str, value: &str) {
    row(group, name, "", &label(value, &["subtle"]));
}

impl Explorer {
    fn help_dialog(&self, title: &str, page: &gtk::ScrolledWindow, height: i32) {
        let view = adw::ToolbarView::new();
        view.add_top_bar(&adw::HeaderBar::new());
        view.set_content(Some(page));
        let dialog = adw::Dialog::builder()
            .title(title)
            .content_width(520)
            .content_height(height)
            .child(&view)
            .build();
        // Start at the content, rather than scrolling to an action at its bottom.
        page.set_focusable(true);
        dialog.set_focus(Some(page));
        dialog.present(Some(&self.get::<adw::ApplicationWindow>("window")));
    }

    pub fn shortcut_help(&self) {
        self.help_dialog("Keyboard shortcuts", &preferences::shortcuts(), 580);
    }

    pub fn about(&self) {
        let (page, main, side) = columns();
        side.set_visible(false);
        let logo =
            gtk::Picture::for_resource("/io/github/dragonstash/DragonStash/branding/logo.png");
        logo.set_can_shrink(true);
        logo.set_content_fit(gtk::ContentFit::Contain);
        logo.set_height_request(240);
        logo.set_alternative_text(Some("DragonStash — a dragon resting on a pile of gold"));
        main.append(&logo);
        let group = card(&main, "Local media library and e621 archive");
        fact(&group, "Version", env!("CARGO_PKG_VERSION"));
        fact(&group, "License", env!("CARGO_PKG_LICENSE"));
        let system = card(&main, "Diagnostics");
        let mut report = format!("DragonStash {}", env!("CARGO_PKG_VERSION"));
        for (name, value) in [
            ("Platform", format!("Linux · {}", std::env::consts::ARCH)),
            (
                "Flatpak",
                if std::path::Path::new("/.flatpak-info").exists() {
                    "Yes"
                } else {
                    "No"
                }
                .into(),
            ),
            (
                "GTK",
                format!(
                    "{}.{}.{}",
                    gtk::major_version(),
                    gtk::minor_version(),
                    gtk::micro_version()
                ),
            ),
            (
                "Libadwaita",
                format!(
                    "{}.{}.{}",
                    adw::major_version(),
                    adw::minor_version(),
                    adw::micro_version()
                ),
            ),
            ("GStreamer", gst::version_string().to_string()),
        ] {
            fact(&system, name, &value);
            report.push_str(&format!("\n{name}: {value}"));
        }
        let copy = gtk::Button::with_label("Copy diagnostics");
        copy.connect_clicked(move |b| {
            b.clipboard().set_text(&report);
            b.set_label("Copied");
        });
        row(
            &system,
            "For bug reports",
            "Copies the version and system details above.",
            &copy,
        );
        self.help_dialog("About DragonStash", &page, 600);
    }

    pub fn statistics(&self) {
        let mut media = [("Images", 0u64, 0u64), ("GIFs", 0, 0), ("Videos", 0, 0)];
        let (mut missing, mut recent, mut favorites, mut notes) = (0u64, 0u64, 0u64, 0u64);
        let time = now();
        for obj in self.all() {
            let item = obj
                .downcast_ref::<glib::BoxedAnyObject>()
                .unwrap()
                .borrow::<Item>();
            recent += u64::from(View::Recent.accepts(&item, time));
            favorites += u64::from(item.starred);
            notes += u64::from(!item.note.trim().is_empty());
            if item.missing {
                missing += 1;
                continue;
            }
            let index = match item.kind() {
                Kind::Image => 0,
                Kind::Gif => 1,
                Kind::Video => 2,
            };
            media[index].1 += 1;
            media[index].2 += item.size;
        }
        let (page, main, side) = columns();
        side.set_visible(false);
        let group = card(&main, "Entire stash");
        let available: u64 = media.iter().map(|m| m.1).sum();
        for (name, count) in [
            ("Total items", available + missing),
            ("Added in the last 7 days", recent),
            ("Favorites", favorites),
            ("With notes", notes),
            ("Collections", self.groups.borrow().collections.len() as u64),
            ("Missing files", missing),
        ] {
            fact(&group, name, &thousands(count));
        }
        let group = card(&main, "Available files");
        for (name, count, size) in media {
            fact(
                &group,
                name,
                &format!("{}  ·  {}", thousands(count), bytes(size)),
            );
        }
        fact(
            &group,
            "Total size",
            &bytes(media.iter().map(|m| m.2).sum()),
        );
        self.help_dialog("Stash statistics", &page, 700);
    }
}

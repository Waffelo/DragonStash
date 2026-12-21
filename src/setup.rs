//! First steps for an empty stash.
use super::*;
use crate::preferences::LAYOUTS;

impl Explorer {
    pub fn show_setup(&self) {
        let page = self.get::<gtk::Box>("setup_page");
        clear(&page);
        let action = |text: &str, run: fn(&Explorer)| {
            let b = gtk::Button::with_label(text);
            let s = self.clone();
            b.connect_clicked(move |_| run(&s));
            b
        };
        let done = action("Open library", |s| s.go(Page::Library(View::All)));
        page.append(&heading("Set up your stash", &[&done]));
        let (body, main, side) = columns();
        side.set_visible(false);
        page.append(&body);

        main.append(&mascot(
            if self.model.n_items() > 0 {
                Pose::Found
            } else {
                Pose::Waiting
            },
            120,
        ));
        let g = card(&main, "Add your files");
        let account = self.groups.borrow().accounts.first().cloned();
        if let Some(a) = account {
            let name = if a.remote { a.source } else { a.name };
            row(
                &g,
                &format!("Connected to {name}"),
                "Choose filters, then start the first sync.",
                &action("Continue to sync", |s| s.go(Page::Sync)),
            );
        } else {
            row(
                &g,
                "Connect e621",
                "Optional. Connect to download favorites, or import files to use DragonStash offline.",
                &action("Add account…", |s| s.edit_account(None)),
            );
        }
        row(
            &g,
            "Restore a backup",
            "Brings back tags, notes, collections and history. The next sync downloads missing files.",
            &action("Choose backup…", Explorer::restore_backup),
        );
        row(
            &g,
            "Import files",
            "Copies images and videos into this stash.",
            &action("Import files…", Explorer::import),
        );

        let c = self.settings.borrow().clone();
        let g = card(&main, "Important settings");
        row(
            &g,
            "Theme",
            "",
            &choice(
                &["Dark", "Light", "System"],
                c.theme,
                self.set(|c, v| c.theme = v),
            ),
        );
        row(
            &g,
            "Blur thumbnails",
            "Ratings are known for downloaded posts only.",
            &choice(
                &["Never", "Questionable and explicit", "Everything"],
                c.blur,
                self.set(|c, v| c.blur = v),
            ),
        );
        row(
            &g,
            "Hide media when unfocused",
            "Blurs every preview while another window is active.",
            &toggle(c.hide_unfocused, self.set(|c, v| c.hide_unfocused = v)),
        );
        row(
            &g,
            "Autoplay GIFs and videos",
            "Muted, up to 8 visible tiles at a time. Uses more power.",
            &toggle(c.autoplay, self.set(|c, v| c.autoplay = v)),
        );
        row(
            &g,
            "Download quality",
            "Samples are used only where the provider supplies a checksum.",
            &choice(
                &["Original", "Sample if available"],
                c.files.sample as u32,
                self.set(|c, v| c.files.sample = v == 1),
            ),
        );
        let template = if c.files.template.is_empty() {
            "{id} - {artist}.{ext}".to_owned()
        } else {
            c.files.template.clone()
        };
        let (folder, name) = template
            .rfind('/')
            .map_or(("", template.as_str()), |i| template.split_at(i + 1));
        let mut layouts = vec!["Flat", "By artist", "By date", "By year and artist"];
        let at = LAYOUTS.iter().position(|l| *l == folder);
        if at.is_none() {
            layouts.push("Custom");
        }
        let name = name.to_owned();
        row(
            &g,
            "Folder layout",
            "How downloaded files are sorted inside the stash.",
            &choice(
                &layouts,
                at.unwrap_or(4) as u32,
                self.set(move |c, v| {
                    if let Some(folder) = LAYOUTS.get(v as usize) {
                        c.files.template = format!("{folder}{name}");
                    }
                }),
            ),
        );
        let profile = c.profile_index();
        let mut profiles = vec!["Power saver", "Balanced", "Performance"];
        if profile.is_none() {
            profiles.push("Custom");
        }
        row(
            &g,
            "Performance",
            "Limits for memory, disk cache and background work.",
            &choice(
                &profiles,
                profile.unwrap_or(3),
                self.set(|c, v| {
                    if v < 3 {
                        *c = c.with_profile(v);
                    }
                }),
            ),
        );
        let note = label(
            "Change these options later in Preferences. Press F1 for shortcuts or use the main menu to return to setup.",
            &["subtle"],
        );
        note.set_wrap(true);
        main.append(&note);
    }
}

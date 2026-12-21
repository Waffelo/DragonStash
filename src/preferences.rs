//! Saved settings, the generated theme and the Preferences page.
use crate::{
    Explorer, engine,
    library::sync::{Options, Sidecar},
    scheduler::Pool,
    sidebar::Section,
    widgets::*,
};
use adw::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

const MIB: usize = 1024 * 1024;
const GIB: u64 = 1024 * MIB as u64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub ram: usize,
    pub viewer_ram: usize,
    pub disk: u64,
    pub workers: usize,
    pub rows: usize,
    pub neighbors: usize,
    pub hover: bool,
    pub hover_ms: u64,
    pub progressive: bool,
    pub adaptive: bool,
    pub idle: bool,
    pub hardware: bool,
    /// Viewer loudness in percent.
    pub volume: u32,
    pub muted: bool,
    /// Dark, light, or follow the desktop.
    pub theme: u32,
    pub comfortable: bool,
    pub corners: u32,
    pub tile: i32,
    pub gap: i32,
    pub autoplay: bool,
    pub filenames: bool,
    pub tag_counts: bool,
    pub accent: u32,
    pub list: bool,
    pub sort: u32,
    pub sidebar_order: Vec<Section>,
    pub collapsed: Vec<Section>,
    /// Never, questionable and explicit, or everything.
    pub blur: u32,
    pub hide_unfocused: bool,
    pub disk_cache: bool,
    pub reopen: bool,
    pub last_stash: Option<PathBuf>,
    /// File rules for future downloads. Filters belong to each account.
    pub files: Options,
}

pub const LAYOUTS: [&str; 4] = ["", "{artist}/", "{year}/{month}/", "{year}/{artist}/"];
pub const ACCENTS: [&str; 6] = [
    "#ff8a3d", "#f5c451", "#6fcb97", "#62a8f0", "#b197fc", "#f08490",
];

impl Default for Settings {
    fn default() -> Self {
        Self::profile(1)
    }
}

impl Settings {
    fn profile(index: u32) -> Self {
        let (ram, disk, workers, rows, neighbors, hover) = match index {
            0 => (128, 2, 1, 1, 1, false),
            2 => (512, 15, 4, 6, 4, true),
            _ => (256, 5, 2, 3, 2, true),
        };
        Self {
            ram: ram * MIB,
            viewer_ram: ram * 2 * MIB,
            disk: disk * GIB,
            workers,
            rows,
            neighbors,
            hover,
            hover_ms: 400,
            progressive: true,
            adaptive: true,
            idle: false,
            hardware: true,
            volume: 80,
            muted: false,
            theme: 0,
            comfortable: false,
            corners: 0,
            tile: 172,
            gap: 4,
            autoplay: false,
            filenames: false,
            tag_counts: true,
            accent: 0,
            list: false,
            sort: 0,
            sidebar_order: Section::ALL.to_vec(),
            collapsed: Vec::new(),
            blur: 0,
            hide_unfocused: false,
            disk_cache: true,
            reopen: true,
            last_stash: None,
            files: Options::default(),
        }
    }
    /// Apply only the performance part of a profile.
    pub fn with_profile(&self, index: u32) -> Self {
        let p = Self::profile(index);
        Self {
            ram: p.ram,
            viewer_ram: p.viewer_ram,
            disk: p.disk,
            workers: p.workers,
            rows: p.rows,
            progressive: p.progressive,
            adaptive: p.adaptive,
            idle: p.idle,
            ..self.clone()
        }
    }
    pub fn profile_index(&self) -> Option<u32> {
        (0..3).find(|&i| *self == self.with_profile(i))
    }
    pub fn disk_budget(&self) -> u64 {
        if self.disk_cache { self.disk } else { 0 }
    }

    /// Named colors and sizes consumed by style.css.
    pub fn css(&self, dark: bool) -> String {
        let accent = ACCENTS[self.accent as usize];
        let colors = if dark {
            [
                ("bg", "#171717"),
                ("head", "#292929"),
                ("panel", "#1d1d1d"),
                ("card", "#222222"),
                ("raised", "#2b2b2b"),
                ("field", "#333333"),
                ("tile", "#262626"),
                ("line", "#333333"),
                ("text", "#eeeeee"),
                ("dim", "#a3a3a3"),
                ("good", "#78d6a0"),
                ("bad", "#f08a84"),
                ("viewer", "#111111"),
            ]
        } else {
            [
                ("bg", "#f7f7f7"),
                ("head", "#ebebeb"),
                ("panel", "#f0f0f0"),
                ("card", "#ffffff"),
                ("raised", "#e4e4e4"),
                ("field", "#ffffff"),
                ("tile", "#dedede"),
                ("line", "#d2d2d2"),
                ("text", "#1c1c1c"),
                ("dim", "#5e5e5e"),
                ("good", "#19713f"),
                ("bad", "#b3261e"),
                ("viewer", "#dddddd"),
            ]
        };
        let mut css = format!(
            "@define-color ds_accent {accent};\n:root {{--accent-bg-color:{accent}; --accent-fg-color:#171717; --accent-color:{accent};}}\n"
        );
        for (name, value) in colors {
            css.push_str(&format!("@define-color ds_{name} {value};\n"));
        }
        // Sizes are substituted because GTK 4.14 has no CSS variables.
        css.push_str(
            &include_str!("../data/style.css")
                .replace("@ds_rowpx", if self.comfortable { "40px" } else { "32px" })
                .replace(
                    "@ds_settingpx",
                    if self.comfortable { "60px" } else { "51px" },
                )
                .replace("@ds_gappx", &format!("{}px", self.gap as f32 / 2.))
                .replace("@ds_cornerpx", &format!("{}px", self.corners)),
        );
        css
    }

    fn bounded(mut self) -> Self {
        self.ram = self.ram.min(2048 * MIB);
        self.viewer_ram = self.viewer_ram.min(3072 * MIB);
        self.disk = self.disk.min(256 * GIB);
        self.workers = self.workers.clamp(1, 8);
        self.rows = self.rows.min(16);
        self.neighbors = self.neighbors.min(12);
        self.hover_ms = self.hover_ms.clamp(100, 3000);
        self.volume = self.volume.min(100);
        self.theme = self.theme.min(2);
        self.accent = self.accent.min(ACCENTS.len() as u32 - 1);
        self.corners = self.corners.min(24);
        self.tile = self.tile.clamp(96, 360);
        self.gap = self.gap.clamp(0, 24);
        self.sort = self.sort.min(4);
        self.blur = self.blur.min(2);
        // Preserve the saved order and append any newly introduced sections.
        let mut order = Vec::new();
        for section in self.sidebar_order.into_iter().chain(Section::ALL) {
            if !order.contains(&section) {
                order.push(section);
            }
        }
        self.sidebar_order = order;
        self
    }
}

fn path() -> PathBuf {
    // Tests drive the real window and must never touch the user's settings.
    if cfg!(test) {
        return std::env::temp_dir().join(format!(
            "dragonstash-test-{}/preferences.json",
            std::process::id()
        ));
    }
    glib::user_config_dir().join("dragonstash/preferences.json")
}

fn read(path: &Path) -> Settings {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Settings>(&bytes).ok())
        .unwrap_or_default()
        .bounded()
}

pub fn load() -> Settings {
    read(&path())
}

fn save(path: &Path, settings: &Settings) -> anyhow::Result<()> {
    let dir = path.parent().expect("settings path has a parent");
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(tmp.as_file_mut(), settings)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

impl Explorer {
    /// Apply a change now and save it shortly after the last one.
    pub fn configure(&self, change: impl FnOnce(&mut Settings)) {
        let old = self.settings.borrow().clone();
        let mut next = old.clone();
        change(&mut next);
        let next = next.bounded();
        if next == old {
            return;
        }
        self.settings.replace(next.clone());
        self.apply_settings(Some(&old));
        let serial = self.saves.get() + 1;
        self.saves.set(serial);
        let s = self.clone();
        glib::timeout_add_local_once(std::time::Duration::from_millis(400), move || {
            if s.saves.get() == serial {
                s.save_settings();
            }
        });
    }
    fn save_settings(&self) {
        let settings = self.settings.borrow().clone();
        let s = self.clone();
        glib::spawn_future_local(async move {
            let saved = gio::spawn_blocking(move || save(&path(), &settings)).await;
            if !matches!(saved, Ok(Ok(()))) {
                s.notice("Preferences could not be saved");
            }
        });
    }
    /// Changes inside the debounce window still reach disk on close.
    pub fn flush_settings(&self) {
        if self.saves.get() > 0 {
            let _ = save(&path(), &self.settings.borrow());
        }
    }
    pub fn apply_settings(&self, old: Option<&Settings>) {
        let s = self.settings.borrow().clone();
        self.pool.configure(&s);
        adw::StyleManager::default().set_color_scheme(match s.theme {
            0 => adw::ColorScheme::ForceDark,
            1 => adw::ColorScheme::ForceLight,
            _ => adw::ColorScheme::Default,
        });
        // The footer slider follows changes made elsewhere.
        let mut child = self.get::<gtk::Box>("size_box").first_child();
        while let Some(w) = child {
            if let Some(scale) = w.downcast_ref::<gtk::Scale>() {
                scale.set_value(s.tile as f64);
            }
            child = w.next_sibling();
        }
        // Volume keys and sidebar actions must not invalidate every widget.
        if old.is_none_or(|o| {
            (o.theme, o.accent, o.comfortable, o.gap, o.corners)
                != (s.theme, s.accent, s.comfortable, s.gap, s.corners)
        }) {
            self.restyle();
        }
        if old.is_none_or(|o| {
            (o.tile, o.list, o.filenames, o.blur) != (s.tile, s.list, s.filenames, s.blur)
        }) {
            self.retile();
        }
        if old.is_none_or(|o| o.sort != s.sort) {
            self.resort();
        }
        if old.is_none_or(|o| (o.tile, o.gap) != (s.tile, s.gap)) {
            self.resize_online();
        }
        if old.is_none_or(|o| o.tag_counts != s.tag_counts) {
            self.inspect();
        }
        if old.is_some_and(|o| o.disk_cache && !s.disk_cache) {
            self.clear_online();
        }
        self.stop_hover();
        self.schedule();
    }
    pub fn restyle(&self) {
        let dark = adw::StyleManager::default().is_dark();
        self.css.load_from_string(&self.settings.borrow().css(dark));
        let window = self.get::<adw::ApplicationWindow>("window");
        if dark {
            window.remove_css_class("light");
        } else {
            window.add_css_class("light");
        }
    }

    pub fn show_preferences(&self, tab: usize) {
        let page = self.get::<gtk::Box>("preferences_page");
        clear(&page);
        let defaults = gtk::Button::with_label("Restore defaults");
        page.append(&heading("Preferences", &[&defaults]));
        let current = Rc::new(Cell::new(tab));
        let s = self.clone();
        let at = current.clone();
        defaults.connect_clicked(move |_| {
            let (a, at) = (s.clone(), at.clone());
            confirm(
                &s.get::<adw::ApplicationWindow>("window"),
                "Restore defaults?",
                "This resets all preference tabs, including privacy and file naming. Your stash, accounts and personal tags are kept.",
                "Restore",
                move || {
                    a.configure(|c| {
                        *c = Settings {
                            last_stash: c.last_stash.clone(),
                            ..Settings::default()
                        }
                    });
                    a.show_preferences(at.get());
                },
            );
        });
        let names = [
            "Appearance",
            "Storage & files",
            "Playback",
            "Performance",
            "Privacy",
            "Shortcuts",
        ];
        let (bar, buttons) = tabs(&names, tab);
        page.append(&bar);
        let stack = gtk::Stack::new();
        stack.set_vhomogeneous(false);
        page.append(&stack);
        let disk_cache = toggle(
            self.settings.borrow().disk_cache,
            self.set(|c, v| c.disk_cache = v),
        );
        let pages = [
            self.appearance(),
            self.storage(),
            self.playback(),
            self.performance(&disk_cache),
            self.privacy(&disk_cache),
            shortcuts(),
        ];
        for (i, (button, child)) in buttons.iter().zip(pages).enumerate() {
            stack.add_named(&child, Some(names[i]));
            let (stack, at) = (stack.clone(), current.clone());
            button.connect_toggled(move |b| {
                if b.is_active() {
                    stack.set_visible_child_name(names[i]);
                    at.set(i);
                }
            });
        }
        stack.set_visible_child_name(names[tab]);
    }

    pub fn set<T: 'static>(&self, apply: impl Fn(&mut Settings, T) + 'static) -> Box<dyn Fn(T)> {
        let s = self.clone();
        Box::new(move |value| s.configure(|c| apply(c, value)))
    }

    fn appearance(&self) -> gtk::ScrolledWindow {
        let c = self.settings.borrow().clone();
        let (page, main, side) = columns();
        let g = card(&main, "Interface");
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
            "Density",
            "Sets the height of navigation and list rows.",
            &choice(
                &["Compact", "Comfortable"],
                c.comfortable as u32,
                self.set(|c, v| c.comfortable = v == 1),
            ),
        );
        const CORNERS: [u32; 3] = [0, 4, 10];
        row(
            &g,
            "Thumbnail corners",
            "",
            &choice(
                &["Square", "Soft", "Round"],
                CORNERS.iter().position(|&v| v >= c.corners).unwrap_or(2) as u32,
                self.set(|c, v: u32| c.corners = CORNERS[v as usize]),
            ),
        );
        let g = card(&main, "Stash Explorer");
        row(
            &g,
            "Thumbnail size",
            "",
            &number(
                c.tile as f64,
                96.,
                360.,
                4.,
                self.set(|c, v| c.tile = v as i32),
            ),
        );
        row(
            &g,
            "Gap between thumbnails",
            "",
            &number(c.gap as f64, 0., 24., 2., self.set(|c, v| c.gap = v as i32)),
        );
        row(
            &g,
            "Autoplay GIFs and videos",
            "Muted, up to 8 visible tiles at a time. Uses more power.",
            &toggle(c.autoplay, self.set(|c, v| c.autoplay = v)),
        );
        row(
            &g,
            "Show filenames",
            "",
            &toggle(c.filenames, self.set(|c, v| c.filenames = v)),
        );
        row(
            &g,
            "Show tag counts",
            "",
            &toggle(c.tag_counts, self.set(|c, v| c.tag_counts = v)),
        );

        side.append(&label("Live preview", &["section-title"]));
        let preview = vbox(0);
        preview.add_css_class("side-card");
        preview.append(&self.live_preview());
        side.append(&preview);
        side.append(&label("Accent color", &["section-title"]));
        let colors = hbox(12);
        for (i, color) in ACCENTS.iter().enumerate() {
            let b = gtk::Button::new();
            b.add_css_class("swatch");
            let name = ["Orange", "Yellow", "Green", "Blue", "Purple", "Pink"][i];
            b.set_tooltip_text(Some(name));
            b.update_property(&[gtk::accessible::Property::Label(name)]);
            let css = gtk::CssProvider::new();
            css.load_from_string(&format!("button {{background:{color};}}"));
            #[allow(deprecated)]
            b.style_context()
                .add_provider(&css, gtk::STYLE_PROVIDER_PRIORITY_USER);
            if i as u32 == c.accent {
                b.set_child(Some(&icon("check")));
            }
            let s = self.clone();
            b.connect_clicked(move |_| {
                s.configure(|c| c.accent = i as u32);
                s.show_preferences(0);
            });
            colors.append(&b);
        }
        side.append(&colors);
        page
    }

    fn storage(&self) -> gtk::ScrolledWindow {
        let c = self.settings.borrow().clone();
        let root = self.root.borrow().clone();
        let (page, main, side) = columns();
        let g = card(&main, "Library");
        let open = gtk::Button::with_label("Choose folder…");
        let s = self.clone();
        open.connect_clicked(move |_| s.choose_stash());
        let place = root
            .as_ref()
            .map_or("No stash open".into(), |r| r.display().to_string());
        row(&g, "Stash folder", &place, &open);
        row(
            &g,
            "Reopen at startup",
            "",
            &toggle(c.reopen, self.set(|c, v| c.reopen = v)),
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
        row(
            &g,
            "Duplicate files",
            "",
            &label("Reuse verified copy", &["subtle"]),
        );

        let g = card(&main, "File organization");
        const NAMES: [&str; 4] = [
            "{id} - {artist}",
            "{id}",
            "{artist} - {id}",
            "{id} - {artist} - {tags}",
        ];
        let template = if c.files.template.is_empty() {
            "{id} - {artist}.{ext}"
        } else {
            &c.files.template
        };
        let (layout, name) = template
            .rfind('/')
            .map_or(("", template), |i| template.split_at(i + 1));
        let name = name.trim_end_matches(".{ext}");
        let layout_at = LAYOUTS.iter().position(|l| *l == layout);
        let name_at = NAMES.iter().position(|n| *n == name);
        let custom = gtk::Entry::builder().text(template).width_chars(28).build();
        let example = label("", &["subtle"]);
        example.set_wrap(true);
        example.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        let folders = choice(
            &[
                "Flat",
                "By artist",
                "By date",
                "By year and artist",
                "Custom",
            ],
            layout_at.unwrap_or(4) as u32,
            |_| {},
        );
        let names = choice(
            &[
                "{id} - {artist}",
                "{id}",
                "{artist} - {id}",
                "{id} - {artist} - {tags}",
                "Custom",
            ],
            name_at.unwrap_or(4) as u32,
            |_| {},
        );
        for d in [&folders, &names] {
            let (f, n, entry) = (folders.clone(), names.clone(), custom.clone());
            d.connect_selected_notify(move |_| {
                if let (Some(l), Some(n)) = (
                    LAYOUTS.get(f.selected() as usize),
                    NAMES.get(n.selected() as usize),
                ) {
                    entry.set_text(&format!("{l}{n}.{{ext}}"));
                }
            });
        }
        row(&g, "Folder layout", "", &folders);
        row(&g, "Filename template", "", &names);
        let own = row(
            &g,
            "Custom template",
            "{id} {artist} {tags} {year} {month} {ext}",
            &custom,
        );
        let (f, n) = (folders.clone(), names.clone());
        let reveal = move || own.set_visible(f.selected() == 4 || n.selected() == 4);
        reveal();
        for d in [&folders, &names] {
            let reveal = reveal.clone();
            d.connect_selected_notify(move |_| reveal());
        }
        row(
            &g,
            "Missing artist",
            "",
            &label("unknown_artist", &["subtle"]),
        );
        row(
            &g,
            "Write tags into files",
            "Adds tags and the post link to JPEG, PNG, WebP, GIF, MP4 and WebM files up to 128 MiB. The media stays the same, but the file checksum changes. Applies to existing files and future downloads.",
            &toggle(c.files.embed, {
                let s = self.clone();
                move |on| {
                    s.configure(|c| c.files.embed = on);
                    if on && s.root.borrow().is_some() {
                        s.run_task(engine::Task::Embed(None));
                    }
                }
            }),
        );
        row(
            &g,
            "Metadata",
            "The database is always searchable. JSON files are extra copies.",
            &choice(
                &[
                    "Database only",
                    "JSON beside file",
                    "JSON in metadata folder",
                ],
                match c.files.sidecar {
                    Sidecar::Off => 0,
                    Sidecar::Beside => 1,
                    Sidecar::Folder => 2,
                },
                self.set(|c, v| {
                    c.files.sidecar = [Sidecar::Off, Sidecar::Beside, Sidecar::Folder][v as usize]
                }),
            ),
        );
        row(
            &g,
            "Keep original files unchanged",
            "Downloads are verified and never overwritten.",
            &label("Always", &["subtle"]),
        );

        side.append(&label("File preview", &["section-title"]));
        let preview = vbox(6);
        preview.add_css_class("side-card");
        preview.append(&label("Example download", &["setting-title"]));
        preview.append(&example);
        side.append(&preview);
        let s = self.clone();
        let show = move |entry: &gtk::Entry| {
            let template = entry.text().to_string();
            match crate::library::sync::example(&template) {
                Ok(path) => {
                    entry.remove_css_class("error");
                    example.set_label(&path);
                    s.configure(|c| c.files.template = template);
                }
                Err(e) => {
                    entry.add_css_class("error");
                    example.set_label(&e.to_string());
                }
            }
        };
        show(&custom);
        custom.connect_changed(show);

        side.append(&label("Existing files", &["section-title"]));
        let text = label(
            "New rules apply to future downloads. Review changes before moving files.",
            &["subtle"],
        );
        text.set_wrap(true);
        side.append(&text);
        let moves = gtk::Button::with_label("Preview changes…");
        moves.set_halign(gtk::Align::Start);
        moves.set_sensitive(root.is_some());
        let s = self.clone();
        moves.connect_clicked(move |_| s.preview_moves());
        side.append(&moves);
        side.append(&label("Backup", &["section-title"]));
        let text = label(
            "Saves tags, notes, collections, history and settings for this stash. Media files and API keys are not included.",
            &["subtle"],
        );
        text.set_wrap(true);
        side.append(&text);
        let buttons = hbox(8);
        for restore in [false, true] {
            let b = gtk::Button::with_label(if restore { "Restore…" } else { "Back up…" });
            b.set_sensitive(root.is_some());
            let s = self.clone();
            b.connect_clicked(move |_| {
                if restore {
                    s.restore_backup()
                } else {
                    s.save_backup()
                }
            });
            buttons.append(&b);
        }
        side.append(&buttons);
        page
    }

    fn playback(&self) -> gtk::ScrolledWindow {
        let c = self.settings.borrow().clone();
        let (page, main, side) = columns();
        side.set_visible(false);
        let g = card(&main, "Viewer and playback");
        let hover = toggle(c.hover, self.set(|c, v| c.hover = v));
        row(
            &g,
            "Muted hover previews",
            "Reduced motion also turns these off.",
            &hover,
        );
        let delay = row(
            &g,
            "Hover delay (ms)",
            "How long to wait before playing a preview.",
            &number(
                c.hover_ms as f64,
                100.,
                3000.,
                50.,
                self.set(|c, v| c.hover_ms = v as u64),
            ),
        );
        hover
            .bind_property("active", &delay, "sensitive")
            .sync_create()
            .build();
        row(
            &g,
            "Prefer hardware decoding",
            "Falls back to software when unavailable.",
            &toggle(c.hardware, self.set(|c, v| c.hardware = v)),
        );
        row(
            &g,
            "Preload nearby images",
            "Set to 0 to load only the current image.",
            &number(
                c.neighbors as f64,
                0.,
                12.,
                1.,
                self.set(|c, v| c.neighbors = v as usize),
            ),
        );
        page
    }

    fn profile_setting<T: 'static>(
        &self,
        profile: &gtk::DropDown,
        apply: impl Fn(&mut Settings, T) + 'static,
    ) -> Box<dyn Fn(T)> {
        let profile = profile.clone();
        let s = self.clone();
        Box::new(move |value| {
            s.configure(|c| apply(c, value));
            let selected = s.settings.borrow().profile_index().unwrap_or(3);
            profile.set_selected(selected);
        })
    }

    fn performance(&self, disk_cache: &gtk::Switch) -> gtk::ScrolledWindow {
        let c = self.settings.borrow().clone();
        let (page, main, side) = columns();
        let g = card(&main, "Performance");
        let s = self.clone();
        let profile = choice(
            &["Power saver", "Balanced", "Performance", "Custom"],
            c.profile_index().unwrap_or(3),
            move |v| {
                if v < 3 && s.settings.borrow().profile_index() != Some(v) {
                    s.configure(|c| *c = c.with_profile(v));
                    s.show_preferences(3);
                }
            },
        );
        row(
            &g,
            "Profile",
            "Choose a preset or adjust the limits below.",
            &profile,
        );
        let g = card(&main, "Cache limits");
        row(
            &g,
            "Thumbnail RAM (MiB)",
            "",
            &number(
                (c.ram / MIB) as f64,
                0.,
                2048.,
                32.,
                self.profile_setting(&profile, |c, v: f64| c.ram = v as usize * MIB),
            ),
        );
        row(
            &g,
            "Viewer RAM (MiB)",
            "",
            &number(
                (c.viewer_ram / MIB) as f64,
                0.,
                3072.,
                64.,
                self.profile_setting(&profile, |c, v: f64| c.viewer_ram = v as usize * MIB),
            ),
        );
        let disk = row(
            &g,
            "Disk (GiB)",
            "Requires “Keep thumbnails on disk” in Privacy.",
            &number(
                (c.disk / GIB) as f64,
                0.,
                256.,
                1.,
                self.profile_setting(&profile, |c, v: f64| c.disk = v as u64 * GIB),
            ),
        );
        disk_cache
            .bind_property("active", &disk, "sensitive")
            .sync_create()
            .build();
        row(
            &g,
            "Adapt to available memory",
            "",
            &toggle(
                c.adaptive,
                self.profile_setting(&profile, |c, v| c.adaptive = v),
            ),
        );
        let g = card(&main, "Loading");
        row(
            &g,
            "Progressive previews",
            "Show a quick preview while a sharper one loads.",
            &toggle(
                c.progressive,
                self.profile_setting(&profile, |c, v| c.progressive = v),
            ),
        );
        row(
            &g,
            "Generate previews when idle",
            "",
            &toggle(c.idle, self.profile_setting(&profile, |c, v| c.idle = v)),
        );
        row(
            &g,
            "Parallel decoders",
            "How many previews can load at once.",
            &number(
                c.workers as f64,
                1.,
                8.,
                1.,
                self.profile_setting(&profile, |c, v: f64| c.workers = v as usize),
            ),
        );
        row(
            &g,
            "Preload rows",
            "Load extra rows for smoother scrolling.",
            &number(
                c.rows as f64,
                0.,
                16.,
                1.,
                self.profile_setting(&profile, |c, v: f64| c.rows = v as usize),
            ),
        );
        side.append(&label("Thumbnail cache", &["section-title"]));
        let usage = vbox(10);
        usage.add_css_class("side-card");
        let (ram, disk) = self.pool.usage();
        usage.append(&label(
            &format!("{} in memory\n{} on disk", bytes(ram as u64), bytes(disk)),
            &[],
        ));
        let note = label("Clearing never removes originals or metadata.", &["subtle"]);
        note.set_wrap(true);
        usage.append(&note);
        let buttons = hbox(8);
        for (text, rebuild) in [("Clear cache", false), ("Rebuild previews", true)] {
            let b = gtk::Button::with_label(text);
            let s = self.clone();
            b.connect_clicked(move |_| {
                Pool::clear(&s.pool, rebuild);
                if !rebuild {
                    s.clear_online();
                }
            });
            buttons.append(&b);
        }
        usage.append(&buttons);
        side.append(&usage);
        page
    }

    fn privacy(&self, disk_cache: &gtk::Switch) -> gtk::ScrolledWindow {
        let c = self.settings.borrow().clone();
        let (page, main, side) = columns();
        side.set_visible(false);
        let g = card(&main, "On screen");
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
        let g = card(&main, "On this device");
        row(
            &g,
            "Keep thumbnails on disk",
            "Turning this off deletes the saved thumbnails.",
            disk_cache,
        );
        row(
            &g,
            "API keys",
            "Stored only in the system keyring. Never in backups or logs.",
            &label("System keyring", &["subtle"]),
        );
        row(
            &g,
            "Telemetry",
            "DragonStash collects none.",
            &label("None", &["subtle"]),
        );
        page
    }

    fn save_backup(&self) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        let s = self.clone();
        gtk::FileDialog::builder()
            .title("Save backup")
            .initial_name("dragonstash-backup.sqlite")
            .build()
            .save(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                move |file| {
                    let Some(dest) = file.ok().and_then(|f| f.path()) else {
                        return;
                    };
                    glib::spawn_future_local(async move {
                        let shown = dest.display().to_string();
                        match engine::with(root, async move |db| db.backup(&dest).await).await {
                            Ok(()) => s.notice(&format!("Backup saved to {shown}")),
                            Err(e) => s.notice(&e),
                        }
                    });
                },
            );
    }
    pub fn restore_backup(&self) {
        let s = self.clone();
        gtk::FileDialog::builder()
            .title("Choose a backup")
            .build()
            .open(
                Some(&self.get::<adw::ApplicationWindow>("window")),
                gio::Cancellable::NONE,
                move |file| {
                    let Some(source) = file.ok().and_then(|f| f.path()) else {
                        return;
                    };
                    // Nothing to lose in an empty stash.
                    if s.model.n_items() == 0 && s.groups.borrow().accounts.is_empty() {
                        return s.restore_from(source);
                    }
                    let a = s.clone();
                    confirm(
                        &s.get::<adw::ApplicationWindow>("window"),
                        "Restore this backup?",
                        "It replaces the tags, notes, collections and history of the open stash. Media files stay as they are and the current index is kept next to the restored one.",
                        "Restore",
                        move || a.restore_from(source.clone()),
                    );
                },
            );
    }
    pub fn restore_from(&self, source: PathBuf) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        if !self.exclusive() {
            return;
        }
        let s = self.clone();
        s.busy(true);
        glib::spawn_future_local(async move {
            let target = root.clone();
            let result = gio::spawn_blocking(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(crate::library::organize::restore(&target, &source))
            })
            .await;
            s.busy(false);
            match result {
                Ok(Ok(previous)) => {
                    s.notice(&format!(
                        "Restored. Sync to download missing files. Previous index kept at {}",
                        previous.display()
                    ));
                    s.load(root, vec![]);
                }
                Ok(Err(e)) => s.notice(&format!("{e:#}")),
                Err(_) => s.notice("Restore stopped unexpectedly"),
            }
        });
    }
    fn preview_moves(&self) {
        let Some(root) = self.root.borrow().clone() else {
            return;
        };
        let rules = self.settings.borrow().files.clone();
        let s = self.clone();
        glib::spawn_future_local(async move {
            let plan =
                engine::with(root.clone(), async move |db| db.plan_moves(&rules).await).await;
            let (plan, skipped) = match plan {
                Ok(plan) => plan,
                Err(e) => return s.notice(&e),
            };
            let window = s.get::<adw::ApplicationWindow>("window");
            let mut text = plan
                .iter()
                .take(8)
                .map(|m| format!("{}\n    → {}", m.from, m.to))
                .collect::<Vec<_>>()
                .join("\n");
            if plan.len() > 8 {
                text.push_str(&format!("\n… and {} more", plan.len() - 8));
            }
            if skipped > 0 {
                text.push_str(&format!(
                    "\n\n{skipped} skipped because the file is missing or the new name is taken."
                ));
            }
            if plan.is_empty() {
                let d = adw::AlertDialog::new(
                    Some("Nothing to move"),
                    Some(if text.is_empty() {
                        "Downloaded files already follow the current rules."
                    } else {
                        text.trim()
                    }),
                );
                d.add_response("ok", "Close");
                return d.present(Some(&window));
            }
            let a = s.clone();
            confirm(
                &window,
                &format!("Move {} files?", thousands(plan.len())),
                &text,
                "Move files",
                move || {
                    if !a.exclusive() {
                        return;
                    }
                    let (s, plan, root) = (a.clone(), plan.clone(), root.clone());
                    s.busy(true);
                    glib::spawn_future_local(async move {
                        let stop = Default::default();
                        let result = engine::with(root.clone(), async move |db| {
                            db.apply_moves(&plan, &stop).await
                        })
                        .await;
                        s.busy(false);
                        s.notice(
                            &result.map_or_else(|e| e, |n| format!("Moved {} files", thousands(n))),
                        );
                        s.load(root, vec![]);
                    });
                },
            );
        });
    }
}

pub(super) fn shortcuts() -> gtk::ScrolledWindow {
    let (page, main, side) = columns();
    side.set_visible(false);
    for (title, keys) in [
        (
            "Explorer",
            &[
                ("Keyboard shortcuts", "F1"),
                ("Search", "Ctrl F or Ctrl L"),
                ("Open the viewer", "Enter or Space"),
                ("Move in the grid", "W A S D or arrow keys"),
                ("Select several", "Ctrl or Shift click"),
                ("Select everything shown", "Ctrl A"),
                ("Import files", "Ctrl I"),
                ("Open a stash", "Ctrl O"),
                ("Refresh", "Ctrl R or F5"),
                ("Sync now", "Ctrl S"),
                ("Copy image", "Ctrl C"),
                ("Add to or remove from Favorites", "Ctrl D"),
                ("Thumbnail size", "Ctrl + −, Ctrl 0"),
                ("Library sidebar", "Ctrl B or F9"),
                ("Inspector", "Alt Enter or F10"),
                ("Preferences", "Ctrl ,"),
                ("Close", "Ctrl W"),
            ][..],
        ),
        (
            "Viewer",
            &[
                ("Previous and next", "A / D or ← / →"),
                ("Toggle playback", "Space or click"),
                ("Skip 5 seconds", "Shift A / D or Shift ← / →"),
                ("Volume up and down", "W / S or ↑ / ↓"),
                ("Toggle mute", "M"),
                ("Fit", "0"),
                ("Actual size", "1"),
                ("Zoom", "+ − or Ctrl scroll"),
                ("Fullscreen", "F11"),
                ("Return to the grid", "Esc"),
            ][..],
        ),
    ] {
        let g = card(&main, title);
        for (name, key) in keys {
            row(&g, name, "", &label(key, &["mono", "subtle"]));
        }
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn budgets_follow_profiles() {
        for (i, ram, disk, rows, neighbors, hover) in [
            (0, 128, 2, 1, 1, false),
            (1, 256, 5, 3, 2, true),
            (2, 512, 15, 6, 4, true),
        ] {
            let s = Settings::profile(i);
            assert_eq!(
                (s.ram, s.viewer_ram, s.disk, s.rows, s.neighbors, s.hover),
                (ram * MIB, ram * 2 * MIB, disk * GIB, rows, neighbors, hover)
            );
        }
        assert_eq!(Settings::default(), Settings::profile(1));
        let custom = Settings {
            accent: 3,
            tile: 120,
            hover_ms: 750,
            hardware: false,
            neighbors: 0,
            ..Settings::default()
        };
        let saver = custom.with_profile(0);
        assert_eq!(saver.profile_index(), Some(0));
        assert_eq!(
            (saver.hover, saver.hover_ms, saver.hardware, saver.neighbors),
            (true, 750, false, 0)
        );
        assert_eq!((saver.accent, saver.tile, saver.ram), (3, 120, 128 * MIB));
        assert!(!custom.css(true).contains("px,"));
    }

    #[test]
    fn atomic_preferences_roundtrip_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested/preferences.json");
        assert_eq!(read(&file), Settings::default());
        let mut custom = Settings {
            collapsed: vec![Section::Library],
            disk: 0,
            ram: 0,
            ..Settings::profile(2)
        };
        custom.sidebar_order.swap(0, 1);
        save(&file, &Settings::default()).unwrap();
        save(&file, &custom).unwrap();
        assert_eq!(read(&file), custom);
        fs::write(&file, br#"{"workers":999,"rows":99}"#).unwrap();
        assert_eq!(
            read(&file),
            Settings {
                workers: 8,
                rows: 16,
                ..Settings::default()
            }
        );
        fs::write(&file, b"{").unwrap();
        assert_eq!(read(&file), Settings::default());
    }
}

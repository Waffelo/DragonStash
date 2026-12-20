use adw::prelude::*;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path, rc::Rc};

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
}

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
        }
    }

    fn bounded(mut self) -> Self {
        self.ram = self.ram.min(2048 * MIB);
        self.viewer_ram = self.viewer_ram.min(3072 * MIB);
        self.disk = self.disk.min(256 * GIB);
        self.workers = self.workers.clamp(1, 8);
        self.rows = self.rows.min(16);
        self.neighbors = self.neighbors.min(12);
        self.hover_ms = self.hover_ms.clamp(100, 3000);
        self
    }
}

fn path() -> std::path::PathBuf {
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

fn group(page: &adw::PreferencesPage, title: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(title);
    page.add(&g);
    g
}

fn spin(g: &adw::PreferencesGroup, title: &str, min: u32, max: u32, step: u32) -> adw::SpinRow {
    let row = adw::SpinRow::with_range(min.into(), max.into(), step.into());
    row.set_title(title);
    g.add(&row);
    row
}

fn switch(g: &adw::PreferencesGroup, title: &str) -> adw::SwitchRow {
    let row = adw::SwitchRow::new();
    row.set_title(title);
    g.add(&row);
    row
}

#[derive(Clone)]
struct Controls {
    ram: adw::SpinRow,
    viewer: adw::SpinRow,
    disk: adw::SpinRow,
    workers: adw::SpinRow,
    rows: adw::SpinRow,
    neighbors: adw::SpinRow,
    delay: adw::SpinRow,
    hover: adw::SwitchRow,
    hardware: adw::SwitchRow,
    progressive: adw::SwitchRow,
    adaptive: adw::SwitchRow,
    idle: adw::SwitchRow,
}

impl Controls {
    fn set(&self, s: &Settings) {
        self.ram.set_value((s.ram / MIB) as f64);
        self.viewer.set_value((s.viewer_ram / MIB) as f64);
        self.disk.set_value((s.disk / GIB) as f64);
        self.workers.set_value(s.workers as f64);
        self.rows.set_value(s.rows as f64);
        self.neighbors.set_value(s.neighbors as f64);
        self.delay.set_value(s.hover_ms as f64);
        self.hover.set_active(s.hover);
        self.hardware.set_active(s.hardware);
        self.progressive.set_active(s.progressive);
        self.adaptive.set_active(s.adaptive);
        self.idle.set_active(s.idle);
    }

    fn get(&self) -> Settings {
        Settings {
            ram: self.ram.value() as usize * MIB,
            viewer_ram: self.viewer.value() as usize * MIB,
            disk: self.disk.value() as u64 * GIB,
            workers: self.workers.value() as usize,
            rows: self.rows.value() as usize,
            neighbors: self.neighbors.value() as usize,
            hover_ms: self.delay.value() as u64,
            hover: self.hover.is_active(),
            hardware: self.hardware.is_active(),
            progressive: self.progressive.is_active(),
            adaptive: self.adaptive.is_active(),
            idle: self.idle.is_active(),
        }
    }

    fn profile_selector(&self, g: &adw::PreferencesGroup) {
        let selector = adw::ComboRow::new();
        selector.set_title("Profile");
        selector.set_model(Some(&gtk::StringList::new(&[
            "Power saver",
            "Balanced",
            "Performance",
            "Custom",
        ])));
        selector.set_selected(
            (0..3)
                .find(|&i| self.get() == Settings::profile(i))
                .unwrap_or(3),
        );
        g.add(&selector);
        let busy = Rc::new(std::cell::Cell::new(false));
        let controls = self.clone();
        let updating = busy.clone();
        selector.connect_selected_notify(move |s| {
            if s.selected() < 3 {
                updating.set(true);
                controls.set(&Settings::profile(s.selected()));
                updating.set(false);
            }
        });
        let custom = {
            let weak = selector.downgrade();
            move || {
                if !busy.get()
                    && let Some(s) = weak.upgrade()
                {
                    s.set_selected(3);
                }
            }
        };
        for row in [
            &self.ram,
            &self.viewer,
            &self.disk,
            &self.rows,
            &self.neighbors,
            &self.delay,
            &self.workers,
        ] {
            let changed = custom.clone();
            row.connect_value_notify(move |_| changed());
        }
        for row in [
            &self.hover,
            &self.hardware,
            &self.adaptive,
            &self.progressive,
            &self.idle,
        ] {
            let changed = custom.clone();
            row.connect_active_notify(move |_| changed());
        }
    }
}

pub fn show(
    parent: &adw::ApplicationWindow,
    settings: Settings,
    usage: (usize, u64),
    apply: impl Fn(Settings) + 'static,
    clear: impl Fn(bool) + 'static,
) {
    let dialog = adw::PreferencesDialog::new();
    dialog.set_title("Preferences");
    let performance = adw::PreferencesPage::builder()
        .title("Performance")
        .icon_name("preferences-system-symbolic")
        .build();
    let playback = adw::PreferencesPage::builder()
        .title("Playback")
        .icon_name("media-playback-start-symbolic")
        .build();
    dialog.add(&performance);
    dialog.add(&playback);
    let profiles = group(&performance, "");
    let limits = group(&performance, "Cache limits");
    limits.set_description(Some("Set a limit to zero to disable that cache. The viewer still reserves room for the current image."));
    let jobs = group(&performance, "Loading");
    let video = group(&playback, "Viewer and playback");
    video.set_description(Some(
        "Hover previews are muted. Reduced motion disables hover playback.",
    ));
    let controls = Controls {
        ram: spin(&limits, "Thumbnail RAM (MiB)", 0, 2048, 32),
        viewer: spin(&limits, "Viewer RAM (MiB)", 0, 3072, 64),
        disk: spin(&limits, "Disk (GiB)", 0, 256, 1),
        adaptive: switch(&limits, "Adapt to available memory"),
        progressive: switch(&jobs, "Progressive previews"),
        idle: switch(&jobs, "Generate previews when idle"),
        workers: spin(&jobs, "Decode workers", 1, 8, 1),
        rows: spin(&jobs, "Buffered rows", 0, 16, 1),
        neighbors: spin(&video, "Neighbor images", 0, 12, 1),
        hardware: switch(&video, "Prefer hardware decoding"),
        hover: switch(&video, "Muted hover previews"),
        delay: spin(&video, "Hover delay (ms)", 100, 3000, 50),
    };
    controls
        .hardware
        .set_subtitle("Fall back to software when unavailable");
    controls
        .hover
        .bind_property("active", &controls.delay, "sensitive")
        .sync_create()
        .build();
    controls.set(&settings);
    controls.profile_selector(&profiles);
    let cache = group(&performance, "Thumbnail cache");
    cache.set_description(Some(&format!("At opening, {:.1} MiB in RAM and {:.1} MiB on disk. Actions run immediately and preserve originals.",usage.0 as f64/MIB as f64,usage.1 as f64/MIB as f64)));
    let clear = Rc::new(clear);
    for (label, rebuild) in [("Clear cache", false), ("Rebuild previews", true)] {
        let button = gtk::Button::with_label(label);
        let action = clear.clone();
        button.connect_clicked(move |_| action(rebuild));
        cache.add(&button);
    }

    // One modal save at a time. Leave the dialog open for retry on write failure.
    dialog.set_can_close(false);
    let apply = Rc::new(apply);
    dialog.connect_close_attempt(move |dialog| {
        if !dialog.is_sensitive() {
            return;
        }
        let current = controls.get();
        if settings == current {
            dialog.force_close();
            return;
        }
        dialog.set_sensitive(false);
        let dialog = dialog.clone();
        let apply = apply.clone();
        glib::spawn_future_local(async move {
            let pending = current.clone();
            let saved = gio::spawn_blocking(move || save(&path(), &pending)).await;
            dialog.set_sensitive(true);
            if matches!(saved, Ok(Ok(()))) {
                apply(current);
                dialog.force_close();
            } else {
                let toast = adw::Toast::new("Save failed. Close to retry.");
                toast.set_button_label(Some("Discard"));
                let weak = dialog.downgrade();
                toast.connect_button_clicked(move |_| {
                    if let Some(dialog) = weak.upgrade() {
                        dialog.force_close();
                    }
                });
                dialog.add_toast(toast);
            }
        });
    });
    dialog.present(Some(parent));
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
    }

    #[test]
    fn atomic_preferences_roundtrip_and_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("nested/preferences.json");
        assert_eq!(read(&file), Settings::default());
        let custom = Settings {
            disk: 0,
            ram: 0,
            ..Settings::profile(2)
        };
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

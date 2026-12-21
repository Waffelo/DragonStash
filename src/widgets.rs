//! Shared compact controls. Icons are stroked paths so they stay crisp and take
//! the CSS text color without depending on the desktop icon theme.
use adw::prelude::*;
use gtk::{gdk, glib, graphene, gsk, subclass::prelude::*};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
};

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Icon {
        pub path: RefCell<Option<gsk::Path>>,
        pub filled: Cell<bool>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Icon {
        const NAME: &'static str = "DragonStashIcon";
        type Type = super::Icon;
        type Interfaces = (gdk::Paintable, gtk::SymbolicPaintable);
    }
    impl ObjectImpl for Icon {}
    impl PaintableImpl for Icon {
        fn intrinsic_width(&self) -> i32 {
            16
        }
        fn intrinsic_height(&self) -> i32 {
            16
        }
        fn snapshot(&self, snapshot: &gdk::Snapshot, width: f64, height: f64) {
            self.snapshot_symbolic(snapshot, width, height, &[gdk::RGBA::WHITE]);
        }
    }
    impl SymbolicPaintableImpl for Icon {
        fn snapshot_symbolic(
            &self,
            snapshot: &gdk::Snapshot,
            width: f64,
            height: f64,
            colors: &[gdk::RGBA],
        ) {
            let Some(snapshot) = snapshot.downcast_ref::<gtk::Snapshot>() else {
                return;
            };
            let path = self.path.borrow();
            let (Some(path), Some(color)) = (path.as_ref(), colors.first()) else {
                return;
            };
            let scale = (width.min(height) / 24.) as f32;
            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                (width as f32 - 24. * scale) / 2.,
                (height as f32 - 24. * scale) / 2.,
            ));
            snapshot.scale(scale, scale);
            if self.filled.get() {
                snapshot.append_fill(path, gsk::FillRule::Winding, color);
            }
            let stroke = gsk::Stroke::new(1.9);
            stroke.set_line_cap(gsk::LineCap::Round);
            stroke.set_line_join(gsk::LineJoin::Round);
            snapshot.append_stroke(path, &stroke, color);
            snapshot.restore();
        }
    }
}
glib::wrapper! {
    pub struct Icon(ObjectSubclass<imp::Icon>) @implements gdk::Paintable, gtk::SymbolicPaintable;
}

mod water {
    use adw::{prelude::*, subclass::prelude::*};
    use gtk::{glib, graphene};
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    pub struct Tank {
        pub target: Cell<f64>,
        pub level: Cell<f64>,
        pub last: Cell<i64>,
        pub tick: RefCell<Option<gtk::TickCallbackId>>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Tank {
        const NAME: &'static str = "DragonStashTank";
        type Type = super::Tank;
        type ParentType = gtk::Widget;
    }
    impl ObjectImpl for Tank {}
    impl WidgetImpl for Tank {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let w = self.obj();
            let (width, height) = (w.width() as f32, w.height() as f32);
            let level = self.level.get() as f32;
            if width < 1. || level <= 0. {
                return;
            }
            let mut color = w.color();
            color.set_alpha(0.55);
            let top = height * (1. - level);
            let water = graphene::Rect::new(0., top, width, height - top);
            snapshot.append_color(&color, &water);
        }
    }
}
glib::wrapper! {
    /// Fills flat from the bottom across its whole width.
    pub struct Tank(ObjectSubclass<water::Tank>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}
impl Tank {
    pub fn new() -> Self {
        let w: Self = glib::Object::new();
        w.add_css_class("tank");
        w.set_can_target(false);
        w.set_visible(false);
        w
    }
    /// Rise to this share of the height, or disappear.
    pub fn fill(&self, part: Option<f64>) {
        let imp = self.imp();
        self.set_visible(part.is_some());
        let Some(part) = part else {
            imp.level.set(0.);
            if let Some(tick) = imp.tick.take() {
                tick.remove();
            }
            return;
        };
        imp.target.set(part.clamp(0., 1.));
        if !gtk::Settings::default().unwrap().is_gtk_enable_animations() {
            imp.level.set(imp.target.get());
            return self.queue_draw();
        }
        if imp.tick.borrow().is_none() {
            imp.last.set(0);
            let tick = self.add_tick_callback(|w, clock| {
                let (imp, now) = (w.imp(), clock.frame_time());
                let past = imp.last.replace(now);
                let step = if past == 0 {
                    0.
                } else {
                    (now - past) as f64 / 1e6
                };
                let gap = imp.target.get() - imp.level.get();
                imp.level
                    .set(imp.level.get() + gap * (1. - (-step * 7.).exp()));
                w.queue_draw();
                if gap.abs() > 0.002 {
                    return glib::ControlFlow::Continue;
                }
                // Full enough. The next change starts it again.
                imp.level.set(imp.target.get());
                imp.tick.take();
                glib::ControlFlow::Break
            });
            imp.tick.replace(Some(tick));
        }
    }
}

fn shape(name: &str) -> &'static str {
    match name {
        "grid" => "M4 4h6v6h-6z M14 4h6v6h-6z M4 14h6v6h-6z M14 14h6v6h-6z",
        "list" => "M9 6h12 M9 12h12 M9 18h12 M4 6h.01 M4 12h.01 M4 18h.01",
        "clock" => "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0 -18z M12 7v5l3.5 2",
        "star" => {
            "M12 3l2.8 5.7l6.3 .9l-4.6 4.5l1.1 6.3l-5.6 -3l-5.6 3l1.1 -6.3l-4.6 -4.5l6.3 -.9z"
        }
        "heart" | "heart-filled" => {
            "M12 20.5C5 15.5 3 12 3 8.8A4.8 4.8 0 0 1 12 6.6A4.8 4.8 0 0 1 21 8.8C21 12 19 15.5 12 20.5z"
        }
        "shuffle" => {
            "M3 7h3.5c5 0 6 10 11 10h3.5 M3 17h3.5c1.8 0 3 -1.3 4 -3 M13.5 10c1 -1.7 2.2 -3 4 -3h3.5 M18 4l3 3l-3 3 M18 14l3 3l-3 3"
        }
        "image" => "M4 4h16v16h-16z M4 16l4.5 -4.5l8 8 M13.5 15.5l2.5 -2.5l4 4 M14.5 8.5h.01",
        "gif" => "M4 10h16v10h-16z M4 10l-.7 -3.6l15.5 -3.2l.7 3.4z M8.5 5.4l3 3 M13.5 4.4l3 3",
        "video" => "M4 4h16v16h-16z M8 4v16 M16 4v16 M4 9h4 M4 15h4 M16 9h4 M16 15h4 M8 12h8",
        "folder" => "M3 19v-14h6l2 3h10v11z",
        "bookmark" => "M6 3h12v18l-6 -4.5l-6 4.5z",
        "warning" => "M12 4l9 16h-18z M12 10v4 M12 17h.01",
        "download" => "M12 3v12 M7 10.5l5 5l5 -5 M4 16v5h16v-5",
        "sync" => {
            "M20 11a8 8 0 0 0 -14.5 -3.5l-2 2.5 M3.5 4.5v5.5h5.5 M4 13a8 8 0 0 0 14.5 3.5l2 -2.5 M20.5 19.5v-5.5h-5.5"
        }
        "settings" => {
            "M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0 -6z M12 5a7 7 0 1 0 0 14a7 7 0 1 0 0 -14z M12 2.5v2.5 M12 19v2.5 M2.5 12h2.5 M19 12h2.5 M5.3 5.3l1.8 1.8 M16.9 16.9l1.8 1.8 M5.3 18.7l1.8 -1.8 M16.9 7.1l1.8 -1.8"
        }
        "sidebar" => "M3 4h18v16h-18z M9 4v16",
        "inspector" => "M3 4h18v16h-18z M15 4v16",
        "menu" => "M4 7h16 M4 12h16 M4 17h16",
        "filter" => "M3 6h10 M17 6h4 M15 4v4 M3 12h4 M11 12h10 M9 10v4 M3 18h8 M15 18h6 M13 16v4",
        "sort" => "M7 4v16 M3.5 16.5l3.5 3.5l3.5 -3.5 M13 5h8 M13 10h6 M13 15h4",
        "search" => "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0 -13z M15.5 15.5l5 5",
        "volume" => "M4 9.5v5h3.5l5 4v-13l-5 4z M16 9a4.5 4.5 0 0 1 0 6 M18.5 6.5a8 8 0 0 1 0 11",
        "muted" => "M4 9.5v5h3.5l5 4v-13l-5 4z M16 9.5l5 5 M21 9.5l-5 5",
        "copy" => "M9 9h11v11h-11z M5 15h-1v-11h11v1",
        "info" => "M12 3a9 9 0 1 0 0 18a9 9 0 1 0 0 -18z M12 11v5.5 M12 7.5h.01",
        "plus" => "M12 5v14 M5 12h14",
        "minus" => "M5 12h14",
        "close" => "M6 6l12 12 M18 6l-12 12",
        "check" => "M5 12.5l5 5l9 -10",
        "external" => "M14 4h6v6 M20 4l-9 9 M17 14v6h-13v-13h6",
        "more" => "M5 12h.01 M12 12h.01 M19 12h.01",
        "back" => "M20 12h-16 M10.5 5.5l-6.5 6.5l6.5 6.5",
        "previous" => "M15 5l-7 7l7 7",
        "next" => "M9 5l7 7l-7 7",
        "up" => "M6 15l6 -6l6 6",
        "down" => "M6 9l6 6l6 -6",
        "zoom-in" => {
            "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0 -13z M15.5 15.5l5.5 5.5 M10.5 7.5v6 M7.5 10.5h6"
        }
        "zoom-out" => {
            "M10.5 4a6.5 6.5 0 1 0 0 13a6.5 6.5 0 1 0 0 -13z M15.5 15.5l5.5 5.5 M7.5 10.5h6"
        }
        "fullscreen" => "M4 9v-5h5 M15 4h5v5 M20 15v5h-5 M9 20h-5v-5",
        "play" => "M7 4.5l12 7.5l-12 7.5z",
        "pause" => "M8 5v14 M16 5v14",
        _ => panic!("Missing icon {name}"),
    }
}

pub fn paintable(name: &str) -> Icon {
    let icon: Icon = glib::Object::new();
    icon.imp()
        .path
        .replace(Some(gsk::Path::parse(shape(name)).expect("valid icon")));
    icon.imp()
        .filled
        .set(matches!(name, "heart-filled" | "play"));
    icon
}
pub fn icon(name: &str) -> gtk::Image {
    if name == "logo" {
        return artwork("icons/titlebar-64", 16);
    }
    let image = gtk::Image::from_paintable(Some(&paintable(name)));
    image.set_pixel_size(16);
    image
}
pub fn set_icon(button: &impl IsA<gtk::Widget>, name: &str, tip: &str) {
    button.set_property("child", icon(name));
    button.set_tooltip_text(Some(tip));
    button
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(tip)]);
}
pub fn icon_button(name: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::new();
    b.add_css_class("flat");
    set_icon(&b, name, tip);
    b
}
/// Register once, including for standalone Cargo builds and window tests.
pub fn branding_resources() {
    static REGISTER: std::sync::Once = std::sync::Once::new();
    REGISTER.call_once(|| {
        gtk::gio::resources_register_include!("branding.gresource")
            .expect("valid bundled branding resources");
    });
}

pub fn artwork(name: &str, size: i32) -> gtk::Image {
    let image = gtk::Image::from_resource(&format!(
        "/io/github/dragonstash/DragonStash/branding/{name}.png"
    ));
    image.set_pixel_size(size);
    image
}

/// Shared state illustrations, fitted without cropping.
#[derive(Clone, Copy)]
pub enum Pose {
    /// A file is missing or cannot be shown.
    Confused,
    /// Nothing here yet.
    Waiting,
    Searching,
    Found,
    Error,
}
impl Pose {
    fn resource(self) -> &'static str {
        match self {
            Self::Confused => "file-missing",
            Self::Waiting => "stash-empty",
            Self::Searching => "searching",
            Self::Found => "stash-found",
            Self::Error => "error",
        }
    }
}
/// Every tile holds one of these, so each picture is decoded only once.
pub fn set_mascot(image: &gtk::Image, pose: Pose) {
    thread_local! {
        static LOADED: RefCell<HashMap<&'static str, gdk::Texture>> = RefCell::default();
    }
    let name = pose.resource();
    let texture = LOADED.with_borrow_mut(|loaded| {
        let load = || {
            gdk::Texture::from_resource(&format!(
                "/io/github/dragonstash/DragonStash/branding/states/{name}.png"
            ))
        };
        loaded.entry(name).or_insert_with(load).clone()
    });
    image.set_paintable(Some(&texture));
}
pub fn mascot(pose: Pose, size: i32) -> gtk::Image {
    let image = gtk::Image::new();
    set_mascot(&image, pose);
    image.set_pixel_size(size);
    image.add_css_class("mascot");
    image
}
/// A cropped thumbnail of exactly this size, whatever the image's shape.
pub fn thumb(size: i32) -> (gtk::Overlay, gtk::Picture) {
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_shrink(true)
        .build();
    let frame = gtk::Overlay::builder()
        .width_request(size)
        .height_request(size)
        .overflow(gtk::Overflow::Hidden)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .build();
    frame.add_overlay(&picture);
    (frame, picture)
}
pub fn label(text: &str, classes: &[&str]) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.)
        .css_classes(classes.to_vec())
        .build()
}
pub fn hbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Horizontal, spacing)
}
pub fn vbox(spacing: i32) -> gtk::Box {
    gtk::Box::new(gtk::Orientation::Vertical, spacing)
}
pub fn clear(container: &gtk::Box) {
    while let Some(child) = container.first_child() {
        container.remove(&child);
    }
}
pub fn bytes(n: u64) -> String {
    let n = n as f64;
    for (limit, unit) in [(1u64 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")] {
        if n >= limit as f64 {
            return format!("{:.1} {unit}", n / limit as f64);
        }
    }
    format!("{n} B")
}
pub fn thousands(n: impl TryInto<u64>) -> String {
    let digits = n.try_into().unwrap_or(0).to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
pub fn ago(now: i64, then: i64) -> String {
    match now.saturating_sub(then) {
        ..60 => "just now".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86400 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86400),
    }
}

/// A titled group of setting rows.
pub fn card(parent: &gtk::Box, title: &str) -> gtk::Box {
    parent.append(&label(title, &["section-title"]));
    let card = vbox(0);
    card.add_css_class("settings");
    parent.append(&card);
    card
}
pub fn row(
    card: &gtk::Box,
    title: &str,
    subtitle: &str,
    control: &impl IsA<gtk::Widget>,
) -> gtk::Box {
    let r = hbox(12);
    r.add_css_class("setting");
    let text = vbox(2);
    text.set_hexpand(true);
    text.set_valign(gtk::Align::Center);
    let name = label(title, &["setting-title"]);
    name.set_wrap(true);
    text.append(&name);
    if !subtitle.is_empty() {
        let l = label(subtitle, &["subtle"]);
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        text.append(&l);
    }
    r.append(&text);
    control.set_valign(gtk::Align::Center);
    control
        .upcast_ref::<gtk::Widget>()
        .update_property(&[gtk::accessible::Property::Label(title)]);
    r.append(control);
    card.append(&r);
    r
}
pub fn toggle(on: bool, changed: impl Fn(bool) + 'static) -> gtk::Switch {
    let s = gtk::Switch::builder().active(on).build();
    s.connect_active_notify(move |s| changed(s.is_active()));
    s
}
pub fn choice(options: &[&str], selected: u32, changed: impl Fn(u32) + 'static) -> gtk::DropDown {
    let d = gtk::DropDown::from_strings(options);
    d.set_selected(selected);
    d.set_width_request(164);
    d.connect_selected_notify(move |d| changed(d.selected()));
    d
}
pub fn number(
    value: f64,
    min: f64,
    max: f64,
    step: f64,
    changed: impl Fn(f64) + 'static,
) -> gtk::SpinButton {
    let s = gtk::SpinButton::with_range(min, max, step);
    s.set_value(value);
    s.connect_value_changed(move |s| changed(s.value()));
    s
}

/// Underlined tabs. Returns the bar and its buttons.
pub fn tabs(names: &[&str], selected: usize) -> (gtk::ScrolledWindow, Vec<gtk::ToggleButton>) {
    let bar = hbox(16);
    bar.add_css_class("tabs");
    let mut buttons: Vec<gtk::ToggleButton> = vec![];
    for (i, name) in names.iter().enumerate() {
        let b = gtk::ToggleButton::with_label(name);
        b.add_css_class("flat");
        b.set_group(buttons.first());
        b.set_active(i == selected);
        bar.append(&b);
        buttons.push(b);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .child(&bar)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .hscrollbar_policy(gtk::PolicyType::External)
        .build();
    (scroll, buttons)
}

/// Page title with trailing actions.
pub fn heading(title: &str, actions: &[&gtk::Button]) -> gtk::Box {
    let h = hbox(10);
    h.add_css_class("page-head");
    let l = label(title, &["page-title"]);
    l.set_hexpand(true);
    h.append(&l);
    for b in actions {
        b.set_valign(gtk::Align::Center);
        h.append(*b);
    }
    h
}

/// Main column and a fixed side column inside one scroller.
pub fn columns() -> (gtk::ScrolledWindow, gtk::Box, gtk::Box) {
    let body = hbox(24);
    body.add_css_class("page-body");
    let main = vbox(8);
    main.set_hexpand(true);
    let side = vbox(8);
    side.set_width_request(336);
    body.append(&main);
    body.append(&side);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&body)
        .vexpand(true)
        .build();
    (scroll, main, side)
}

pub type Choice = (&'static str, String, Box<dyn Fn()>);
/// A menu attached to any widget, released again once it closes.
pub fn popup(parent: &impl IsA<gtk::Widget>, choices: Vec<Choice>) -> gtk::Popover {
    let list = vbox(0);
    list.add_css_class("menu-list");
    let pop = gtk::Popover::builder()
        .has_arrow(false)
        .child(
            &gtk::ScrolledWindow::builder()
                .child(&list)
                .propagate_natural_height(true)
                .propagate_natural_width(true)
                .max_content_height(460)
                .hscrollbar_policy(gtk::PolicyType::Never)
                .build(),
        )
        .build();
    for (name, text, action) in choices {
        if name.is_empty() {
            list.append(&label(&text, &["menu-title"]));
            continue;
        }
        let b = gtk::Button::new();
        b.add_css_class("flat");
        let r = hbox(10);
        r.append(&icon(name));
        r.append(&label(&text, &[]));
        b.set_child(Some(&r));
        let weak = pop.downgrade();
        b.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.popdown();
            }
            action();
        });
        list.append(&b);
    }
    pop.set_parent(parent);
    pop.connect_closed(|p| {
        let p = p.clone();
        glib::idle_add_local_once(move || p.unparent());
    });
    pop.popup();
    pop
}

/// Ask for one short line of text.
pub fn prompt(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    button: &str,
    initial: &str,
    done: impl Fn(String) + 'static,
) {
    let entry = gtk::Entry::builder()
        .text(initial)
        .activates_default(true)
        .build();
    let dialog = adw::AlertDialog::new(Some(title), None);
    dialog.set_extra_child(Some(&entry));
    dialog.add_responses(&[("cancel", "Cancel"), ("ok", button)]);
    dialog.set_default_response(Some("ok"));
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.connect_response(Some("ok"), move |_, _| done(entry.text().into()));
    dialog.present(Some(parent));
}
pub fn confirm(
    parent: &impl IsA<gtk::Widget>,
    title: &str,
    body: &str,
    button: &str,
    done: impl Fn() + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(title), Some(body));
    dialog.add_responses(&[("cancel", "Cancel"), ("ok", button)]);
    dialog.set_response_appearance("ok", adw::ResponseAppearance::Suggested);
    dialog.connect_response(Some("ok"), move |_, _| done());
    dialog.present(Some(parent));
}

#[test]
fn readable_numbers() {
    assert_eq!(thousands(12483usize), "12,483");
    assert_eq!(thousands(7usize), "7");
    assert_eq!(bytes(9332326), "8.9 MiB");
    assert_eq!(ago(1000, 880), "2 min ago");
    assert_eq!(ago(1000, 2000), "just now");
}

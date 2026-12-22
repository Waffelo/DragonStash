//! Bare terms match filenames or exact tags. Explicit tag: and file: scopes
//! disambiguate a tag from an identically named file. All terms must hold.
use crate::{
    library::{Item, Kind},
    tags::{self, Finder},
    widgets::*,
};
use adw::prelude::*;
use gtk::{gdk, glib};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashSet},
    ops::Bound,
    path::Path,
    rc::Rc,
};

#[derive(PartialEq)]
enum Scope {
    Any,
    Tag,
    File,
    Type,
    Rating,
    Post,
    Source,
}

struct Term {
    scope: Scope,
    exclude: bool,
    value: String,
}
/// A term with everything that does not depend on the file worked out.
struct Check {
    term: Term,
    tag: Finder,
    post: Option<i64>,
}

fn parse(token: &str) -> Option<Term> {
    let token = token.to_lowercase();
    let exclude = token.starts_with('-');
    let body = token.strip_prefix('-').unwrap_or(&token);
    let (scope, value) = if let Some(tag) = body.strip_prefix("tag:") {
        (Scope::Tag, tag)
    } else if let Some(file) = body.strip_prefix("file:") {
        (Scope::File, file)
    } else if let Some(kind) = body.strip_prefix("type:") {
        (Scope::Type, kind)
    } else if let Some(rating) = body.strip_prefix("rating:") {
        (Scope::Rating, rating)
    } else if let Some(source) = body.strip_prefix("source:") {
        (Scope::Source, source)
    } else if let Some(post) = body.strip_prefix("id:").or(body.strip_prefix('#')) {
        (Scope::Post, post)
    } else {
        (Scope::Any, body)
    };
    (!value.is_empty()).then(|| Term {
        scope,
        exclude,
        value: value.to_owned(),
    })
}

/// Write the lowercase path into a buffer that is reused for every file.
fn lower(path: &Path, into: &mut String) {
    let text = path.to_string_lossy();
    into.clear();
    if text.is_ascii() {
        into.push_str(&text);
        into.make_ascii_lowercase();
    } else {
        into.push_str(&text.to_lowercase());
    }
}

/// Stored tags are lowercase on every import path, as are parsed terms.
pub fn predicate(query: &str) -> impl Fn(&Item) -> bool + use<> {
    let checks: Vec<_> = query
        .split_whitespace()
        .filter_map(parse)
        .map(|term| Check {
            tag: Finder::new(&term.value),
            post: term.value.parse().ok(),
            term,
        })
        .collect();
    let use_path = checks
        .iter()
        .any(|c| matches!(c.term.scope, Scope::Any | Scope::File));
    let path = RefCell::new(String::new());
    move |item| {
        if use_path {
            lower(&item.path, &mut path.borrow_mut());
        }
        checks.iter().all(|check| {
            let term = &check.term;
            let tag = || check.tag.matches(&item.tags);
            let file = || path.borrow().contains(&term.value);
            let post = || check.post.is_some() && item.post.as_ref().map(|p| p.id) == check.post;
            let matched = match term.scope {
                Scope::Any => tag() || post() || file(),
                Scope::Tag => tag(),
                Scope::File => file(),
                Scope::Post => post(),
                Scope::Source => item.source().eq_ignore_ascii_case(&term.value),
                Scope::Type => {
                    term.value
                        == match item.kind() {
                            Kind::Image => "image",
                            Kind::Gif => "gif",
                            Kind::Video => "video",
                        }
                }
                Scope::Rating => item
                    .post
                    .as_ref()
                    .and_then(|p| p.rating)
                    .is_some_and(|r| term.value.starts_with(r)),
            };
            matched != term.exclude
        })
    }
}

struct Known {
    count: usize,
    group: &'static str,
}
// Sorted by tag name for logarithmic prefix lookup on each search change.
#[derive(Default)]
pub struct Index(BTreeMap<&'static str, Known>, BTreeSet<String>);

impl Index {
    /// Common tags first, including matches in the middle of a name.
    fn discover(&self, text: &str, group: Option<&str>) -> Vec<(&'static str, &Known)> {
        let words = text.to_lowercase();
        let parts: Vec<_> = words.split_whitespace().collect();
        let mut matches: Vec<_> = self
            .0
            .iter()
            .filter(|(name, known)| {
                group.is_none_or(|g| known.group == g)
                    && parts.iter().all(|word| name.contains(word))
            })
            .map(|(name, known)| (*name, known))
            .collect();
        let rank = |(a, x): &(&str, &Known), (b, y): &(&str, &Known)| {
            y.count.cmp(&x.count).then_with(|| a.cmp(b))
        };
        if matches.len() > 50 {
            matches.select_nth_unstable_by(50, rank);
            matches.truncate(50);
        }
        matches.sort_unstable_by(rank);
        matches
    }

    pub fn add(&mut self, items: &[Item]) {
        self.1
            .extend(items.iter().map(|item| item.source().to_owned()));
        for (group, name, files) in tags::count(items.iter().map(|i| &i.tags)) {
            self.adjust(group, name, files as isize);
        }
    }
    /// Follow a tag edit without recounting the library.
    pub fn adjust(&mut self, group: &str, name: &str, delta: isize) {
        if let Some(known) = self.0.get_mut(name) {
            known.count = known.count.saturating_add_signed(delta);
            if known.count == 0 {
                self.0.remove(name);
            }
        } else if delta > 0 {
            self.0.insert(
                tags::name(name),
                Known {
                    count: delta as usize,
                    group: tags::word(group),
                },
            );
        }
    }
}

fn suggestions<'a>(counts: &'a Index, query: &str) -> Vec<(&'static str, &'a Known, bool)> {
    let token = query.rsplit(char::is_whitespace).next().unwrap_or_default();
    let Some(term) = parse(token) else {
        return vec![];
    };
    if !matches!(term.scope, Scope::Any | Scope::Tag) {
        return vec![];
    }
    counts
        .0
        .range::<str, _>((Bound::Included(term.value.as_str()), Bound::Unbounded))
        .take_while(|(name, _)| name.starts_with(&term.value))
        .take(8)
        .map(|(name, known)| (*name, known, term.exclude))
        .collect()
}

/// Canonical text of a finished term. A bare word naming a known tag becomes
/// that exact tag. Other words keep matching file names.
fn finish(counts: &Index, text: &str) -> Option<String> {
    let t = parse(text)?;
    let scope = match t.scope {
        Scope::Any if !counts.0.contains_key(t.value.as_str()) => "",
        Scope::Any | Scope::Tag => "tag:",
        Scope::File => "file:",
        Scope::Type => "type:",
        Scope::Rating => "rating:",
        Scope::Post => "id:",
        Scope::Source => "source:",
    };
    let minus = if t.exclude { "-" } else { "" };
    Some(format!("{minus}{scope}{}", t.value))
}
/// Adding a term again, or its opposite, replaces the earlier one.
fn push(tokens: &mut Vec<String>, token: String) {
    let same = |text: &str| text.trim_start_matches('-').to_owned();
    tokens.retain(|t| same(t) != same(&token));
    tokens.push(token);
}

/// Full-width title that folds the part below it.
pub fn group_head(title: &str, count: usize) -> gtk::ToggleButton {
    let head = gtk::ToggleButton::new();
    head.add_css_class("flat");
    head.add_css_class("tag-head");
    let r = hbox(8);
    r.append(&icon("down"));
    let title = label(title, &[]);
    title.set_hexpand(true);
    r.append(&title);
    if count > 0 {
        r.append(&label(&count.to_string(), &["subtle"]));
    }
    head.set_child(Some(&r));
    head
}

/// Tag groups in the order they are shown.
pub const GROUPS: [&str; 10] = [
    "personal",
    "artist",
    "contributor",
    "character",
    "copyright",
    "species",
    "general",
    "lore",
    "meta",
    "invalid",
];

/// Small rectangle with its category color along the left edge.
pub fn chip_class(w: &impl IsA<gtk::Widget>, group: &str) {
    w.add_css_class("tag-chip");
    w.add_css_class(&format!("tag-{group}"));
}
pub fn chip_label(text: &str) -> gtk::Label {
    let l = label(text, &[]);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l.set_max_width_chars(28);
    l
}

pub struct Inner {
    entry: gtk::SearchEntry,
    chips: gtk::Box,
    scroll: gtk::ScrolledWindow,
    tags: gtk::Box,
    counts: RefCell<Index>,
    popup: gtk::Popover,
    closed: Rc<RefCell<HashSet<&'static str>>>,
    tokens: RefCell<Vec<String>>,
    changed: RefCell<Option<Rc<dyn Fn()>>>,
}
/// Finished terms shown as chips, followed by the text still being typed.
#[derive(Clone)]
pub struct Search(Rc<Inner>);
impl std::ops::Deref for Search {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

impl Search {
    pub fn connect_changed(&self, f: impl Fn() + 'static) {
        self.changed.replace(Some(Rc::new(f)));
    }
    pub fn query(&self) -> String {
        let mut text = self.tokens.borrow().join(" ");
        text.push(' ');
        text.push_str(&self.entry.text());
        text.trim().to_owned()
    }
    pub fn set_query(&self, text: &str) {
        self.tokens.borrow_mut().clear();
        self.entry.set_text(text);
        self.enclose(true);
    }
    pub fn add(&self, token: &str) {
        self.enclose(true);
        let token = finish(&self.counts.borrow(), token);
        if let Some(token) = token {
            push(&mut self.tokens.borrow_mut(), token);
        }
        self.show();
        self.entry.grab_focus();
    }
    pub fn filters(&self, parent: &gtk::Button) {
        self.enclose(true);
        let body = vbox(8);
        body.add_css_class("filter-picker");
        body.set_width_request(350);
        let pop = gtk::Popover::builder()
            .has_arrow(false)
            .child(&body)
            .build();
        let head = hbox(6);
        let title = label("Library filters", &["heading"]);
        title.set_hexpand(true);
        head.append(&title);
        let reset = gtk::Button::with_label("Clear all");
        reset.add_css_class("flat");
        let (s, weak) = (self.clone(), pop.downgrade());
        reset.connect_clicked(move |_| {
            s.set_query("");
            if let Some(p) = weak.upgrade() {
                p.popdown();
            }
        });
        head.append(&reset);
        body.append(&head);
        let choices = hbox(8);
        choices.set_homogeneous(true);
        for (prefix, names, values) in [
            (
                "type:",
                ["All media", "Images", "GIFs", "Videos"],
                ["", "image", "gif", "video"],
            ),
            (
                "rating:",
                ["All ratings", "Safe", "Questionable", "Explicit"],
                ["", "s", "q", "e"],
            ),
        ] {
            let choice = gtk::DropDown::from_strings(&names);
            choice.update_property(&[gtk::accessible::Property::Label(if prefix == "type:" {
                "Media type"
            } else {
                "Rating"
            })]);
            let active = self.tokens.borrow().iter().find_map(|t| {
                let value = t.strip_prefix(prefix)?;
                (1..4).find(|&i| value.starts_with(values[i]))
            });
            choice.set_selected(active.unwrap_or(0) as u32);
            let s = self.clone();
            choice.connect_selected_notify(move |d| {
                let value = values[d.selected() as usize];
                let mut tokens = s.tokens.borrow_mut();
                tokens.retain(|t| !t.starts_with(prefix));
                if !value.is_empty() {
                    push(&mut tokens, format!("{prefix}{value}"));
                }
                drop(tokens);
                s.show();
            });
            choices.append(&choice);
        }
        body.append(&choices);
        let sources = hbox(8);
        sources.append(&label("Source", &["subtle"]));
        let mut values = vec![String::new(), "local".into(), "e621".into()];
        values.extend(
            self.counts
                .borrow()
                .1
                .iter()
                .filter(|s| !matches!(s.as_str(), "local" | "e621"))
                .cloned(),
        );
        let active = self
            .tokens
            .borrow()
            .iter()
            .find_map(|t| t.strip_prefix("source:").map(str::to_owned));
        if let Some(source) = &active
            && !values.contains(source)
        {
            values.push(source.clone());
        }
        let names: Vec<_> = values
            .iter()
            .map(|s| match s.as_str() {
                "" => "All sources",
                "local" => "Local imports",
                other => other,
            })
            .collect();
        let choice = gtk::DropDown::from_strings(&names);
        choice.set_hexpand(true);
        choice.set_tooltip_text(Some("Filter by media origin"));
        choice.update_property(&[gtk::accessible::Property::Label("Source")]);
        choice.set_selected(
            active
                .as_ref()
                .and_then(|s| values.iter().position(|v| v == s))
                .unwrap_or(0) as u32,
        );
        let s = self.clone();
        choice.connect_selected_notify(move |d| {
            let Some(value) = values.get(d.selected() as usize) else {
                return;
            };
            let mut tokens = s.tokens.borrow_mut();
            tokens.retain(|t| !t.trim_start_matches('-').starts_with("source:"));
            if !value.is_empty() {
                push(&mut tokens, format!("source:{value}"));
            }
            drop(tokens);
            s.show();
        });
        sources.append(&choice);
        body.append(&sources);
        body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let row = hbox(8);
        let heading = label("Tags in your stash", &["heading"]);
        heading.set_hexpand(true);
        row.append(&heading);
        let categories = gtk::DropDown::from_strings(&[
            "All categories",
            "Personal",
            "Artist",
            "Contributor",
            "Character",
            "Copyright",
            "Species",
            "General",
            "Lore",
            "Meta",
            "Invalid",
        ]);
        categories.update_property(&[gtk::accessible::Property::Label("Tag category")]);
        row.append(&categories);
        body.append(&row);
        let find = gtk::SearchEntry::builder()
            .placeholder_text("Find part of a tag name")
            .build();
        find.update_property(&[gtk::accessible::Property::Label("Find tags in your stash")]);
        body.append(&find);
        let list = vbox(2);
        let scroll = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .height_request(194)
            .build();
        body.append(&scroll);
        let (s, weak) = (self.clone(), categories.downgrade());
        let update = move |entry: &gtk::SearchEntry| {
            let Some(category) = weak.upgrade() else {
                return;
            };
            let group = category
                .selected()
                .checked_sub(1)
                .map(|i| GROUPS[i as usize]);
            s.filter_tags(&list, &entry.text(), group);
            scroll.vadjustment().set_value(0.);
        };
        update(&find);
        let entry = find.downgrade();
        let refresh = update.clone();
        categories.connect_selected_notify(move |_| {
            if let Some(e) = entry.upgrade() {
                refresh(&e);
            }
        });
        find.connect_search_changed(update);
        let footer = hbox(6);
        for (text, scope) in [("File name", "file:"), ("Post ID", "id:")] {
            let button = gtk::Button::with_label(text);
            let (s, weak) = (self.clone(), pop.downgrade());
            button.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.popdown();
                }
                s.entry.grab_focus();
                s.entry.set_text(scope);
                s.entry.set_position(-1);
            });
            footer.append(&button);
        }
        let done = gtk::Button::with_label("Done");
        done.set_hexpand(true);
        done.set_halign(gtk::Align::End);
        done.add_css_class("accent-button");
        let weak = pop.downgrade();
        done.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.popdown();
            }
        });
        footer.append(&done);
        body.append(&footer);
        pop.set_parent(parent);
        pop.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || p.unparent());
        });
        pop.popup();
        find.grab_focus();
    }

    fn filter_tags(&self, list: &gtk::Box, text: &str, group: Option<&str>) {
        clear(list);
        let counts = self.counts.borrow();
        for (name, known) in counts.discover(text, group) {
            let row = hbox(6);
            let include = gtk::ToggleButton::new();
            let exclude = gtk::ToggleButton::new();
            include.set_hexpand(true);
            chip_class(&include, known.group);
            let line = hbox(6);
            let tag = chip_label(name);
            tag.set_hexpand(true);
            line.append(&tag);
            line.append(&label(&thousands(known.count), &["subtle"]));
            line.append(&icon("plus"));
            include.set_child(Some(&line));
            set_icon(&exclude, "minus", &format!("Exclude {name}"));
            let tip = format!("Include {name}");
            include.set_tooltip_text(Some(&tip));
            include.update_property(&[gtk::accessible::Property::Label(&tip)]);
            for (button, other, sign) in [(&include, &exclude, ""), (&exclude, &include, "-")] {
                let token = format!("{sign}tag:{name}");
                button.set_active(self.tokens.borrow().contains(&token));
                let (s, other) = (self.clone(), other.downgrade());
                button.connect_clicked(move |b| {
                    if b.is_active() {
                        if let Some(other) = other.upgrade() {
                            other.set_active(false);
                        }
                        push(&mut s.tokens.borrow_mut(), token.clone());
                    } else {
                        s.tokens.borrow_mut().retain(|t| t != &token);
                    }
                    s.show();
                });
                row.append(button);
            }
            list.append(&row);
        }
        if list.first_child().is_none() {
            list.append(&label("No matching tags in your stash", &["subtle"]));
        }
    }
    /// Turn typed words into chips. Without `all` the last word is unfinished.
    fn enclose(&self, all: bool) {
        let text = self.entry.text().to_string();
        let (done, rest) = if all {
            (text.as_str(), "")
        } else {
            match text.rfind(char::is_whitespace) {
                Some(i) => (&text[..i], text[i..].trim_start()),
                None => return,
            }
        };
        for word in done.split_whitespace() {
            if let Some(token) = finish(&self.counts.borrow(), word) {
                push(&mut self.tokens.borrow_mut(), token);
            }
        }
        if rest != text {
            self.entry.set_text(rest);
            self.entry.set_position(-1);
        }
        self.popup.popdown();
        self.show();
    }
    fn show(&self) {
        clear(&self.chips);
        let tokens = self.tokens.borrow().clone();
        self.scroll.set_visible(!tokens.is_empty());
        self.entry.set_placeholder_text(
            tokens
                .is_empty()
                .then_some("Search tags, artists, or post IDs"),
        );
        for token in tokens {
            let b = gtk::Button::new();
            b.set_focus_on_click(false);
            b.set_valign(gtk::Align::Center);
            b.set_tooltip_text(Some(&format!("Remove {token}")));
            let body = token.trim_start_matches('-');
            let name = body.strip_prefix("tag:").unwrap_or(body);
            let counts = self.counts.borrow();
            let group = match counts.0.get(name) {
                Some(known) if body.starts_with("tag:") => known.group,
                _ => "other",
            };
            chip_class(&b, group);
            let r = hbox(5);
            if token.starts_with('-') {
                b.add_css_class("excluded");
                r.append(&label("−", &[]));
            }
            r.append(&chip_label(name));
            let x = icon("close");
            x.set_pixel_size(10);
            r.append(&x);
            b.set_child(Some(&r));
            drop(counts);
            let s = self.clone();
            b.connect_clicked(move |_| {
                s.tokens.borrow_mut().retain(|t| *t != token);
                s.show();
                s.entry.grab_focus();
            });
            self.chips.append(&b);
        }
        // Keep the newest chip in view once it has a size.
        let adj = self.scroll.hadjustment();
        glib::idle_add_local_once(move || adj.set_value(adj.upper()));
        let f = self.changed.borrow().clone();
        if let Some(f) = f {
            f();
        }
    }
    fn suggest(&self) {
        self.popup.popdown();
        let counts = self.counts.borrow();
        let matches = suggestions(&counts, &self.entry.text());
        if matches.is_empty() {
            return;
        }
        let list = vbox(0);
        list.add_css_class("menu-list");
        list.set_width_request(self.entry.width().max(260));
        for (name, known, exclude) in matches {
            let b = gtk::Button::new();
            b.add_css_class("flat");
            b.set_focus_on_click(false);
            let r = hbox(8);
            let chip = hbox(0);
            chip_class(&chip, known.group);
            if exclude {
                chip.add_css_class("excluded");
            }
            chip.append(&chip_label(name));
            r.append(&chip);
            let n = label(&thousands(known.count), &["subtle"]);
            n.set_hexpand(true);
            n.set_xalign(1.);
            r.append(&n);
            b.set_child(Some(&r));
            let token = format!("{}tag:{name}", if exclude { "-" } else { "" });
            let s = self.clone();
            b.connect_clicked(move |_| {
                s.popup.popdown();
                s.entry.set_text("");
                s.add(&token);
            });
            list.append(&b);
        }
        self.popup.set_child(Some(&list));
        self.popup.popup();
    }

    pub fn set_index(&self, counts: Index) {
        self.popup.popdown();
        self.counts.replace(counts);
    }
    pub fn learn(&self, items: &[Item]) {
        self.counts.borrow_mut().add(items);
    }
    pub fn adjust(&self, name: &str, delta: isize) {
        self.counts.borrow_mut().adjust("personal", name, delta);
    }
    pub fn inspect(&self, item: Option<&Item>, numbers: bool, remove: Rc<dyn Fn(&str)>) {
        clear(&self.tags);
        let Some(item) = item else { return };
        let counts = self.counts.borrow();
        let all = item.tags.list();
        for group in GROUPS {
            let names: Vec<_> = all.iter().filter(|t| t.0 == group).map(|t| t.1).collect();
            if names.is_empty() {
                continue;
            }
            let head = group_head(&(group[..1].to_uppercase() + &group[1..]), names.len());
            self.tags.append(&head);
            let list = adw::WrapBox::builder()
                .child_spacing(5)
                .line_spacing(5)
                .css_classes(["tag-wrap"])
                .build();
            let closed = self.closed.borrow().contains(group);
            head.set_active(!closed);
            list.set_visible(!closed);
            let (l, memory) = (list.clone(), self.closed.clone());
            head.connect_toggled(move |h| {
                l.set_visible(h.is_active());
                if h.is_active() {
                    memory.borrow_mut().remove(group);
                } else {
                    memory.borrow_mut().insert(group);
                }
            });
            for name in names {
                let chip = hbox(0);
                chip_class(&chip, group);
                let b = gtk::Button::new();
                b.add_css_class("flat");
                b.set_tooltip_text(Some(&format!("Search {name}")));
                let r = hbox(6);
                r.append(&chip_label(name));
                let count = counts.0.get(name).map_or(1, |k| k.count);
                let n = label(&thousands(count), &["subtle"]);
                n.set_visible(numbers);
                r.append(&n);
                b.set_child(Some(&r));
                let (s, token) = (self.clone(), format!("tag:{name}"));
                b.connect_clicked(move |_| s.add(&token));
                chip.append(&b);
                let personal = group == "personal";
                let x = icon_button(
                    if personal { "close" } else { "minus" },
                    &format!("{} {name}", if personal { "Remove" } else { "Exclude" }),
                );
                x.child()
                    .and_downcast::<gtk::Image>()
                    .unwrap()
                    .set_pixel_size(10);
                x.add_css_class("minus");
                let (s, remove) = (self.clone(), remove.clone());
                x.connect_clicked(move |_| {
                    if personal {
                        remove(name);
                    } else {
                        s.add(&format!("-tag:{name}"));
                    }
                });
                chip.append(&x);
                list.append(&chip);
            }
            self.tags.append(&list);
        }
    }
}

pub fn install(entry: &gtk::SearchEntry, field: &gtk::Box, tags: &gtk::Box) -> Search {
    entry.set_tooltip_text(Some(
        "Space or Enter finishes a term, Tab accepts the first suggestion. Use - to exclude.",
    ));
    // The built-in magnifier would sit between the chips and the text.
    if let Some(image) = entry.first_child().and_downcast::<gtk::Image>() {
        image.set_visible(false);
    }
    let chips = hbox(5);
    let scroll = gtk::ScrolledWindow::builder()
        .child(&chips)
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_width(true)
        .max_content_width(300)
        .visible(false)
        .build();
    field.prepend(&scroll);
    let glass = icon("search");
    glass.set_margin_start(9);
    glass.set_margin_end(5);
    field.prepend(&glass);
    let popup = gtk::Popover::builder()
        .autohide(false)
        .has_arrow(false)
        .position(gtk::PositionType::Bottom)
        .build();
    popup.set_parent(entry);
    let p = popup.clone();
    entry.connect_unrealize(move |_| {
        if p.parent().is_some() {
            p.unparent()
        }
    });
    let search = Search(Rc::new(Inner {
        entry: entry.clone(),
        chips,
        scroll,
        tags: tags.clone(),
        counts: Default::default(),
        popup: popup.clone(),
        closed: Default::default(),
        tokens: Default::default(),
        changed: Default::default(),
    }));
    let focus = gtk::EventControllerFocus::new();
    let p = popup.clone();
    focus.connect_leave(move |_| p.popdown());
    entry.add_controller(focus.clone());
    let s = search.clone();
    entry.connect_changed(move |entry| {
        if entry.text().contains(char::is_whitespace) {
            // Leave the edit in progress before rewriting the text.
            let s = s.clone();
            glib::idle_add_local_once(move || s.enclose(false));
        }
    });
    let s = search.clone();
    entry.connect_search_changed(move |_| {
        if focus.contains_focus() {
            s.suggest();
        } else {
            s.popup.popdown();
        }
    });
    let s = search.clone();
    entry.connect_activate(move |_| s.enclose(true));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let s = search.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gdk::Key::BackSpace && s.entry.text().is_empty() {
            let removed = s.tokens.borrow_mut().pop();
            if removed.is_some() {
                s.show();
            }
            return glib::Propagation::Stop;
        }
        if s.popup.is_visible() {
            let first = s.popup.child().and_then(|list| list.first_child());
            match (key, first) {
                (gdk::Key::Escape, _) => s.popup.popdown(),
                (gdk::Key::Down, Some(row)) => {
                    row.grab_focus();
                }
                (gdk::Key::Tab, Some(row)) => {
                    row.downcast::<gtk::Button>().unwrap().emit_clicked();
                }
                _ => return glib::Propagation::Proceed,
            }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    entry.add_controller(keys);
    search.show();
    search
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(path: &str, tags: &[&str]) -> Item {
        Item {
            id: 1,
            path: path.into(),
            tags: tags.iter().map(|name| ("general", *name)).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn source_is_independent_of_manual_import_and_accepts_new_providers() {
        let local = item("drawing.png", &["dragon"]);
        let remote = Item {
            manually_imported: true,
            post: Some(crate::library::PostInfo {
                account: "e621:fixture",
                ..Default::default()
            }),
            ..local.clone()
        };
        assert!(predicate("source:local tag:dragon")(&local));
        assert!(!predicate("source:local")(&remote));
        assert!(predicate("SOURCE:E621 -source:local")(&remote));
        assert!(!predicate("-source:e621")(&remote));
        let future = Item {
            post: Some(crate::library::PostInfo {
                account: "example:account",
                ..Default::default()
            }),
            ..local
        };
        assert!(predicate("source:example")(&future));
        let mut index = Index::default();
        index.add(&[remote, future]);
        assert!(index.1.contains("example"));
        assert_eq!(
            finish(&index, "SOURCE:EXAMPLE").as_deref(),
            Some("source:example")
        );
        assert!(suggestions(&index, "source:e").is_empty());
    }

    #[test]
    fn combine_paths_and_exact_tags() {
        let a = item("SnowCat.jpg", &["snow", "dragon"]);
        assert!(predicate("cat TAG:DRAGON -fox")(&a));
        assert!(predicate("-tag:cat file:jpg")(&a));
        assert!(!predicate("tag:cat")(&a));
        assert!(!predicate("-dragon")(&a));
        assert!(!predicate("drag")(&a));
        assert!(predicate(" - tag: ")(&a));
        assert!(predicate("type:image -type:gif -rating:s -id:5")(&a));
        let post = Item {
            post: Some(crate::library::PostInfo {
                id: 482,
                rating: Some("q"),
                ..Default::default()
            }),
            ..item("b.webm", &[])
        };
        assert!(predicate("482 #482 id:482 type:video rating:questionable")(
            &post
        ));
        assert!(!predicate("48")(&post));
    }

    #[test]
    fn discovery_matches_parts_and_ranks_common_tags() {
        let mut counts = Index::default();
        counts.add(&[
            item("a", &["red_dragon", "western_dragon"]),
            item("b", &["western_dragon", "fox"]),
        ]);
        counts.adjust("artist", "dragonfall", 1);
        let names = |text: &str, group| -> Vec<String> {
            let found = counts.discover(text, group);
            found.into_iter().map(|(name, _)| name.to_owned()).collect()
        };
        assert_eq!(
            names("DRAG", None),
            ["western_dragon", "dragonfall", "red_dragon"]
        );
        assert_eq!(names("dragon west", None), ["western_dragon"]);
        assert_eq!(names("", Some("artist")), ["dragonfall"]);
        assert!(names("wolf", None).is_empty());
    }

    #[test]
    fn completions_count_files_and_preserve_negation() {
        let mut counts = Index::default();
        counts.add(&[item("a", &["dog", "dog", "dragon"]), item("b", &["dog"])]);
        let result = suggestions(&counts, "snow -D");
        assert_eq!(result.len(), 2);
        assert_eq!(
            (result[0].0, result[0].1.count, result[0].2),
            ("dog", 2, true)
        );
        assert!(suggestions(&counts, "snow ").is_empty());
        assert!(suggestions(&counts, "file:d").is_empty());
        let mut tokens = vec![];
        for word in ["snow", "DOG", "-dog", "file:dog", "tag:"] {
            if let Some(t) = finish(&counts, word) {
                push(&mut tokens, t);
            }
        }
        assert_eq!(tokens, ["snow", "-tag:dog", "file:dog"]);
        counts.adjust("personal", "dragon", -1);
        assert!(suggestions(&counts, "dragon").is_empty());
    }
}

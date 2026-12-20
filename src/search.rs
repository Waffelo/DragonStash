//! Bare terms match filenames or exact tags. Explicit tag: and file: scopes
//! disambiguate a tag from an identically named file. All terms must hold.
use crate::{
    library::{Item, Kind},
    widgets::*,
};
use gtk::{gdk, glib, prelude::*};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashSet},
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
}

struct Term {
    scope: Scope,
    exclude: bool,
    value: String,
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

/// Stored tags are lowercase on every import path, as are parsed terms.
pub fn predicate(query: &str) -> impl Fn(&Item) -> bool + use<> {
    let terms: Vec<_> = query.split_whitespace().filter_map(parse).collect();
    let use_path = terms
        .iter()
        .any(|t| matches!(t.scope, Scope::Any | Scope::File));
    move |item| {
        let path = use_path.then(|| item.path.to_string_lossy().to_lowercase());
        terms.iter().all(|term| {
            let tag = || item.tags.iter().any(|(_, name)| *name == term.value);
            let file = || path.as_ref().is_some_and(|p| p.contains(&term.value));
            let post = || {
                item.post
                    .as_ref()
                    .is_some_and(|p| term.value.parse() == Ok(p.id))
            };
            let matched = match term.scope {
                Scope::Any => file() || tag() || post(),
                Scope::Tag => tag(),
                Scope::File => file(),
                Scope::Post => post(),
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
                    .and_then(|p| p.rating.as_deref())
                    .is_some_and(|r| term.value.starts_with(r)),
            };
            matched != term.exclude
        })
    }
}

// Sorted by tag name for logarithmic prefix lookup on each search change.
#[derive(Default)]
pub struct Index(pub BTreeMap<String, usize>);

impl Index {
    pub fn add(&mut self, items: &[Item]) {
        let mut seen = HashSet::new();
        for item in items {
            seen.clear();
            for (_, name) in &item.tags {
                if seen.insert(name) {
                    *self.0.entry(name.clone()).or_default() += 1;
                }
            }
        }
    }
    /// Follow a personal tag edit without recounting the library.
    pub fn adjust(&mut self, name: &str, delta: isize) {
        let n = self.0.entry(name.to_owned()).or_default();
        *n = n.saturating_add_signed(delta);
        if *n == 0 {
            self.0.remove(name);
        }
    }
}

fn suggestions<'a>(counts: &'a Index, query: &str) -> Vec<(&'a String, usize, bool)> {
    let token = query.rsplit(char::is_whitespace).next().unwrap_or_default();
    let Some(term) = parse(token) else {
        return vec![];
    };
    if !matches!(term.scope, Scope::Any | Scope::Tag) {
        return vec![];
    }
    counts
        .0
        .range(term.value.clone()..)
        .take_while(|(name, _)| name.starts_with(&term.value))
        .take(6)
        .map(|(name, count)| (name, *count, term.exclude))
        .collect()
}

fn tag_query(query: &str, name: &str, exclude: bool, complete: bool) -> String {
    let mut tokens: Vec<_> = query.split_whitespace().collect();
    if complete {
        tokens.pop();
    }
    tokens.retain(|token| {
        !parse(token).is_some_and(|t| matches!(t.scope, Scope::Any | Scope::Tag) && t.value == name)
    });
    let tag = format!("{}tag:{name}", if exclude { "-" } else { "" });
    tokens.push(&tag);
    tokens.join(" ") + " "
}

fn choose(entry: &gtk::SearchEntry, name: &str, exclude: bool, complete: bool) {
    entry.set_text(&tag_query(&entry.text(), name, exclude, complete));
    entry.grab_focus();
    entry.set_position(-1);
}

fn tag_button(
    entry: &gtk::SearchEntry,
    name: &str,
    count: usize,
    exclude: bool,
    complete: bool,
) -> gtk::Button {
    let button = gtk::Button::new();
    button.add_css_class("flat");
    button.set_hexpand(true);
    button.set_focus_on_click(false);
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let label = gtk::Label::new(Some(name));
    label.set_xalign(0.);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_hexpand(true);
    row.append(&label);
    let number = gtk::Label::new(Some(&count.to_string()));
    number.add_css_class("dim-label");
    row.append(&number);
    button.set_child(Some(&row));
    let action = if exclude { "Exclude" } else { "Include" };
    button.set_tooltip_text(Some(&format!("{action} {name}")));
    let entry = entry.downgrade();
    let name = name.to_owned();
    button.connect_clicked(move |_| {
        if let Some(entry) = entry.upgrade() {
            choose(&entry, &name, exclude, complete)
        }
    });
    button
}

#[derive(Clone)]
pub struct Search {
    entry: gtk::SearchEntry,
    tags: gtk::Box,
    counts: Rc<RefCell<Index>>,
    popup: gtk::Popover,
    closed: Rc<RefCell<HashSet<&'static str>>>,
}

impl Search {
    pub fn set_index(&self, counts: Index) {
        self.popup.popdown();
        self.counts.replace(counts);
    }

    pub fn adjust(&self, name: &str, delta: isize) {
        self.counts.borrow_mut().adjust(name, delta);
    }
    pub fn inspect(&self, item: Option<&Item>, numbers: bool, remove: Rc<dyn Fn(&str)>) {
        clear(&self.tags);
        let Some(item) = item else { return };
        let counts = self.counts.borrow();
        const ORDER: [&str; 10] = [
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
        for group in ORDER {
            let names: Vec<_> = item
                .tags
                .iter()
                .filter(|(g, _)| g == group)
                .map(|(_, n)| n)
                .collect();
            if names.is_empty() {
                continue;
            }
            let head = gtk::ToggleButton::new();
            head.add_css_class("flat");
            head.add_css_class("tag-head");
            let r = hbox(8);
            r.append(&icon("down"));
            let title = label(&(group[..1].to_uppercase() + &group[1..]), &[]);
            title.set_hexpand(true);
            r.append(&title);
            r.append(&label(&names.len().to_string(), &["subtle"]));
            head.set_child(Some(&r));
            self.tags.append(&head);
            let list = vbox(0);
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
                let row = hbox(0);
                row.add_css_class("tag-row");
                let count = counts.0.get(name).copied().unwrap_or(1);
                let b = tag_button(&self.entry, name, count, false, false);
                b.add_css_class("tag");
                let parts = b.child().unwrap();
                parts
                    .first_child()
                    .unwrap()
                    .add_css_class(&format!("tag-{group}"));
                parts.last_child().unwrap().set_visible(numbers);
                row.append(&b);
                let personal = group == "personal";
                let x = icon_button(
                    if personal { "close" } else { "minus" },
                    &format!("{} {name}", if personal { "Remove" } else { "Exclude" }),
                );
                x.add_css_class("minus");
                let (entry, name, remove) = (self.entry.downgrade(), name.clone(), remove.clone());
                x.connect_clicked(move |_| {
                    if personal {
                        remove(&name);
                    } else if let Some(entry) = entry.upgrade() {
                        choose(&entry, &name, true, false);
                    }
                });
                row.append(&x);
                list.append(&row);
            }
            self.tags.append(&list);
        }
    }
}

pub fn install(entry: &gtk::SearchEntry, tag_box: &gtk::Box) -> Search {
    entry.set_placeholder_text(Some("Search tags, artists, or post IDs"));
    entry.set_tooltip_text(Some("Combine tags and filenames with spaces. Use - to exclude, tag: for exact tags or file: for paths."));
    let counts = Rc::new(RefCell::new(Index::default()));
    let popup = gtk::Popover::builder()
        .autohide(false)
        .has_arrow(false)
        .position(gtk::PositionType::Bottom)
        .build();
    let focus = gtk::EventControllerFocus::new();
    let p = popup.clone();
    focus.connect_leave(move |_| p.popdown());
    entry.add_controller(focus.clone());
    let p = popup.clone();
    entry.connect_unrealize(move |_| {
        if p.parent().is_some() {
            p.unparent()
        }
    });
    let p = popup.clone();
    let index = counts.clone();
    entry.connect_search_changed(move |entry| {
        p.popdown();
        if !focus.contains_focus() {
            return;
        }
        let index = index.borrow();
        let matches = suggestions(&index, &entry.text());
        if matches.is_empty() {
            return;
        }
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.set_width_request(entry.width().max(180));
        for (name, count, exclude) in matches {
            let b = tag_button(entry, name, count, exclude, true);
            let weak = p.downgrade();
            b.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.popdown()
                }
            });
            list.append(&b);
        }
        p.set_child(Some(&list));
        if p.parent().is_none() {
            p.set_parent(entry);
        }
        p.popup();
    });
    let p = popup.clone();
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_, key, _, _| {
        if p.is_visible() {
            if key == gdk::Key::Escape {
                p.popdown();
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::Down
                && let Some(row) = p.child().and_then(|list| list.first_child())
            {
                row.grab_focus();
                return glib::Propagation::Stop;
            }
        }
        glib::Propagation::Proceed
    });
    entry.add_controller(keys);
    Search {
        entry: entry.clone(),
        tags: tag_box.clone(),
        counts,
        popup,
        closed: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(path: &str, tags: &[&str]) -> Item {
        Item {
            id: 1,
            path: path.into(),
            tags: tags
                .iter()
                .map(|name| ("general".into(), name.to_string()))
                .collect(),
            ..Default::default()
        }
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
                rating: Some("q".into()),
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
    fn completions_count_files_and_preserve_negation() {
        let mut counts = Index::default();
        counts.add(&[item("a", &["dog", "dog", "dragon"]), item("b", &["dog"])]);
        let result = suggestions(&counts, "snow -D");
        assert_eq!(result.len(), 2);
        assert_eq!(
            (result[0].0.as_str(), result[0].1, result[0].2),
            ("dog", 2, true)
        );
        assert!(suggestions(&counts, "snow ").is_empty());
        assert!(suggestions(&counts, "file:d").is_empty());
        assert_eq!(tag_query("snow -D", "dog", true, true), "snow -tag:dog ");
        assert_eq!(
            tag_query("file:dog -tag:dog", "dog", false, false),
            "file:dog tag:dog "
        );
    }
}

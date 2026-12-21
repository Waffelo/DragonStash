//! Tag names are stored once for the whole program. Files only hold numbers,
//! because a large library repeats the same few thousand names millions of times.
use std::{
    collections::HashMap,
    sync::{
        RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone, Copy)]
struct Entry {
    group: &'static str,
    name: &'static str,
    /// The first tag with this name, whatever its group.
    first: u32,
}
#[derive(Default)]
struct Table {
    entries: Vec<Entry>,
    names: HashMap<&'static str, Vec<u32>>,
    /// Group and account names, of which there are only a few.
    words: Vec<&'static str>,
}
static TABLE: RwLock<Option<Table>> = RwLock::new(None);
/// Entries are never removed, so a changed count means there are new names.
static COUNT: AtomicUsize = AtomicUsize::new(0);

fn read<T>(f: impl FnOnce(&Table) -> T) -> T {
    if let Some(table) = TABLE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return f(table);
    }
    f(&Table::default())
}
fn write<T>(f: impl FnOnce(&mut Table) -> T) -> T {
    let mut table = TABLE.write().unwrap_or_else(|e| e.into_inner());
    f(table.get_or_insert_default())
}
impl Table {
    fn word(&mut self, text: &str) -> &'static str {
        if let Some(word) = self.words.iter().find(|w| **w == text) {
            return word;
        }
        let word: &'static str = Box::leak(text.into());
        self.words.push(word);
        word
    }
    fn find(&self, group: &str, name: &str) -> Option<u32> {
        let same = self.names.get(name)?;
        let mut same = same.iter().copied();
        same.find(|&id| self.entries[id as usize].group == group)
    }
    fn intern(&mut self, group: &str, name: &str) -> u32 {
        if let Some(id) = self.find(group, name) {
            return id;
        }
        let id = self.entries.len() as u32;
        let group = self.word(group);
        let (name, first) = match self.names.get_key_value(name) {
            Some((name, ids)) => (*name, ids[0]),
            None => (&*Box::leak(Box::<str>::from(name)), id),
        };
        self.names.entry(name).or_default().push(id);
        self.entries.push(Entry { group, name, first });
        COUNT.store(self.entries.len(), Ordering::Release);
        id
    }
}

/// Keep one copy of a word that many files share, such as an account name.
/// It stays until the program ends, so never pass unbounded text.
pub fn word(text: &str) -> &'static str {
    let known = read(|t| t.words.iter().find(|w| **w == text).copied());
    known.unwrap_or_else(|| write(|t| t.word(text)))
}
/// The stored copy of a tag name.
pub fn name(text: &str) -> &'static str {
    let known = read(|t| t.names.get_key_value(text).map(|(name, _)| *name));
    // Only an edit to a file that is not loaded gets here.
    known.unwrap_or_else(|| word(text))
}
/// Number of a tag, for building many lists from the same names.
pub fn intern(group: &str, name: &str) -> u32 {
    let known = read(|t| t.find(group, name));
    known.unwrap_or_else(|| write(|t| t.intern(group, name)))
}

/// The tags of one file, ordered by number.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tags(Box<[u32]>);
impl Tags {
    pub fn new(mut ids: Vec<u32>) -> Self {
        ids.sort_unstable();
        ids.dedup();
        Self(ids.into())
    }
    /// Groups and names in alphabetical order, with personal tags at the end.
    pub fn list(&self) -> Vec<(&'static str, &'static str)> {
        let mut list: Vec<_> = read(|t| {
            let entry = |id: &u32| t.entries[*id as usize];
            self.0
                .iter()
                .map(entry)
                .map(|e| (e.group, e.name))
                .collect()
        });
        list.sort_unstable_by_key(|&(group, name)| (group == "personal", group, name));
        list
    }
    /// Add or remove one tag. Returns true if that changed anything.
    pub fn set(&mut self, group: &str, name: &str, on: bool) -> bool {
        let id = intern(group, name);
        let had = self.0.binary_search(&id).is_ok();
        if had != on {
            let mut ids = std::mem::take(&mut self.0).into_vec();
            if on {
                ids.push(id);
            } else {
                ids.retain(|i| *i != id);
            }
            *self = Self::new(ids);
        }
        had != on
    }
}
impl<G: AsRef<str>, N: AsRef<str>> FromIterator<(G, N)> for Tags {
    fn from_iter<I: IntoIterator<Item = (G, N)>>(tags: I) -> Self {
        let ids = tags.into_iter();
        Self::new(ids.map(|(g, n)| intern(g.as_ref(), n.as_ref())).collect())
    }
}

/// Finds a name in any group. Notices names that are added later.
pub struct Finder {
    name: String,
    ids: std::cell::RefCell<(usize, Vec<u32>)>,
}
impl Finder {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ids: Default::default(),
        }
    }
    pub fn matches(&self, tags: &Tags) -> bool {
        let mut ids = self.ids.borrow_mut();
        let count = COUNT.load(Ordering::Acquire);
        if ids.0 != count {
            *ids = (
                count,
                read(|t| t.names.get(self.name.as_str()).cloned().unwrap_or_default()),
            );
        }
        ids.1.iter().any(|id| tags.0.binary_search(id).is_ok())
    }
}

/// Files per tag name. A name in two groups of one file counts once.
pub fn count<'a>(
    files: impl Iterator<Item = &'a Tags>,
) -> Vec<(&'static str, &'static str, usize)> {
    read(|t| {
        let mut counts = HashMap::<u32, (u32, usize)>::new();
        let mut seen = vec![];
        for tags in files {
            seen.clear();
            for &id in &tags.0 {
                let first = t.entries[id as usize].first;
                // Only names in several groups can repeat.
                if t.names[t.entries[id as usize].name].len() > 1 {
                    if seen.contains(&first) {
                        continue;
                    }
                    seen.push(first);
                }
                counts.entry(first).or_insert((id, 0)).1 += 1;
            }
        }
        let named = counts.into_values().map(|(id, n)| {
            let e = t.entries[id as usize];
            (e.group, e.name, n)
        });
        named.collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_names_and_follow_edits() {
        let mut a = Tags::from_iter([("personal", "zz_a"), ("lore", "zz_b"), ("lore", "zz_b")]);
        assert_eq!(a.list(), [("lore", "zz_b"), ("personal", "zz_a")]);
        assert_eq!(a, Tags::from_iter([("lore", "zz_b"), ("personal", "zz_a")]));
        // The name does not exist anywhere when the search starts.
        let later = Finder::new("zz_later");
        assert!(!later.matches(&a));
        assert!(a.set("personal", "zz_later", true) && !a.set("personal", "zz_later", true));
        assert!(later.matches(&a));
        assert!(a.set("personal", "zz_later", false) && !later.matches(&a));
        // One file with the same name in two groups.
        let b = Tags::from_iter([("lore", "zz_a"), ("personal", "zz_a")]);
        let counts = count([&a, &b].into_iter());
        let of = |name| counts.iter().find(|c| c.1 == name).unwrap().2;
        assert_eq!((counts.len(), of("zz_a"), of("zz_b")), (2, 2, 1));
        assert!(Finder::new("zz_a").matches(&b));
    }
}

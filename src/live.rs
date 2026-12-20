//! Adds rows to the open library without disturbing someone who is browsing.
use super::*;
use std::collections::{HashMap, HashSet};

/// Pause between two looks at the database during a sync.
const PAUSE: Duration = Duration::from_millis(1500);
/// Past this many edits, one large model change is cheaper.
const EDITS: usize = 200;

#[derive(Default)]
pub struct Live {
    /// Rows kept back while the user is scrolled down or viewing a file.
    held: RefCell<Vec<glib::Object>>,
    dirty: Cell<bool>,
    pub running: Cell<bool>,
    /// Rows that fade in when their picture is ready.
    fresh: RefCell<HashSet<i64>>,
    glide: RefCell<Option<adw::TimedAnimation>>,
}
impl Live {
    pub fn arrived(&self, id: i64) -> bool {
        self.fresh.borrow_mut().remove(&id)
    }
}
/// Place of a row in one of the model's pages, and what to put there.
type Edit = (gio::ListStore, u32, Option<glib::Object>);

fn same(a: &glib::Object, b: &glib::Object) -> bool {
    let row = |o: &glib::Object| o.clone().downcast::<glib::BoxedAnyObject>().unwrap();
    let (a, b) = (row(a), row(b));
    *a.borrow::<Item>() == *b.borrow::<Item>()
}

impl Explorer {
    fn at_top(&self) -> bool {
        self.get::<gtk::ScrolledWindow>("gallery")
            .vadjustment()
            .value()
            < 4.
    }
    /// True if a new row could move what the user is looking at.
    fn browsing(&self) -> bool {
        let random = matches!(self.page.get(), Page::Library(View::Random | View::Pool(_)));
        let appends = self.settings.borrow().sort == 1 && !random;
        self.viewer.borrow().is_some() || !(self.at_top() || appends)
    }
    fn stores(&self) -> Vec<gio::ListStore> {
        (0..self.pages.n_items())
            .filter_map(|i| self.pages.item(i).and_downcast())
            .collect()
    }

    /// Look for files that a running sync has saved since the last look.
    pub fn grow(&self) {
        self.live.dirty.set(true);
        if self.live.running.replace(true) {
            return;
        }
        let s = self.clone();
        glib::spawn_future_local(async move {
            while s.live.dirty.take() {
                let root = s.root.borrow().clone();
                // A library load reads the same rows itself.
                let Some(root) = root.filter(|_| !s.working.get()) else {
                    break;
                };
                let mut after = 0;
                let mut lost = vec![];
                for o in s.all().chain(s.live.held.borrow().iter().cloned()) {
                    let row = item(&o);
                    after = after.max(row.id);
                    if row.missing && lost.len() < 500 {
                        lost.push((row.id, root.join(&row.path)));
                    }
                }
                let found = engine::with(root.clone(), async move |db| {
                    let mut back = vec![];
                    for (id, path) in lost {
                        if path.is_file() {
                            let rows = db.page(id - 1, 1).await?;
                            back.extend(rows.into_iter().filter(|r| r.id == id));
                        }
                    }
                    Ok((back, db.page(after, 256).await?))
                })
                .await;
                let here = s.root.borrow().as_ref() == Some(&root) && !s.working.get();
                if let Ok((back, new)) = found
                    && here
                {
                    if new.len() == 256 {
                        s.live.dirty.set(true);
                    }
                    s.search.learn(&new);
                    // These have a picture now, so they fade in too.
                    let ids = back.iter().map(|r| r.id);
                    s.live.fresh.borrow_mut().extend(ids);
                    let object = |r| glib::BoxedAnyObject::new(r).upcast::<glib::Object>();
                    let mut back: HashMap<_, _> =
                        back.into_iter().map(|r| (r.id, object(r))).collect();
                    if !back.is_empty() {
                        s.edit_rows(|id, _| back.remove(&id).map(Some));
                        s.recount();
                    }
                    s.absorb(new.into_iter().map(object).collect());
                }
                glib::timeout_future(PAUSE).await;
            }
            s.live.running.set(false);
        });
    }

    /// Change rows where they are. `change` returns None to leave a row alone
    /// and Some(None) to remove it.
    fn edit_rows(
        &self,
        mut change: impl FnMut(i64, &glib::Object) -> Option<Option<glib::Object>>,
    ) {
        let mut edits: Vec<Edit> = vec![];
        for store in self.stores() {
            for (i, o) in store.iter::<glib::Object>().flatten().enumerate() {
                if let Some(new) = change(item_id(&o), &o) {
                    edits.push((store.clone(), i as u32, new));
                }
            }
        }
        if edits.is_empty() {
            return;
        }
        let chosen: HashSet<_> = self.chosen().iter().map(item_id).collect();
        let adj = self.get::<gtk::ScrolledWindow>("gallery").vadjustment();
        let top = adj.value();
        if edits.len() > EDITS {
            let mut edits: HashMap<_, _> = edits
                .into_iter()
                .map(|(store, i, new)| ((store, i), new))
                .collect();
            let page = gio::ListStore::new::<glib::BoxedAnyObject>();
            let mut rows = vec![];
            for store in self.stores() {
                for (i, o) in store.iter::<glib::Object>().flatten().enumerate() {
                    rows.extend(edits.remove(&(store.clone(), i as u32)).unwrap_or(Some(o)));
                }
            }
            page.extend_from_slice(&rows);
            self.pages.splice(0, self.pages.n_items(), &[page]);
        } else {
            // Backwards, so earlier positions stay valid.
            for (store, i, new) in edits.into_iter().rev() {
                store.splice(i, 1, new.as_slice());
            }
        }
        let keep = gtk::Bitset::new_empty();
        for i in 0..self.filtered.n_items() {
            if self
                .filtered
                .item(i)
                .is_some_and(|o| chosen.contains(&item_id(&o)))
            {
                keep.add(i);
            }
        }
        let mask = gtk::Bitset::new_range(0, self.filtered.n_items());
        self.selection.set_selection(&keep, &mask);
        glib::idle_add_local_once(move || adj.set_value(top));
    }

    /// Match the model to a complete read of the library.
    pub fn replace_rows(&self, fresh: &[gio::ListStore]) {
        self.save_note();
        self.live.held.borrow_mut().clear();
        let mut rows: HashMap<_, _> = fresh
            .iter()
            .flat_map(|page| page.iter::<glib::Object>().flatten().collect::<Vec<_>>())
            .map(|o| (item_id(&o), o))
            .collect();
        self.edit_rows(|id, old| match rows.remove(&id) {
            Some(new) if same(old, &new) => None,
            new => Some(new),
        });
        let mut new: Vec<_> = rows.into_values().collect();
        new.sort_by_key(item_id);
        self.absorb(new);
    }

    /// Show new rows, or keep them back if they would move the view.
    fn absorb(&self, mut rows: Vec<glib::Object>) {
        let known: HashSet<_> = self
            .all()
            .chain(self.live.held.borrow().iter().cloned())
            .map(|o| item_id(&o))
            .collect();
        rows.retain(|o| !known.contains(&item_id(o)));
        // Rows outside the current view or search cannot move anything.
        let hold = self.browsing();
        let (held, now): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|o| hold && self.filter.match_(o));
        self.live.held.borrow_mut().extend(held);
        self.add_rows(&now);
        self.show_held();
    }
    fn add_rows(&self, rows: &[glib::Object]) {
        if rows.is_empty() {
            return;
        }
        let top = self.at_top();
        self.live
            .fresh
            .borrow_mut()
            .extend(rows.iter().map(item_id));
        let page = gio::ListStore::new::<glib::BoxedAnyObject>();
        page.extend_from_slice(rows);
        self.pages.append(&page);
        if top {
            self.to_top();
        }
        self.select_first();
        self.visibility();
        self.recount();
        self.refresh_online();
        self.schedule();
    }
    /// GTK keeps the old first row in view. Glide up to the new ones.
    fn to_top(&self) {
        let s = self.clone();
        // The new rows have a place after the next layout.
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            let adj = s.get::<gtk::ScrolledWindow>("gallery").vadjustment();
            // From far away only the last part is animated.
            let from = adj.value().min(adj.page_size() * 1.2);
            if from < 1. {
                return adj.set_value(0.);
            }
            let a = adj.clone();
            let target = adw::CallbackAnimationTarget::new(move |v| a.set_value(v));
            let grid = s.get::<gtk::GridView>("grid");
            let glide = adw::TimedAnimation::new(&grid, from, 0., 320, target);
            glide.set_easing(adw::Easing::EaseOutCubic);
            glide.play();
            s.live.glide.replace(Some(glide));
        });
    }
    /// Add everything that was kept back.
    pub fn release(&self) {
        let rows = self.live.held.take();
        self.add_rows(&rows);
        self.show_held();
    }
    pub fn forget_held(&self) {
        self.live.fresh.borrow_mut().clear();
        self.live.held.borrow_mut().clear();
        self.show_held();
    }
    fn show_held(&self) {
        let n = self.live.held.borrow().len();
        let b = self.get::<gtk::Button>("new_files");
        b.set_visible(n > 0);
        if n > 0 {
            let s = if n == 1 { "" } else { "s" };
            b.set_label(&format!("Show {} new file{s}", thousands(n)));
        }
    }
    /// Scrolling back to the top shows held files on its own.
    pub fn release_at_top(&self) {
        if self.live.held.borrow().is_empty() || self.browsing() {
            return;
        }
        let s = self.clone();
        // The model must not change while GTK is placing rows.
        glib::idle_add_local_once(move || {
            if !s.browsing() {
                s.release();
            }
        });
    }
    pub fn install_live(&self) {
        // The user's own scrolling always wins.
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_propagation_phase(gtk::PropagationPhase::Capture);
        let s = self.clone();
        wheel.connect_scroll(move |_, _, _| {
            if let Some(glide) = s.live.glide.take() {
                glide.pause();
            }
            glib::Propagation::Proceed
        });
        self.get::<gtk::ScrolledWindow>("gallery")
            .add_controller(wheel);
        let s = self.clone();
        self.get::<gtk::Button>("new_files")
            .connect_clicked(move |_| {
                s.release();
                s.to_top();
            });
        let s = self.clone();
        self.get::<gtk::ScrolledWindow>("gallery")
            .vadjustment()
            .connect_value_changed(move |_| s.release_at_top());
    }
}

//! Library models, selection, and view state.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, glib::Unichar};
use oxilift_core::config::LibraryView;

use crate::backend::{path_in_location, Entry, LocationIds, Snapshot, Status};
use crate::i18n::{fill, gettext, n_, normalize_search, plural};
use crate::widgets::vbox;

mod adaptive;
mod chrome;
mod rows;
mod views;

pub use adaptive::secondary_columns_breakpoint;

type Emit = Rc<dyn Fn(Action)>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Integrated,
    Updates,
    Unmanaged,
}

impl Filter {
    fn includes(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Integrated => entry.status == Status::Integrated,
            Self::Updates => entry.update.is_some(),
            Self::Unmanaged => entry.status == Status::Unmanaged,
        }
    }

    fn empty_message(self) -> &'static str {
        match self {
            Self::All => n_("No AppImages in this folder."),
            Self::Integrated => n_("No matching AppImages in the app menu."),
            Self::Updates => n_("No known updates for these AppImages."),
            Self::Unmanaged => n_("No matching AppImages to import."),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    RecentlyUsed,
    Name,
    Size,
    RecentlyInstalled,
}

impl Sort {
    const ALL: [(Sort, &'static str, &'static str); 4] = [
        (Sort::RecentlyUsed, "recent", n_("Recently used")),
        (Sort::Name, "name", n_("Name")),
        (Sort::Size, "size", n_("Size")),
        (
            Sort::RecentlyInstalled,
            "installed",
            n_("Recently installed"),
        ),
    ];

    fn from_id(id: &str) -> Self {
        Self::ALL
            .iter()
            .find(|(_, i, _)| *i == id)
            .map_or(Sort::RecentlyUsed, |(s, _, _)| *s)
    }

    fn title(self) -> String {
        Self::ALL
            .iter()
            .find(|(s, _, _)| *s == self)
            .map(|(_, _, t)| gettext(t))
            .unwrap_or_default()
    }

    fn compare(self, a: &Entry, b: &Entry) -> std::cmp::Ordering {
        let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
        match self {
            Sort::RecentlyUsed => b
                .running
                .cmp(&a.running)
                .then(b.last_used.cmp(&a.last_used))
                .then_with(by_name),
            Sort::Name => by_name(),
            Sort::Size => b.size.cmp(&a.size).then_with(by_name),
            Sort::RecentlyInstalled => b.installed_at.cmp(&a.installed_at).then_with(by_name),
        }
    }
}

/// What the user asked the library to do; the window carries it out.
#[derive(Debug, Clone)]
pub enum Action {
    Launch(Entry),
    Locate(Entry),
    Details(Entry),
    Remove(Entry),
    Add,
    CheckUpdates,
    Adopt(Vec<PathBuf>),
    Reload,
    ViewChanged(LibraryView),
    ClearLocation,
}

#[derive(Default)]
struct Query {
    filter: Cell<Filter>,
    text: RefCell<SearchText>,
    location: RefCell<Option<PathBuf>>,
    location_ids: RefCell<LocationIds>,
    /// How the location reads in the results summary (`~/Downloads`).
    location_name: RefCell<String>,
}

impl Query {
    fn set_text(&self, text: &str) {
        *self.text.borrow_mut() = SearchText {
            entered: text.to_owned(),
            normalized: normalize_search(text),
        };
    }

    fn matches(&self, e: &Entry) -> bool {
        self.filter.get().includes(e) && self.in_location(e) && self.matches_search(e)
    }

    fn matches_search(&self, e: &Entry) -> bool {
        let text = self.text.borrow();
        text.matches(&e.name)
            || text.matches(&e.path.to_string_lossy())
            || e.id().is_some_and(|id| text.matches(id))
    }

    fn in_location(&self, e: &Entry) -> bool {
        self.location
            .borrow()
            .as_ref()
            .is_none_or(|location| path_in_location(&e.path, location, &self.location_ids.borrow()))
    }
}

#[derive(Default)]
struct SearchText {
    entered: String,
    normalized: String,
}

impl SearchText {
    fn matches(&self, value: &str) -> bool {
        let Some(first) = self.normalized.chars().next() else {
            return true;
        };
        let normalized = normalize_search(value);
        let mut remaining = normalized.as_str();
        while let Some(index) = remaining.find(&self.normalized) {
            let matched = &remaining[index..];
            // NFC can leave a letter followed by a canonical combining mark.
            let suffix = matched[self.normalized.len()..].trim_start_matches(is_variation_selector);
            if suffix
                .chars()
                .next()
                .is_none_or(|ch| ch.combining_class() == 0)
            {
                return true;
            }
            remaining = &matched[first.len_utf8()..];
        }
        false
    }
}

fn is_variation_selector(ch: char) -> bool {
    // Variation selectors control glyph presentation, including emoji style.
    matches!(
        ch,
        '\u{180b}'..='\u{180d}' | '\u{180f}' | '\u{fe00}'..='\u{fe0f}' | '\u{e0100}'..='\u{e01ef}'
    )
}

pub struct LibraryPage {
    root: adw::ToolbarView,
    store: gio::ListStore,
    filter: gtk::CustomFilter,
    selection: gtk::SingleSelection,
    query: Rc<Query>,
    sort: Rc<Cell<Sort>>,
    view: Cell<LibraryView>,
    header: chrome::Header,
    toolbar: chrome::Toolbar,
    footer: chrome::Footer,
    states: views::States,
    adoptable: RefCell<Vec<PathBuf>>,
    updates: RefCell<HashMap<String, String>>,
}

impl LibraryPage {
    pub fn new(on_action: Rc<dyn Fn(Action)>) -> Rc<Self> {
        let query = Rc::new(Query::default());
        let sort = Rc::new(Cell::new(Sort::RecentlyUsed));
        let store = gio::ListStore::new::<glib::BoxedAnyObject>();
        let filter = {
            let q = query.clone();
            gtk::CustomFilter::new(move |obj| entry_of(obj).is_some_and(|e| q.matches(&e)))
        };
        let sorter = {
            let s = sort.clone();
            gtk::CustomSorter::new(move |a, b| match (entry_of(a), entry_of(b)) {
                (Some(a), Some(b)) => s.get().compare(&a, &b).into(),
                _ => gtk::Ordering::Equal,
            })
        };
        let filtered = gtk::FilterListModel::new(Some(store.clone()), Some(filter.clone()));
        let sorted = gtk::SortListModel::new(Some(filtered), Some(sorter.clone()));
        let selection = gtk::SingleSelection::new(Some(sorted));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);

        let page = Rc::new_cyclic(|weak: &std::rc::Weak<LibraryPage>| {
            Self::build(BuildArgs {
                store,
                filter,
                sorter,
                selection,
                query,
                sort,
                on_action,
                weak: weak.clone(),
            })
        });
        page.connect_model_signals();
        page
    }

    pub fn widget(&self) -> gtk::Widget {
        self.root.clone().upcast()
    }

    pub fn restore_from(&self, old: &Self) {
        self.set_view(old.view.get());
        self.set_location(old.location(), old.query.location_name.borrow().clone());
        let search = old.toolbar.search.text();
        self.query.set_text(&search);
        self.toolbar.search.set_text(&search);
        self.focus_filter(old.query.filter.get());
        if let Some((_, id, _)) = Sort::ALL
            .iter()
            .find(|(sort, _, _)| *sort == old.sort.get())
        {
            let _ = self
                .root
                .activate_action("lib.sort", Some(&id.to_variant()));
        }
    }

    pub fn restore_selection(&self, old: &Self) {
        self.select_entry(
            old.selection
                .selected_item()
                .and_then(|item| entry_of(&item)),
        );
    }

    fn select_entry(&self, selected: Option<Entry>) -> Option<u32> {
        let selected = selected?;
        let position = (0..self.selection.n_items()).find(|&i| {
            self.selection
                .item(i)
                .and_then(|item| entry_of(&item))
                .is_some_and(|entry| {
                    (selected.id().is_some() && selected.id() == entry.id())
                        || selected.path == entry.path
                })
        })?;
        self.selection.set_selected(position);
        Some(position)
    }

    pub fn focus_search(&self) {
        self.toolbar.search.grab_focus();
    }

    fn clear_search(&self) {
        self.toolbar.search.set_text("");
        self.focus_search();
    }

    pub fn set_view(&self, view: LibraryView) {
        self.view.set(view);
        self.toolbar
            .list_toggle
            .set_active(view == LibraryView::List);
        self.toolbar
            .grid_toggle
            .set_active(view == LibraryView::Grid);
        self.refresh_visible_state();
    }

    fn focus_filter(&self, filter: Filter) {
        if let Some((_, button, _)) = self.toolbar.chips.iter().find(|(f, _, _)| *f == filter) {
            button.set_active(true);
            button.grab_focus();
        }
    }

    /// The folder filtering the list, if any.
    pub fn location(&self) -> Option<PathBuf> {
        self.query.location.borrow().clone()
    }

    /// Shows only apps in `location` (a sidebar folder); `name` is how it
    /// reads above the results.
    pub fn set_location(&self, location: Option<PathBuf>, name: String) {
        *self.query.location.borrow_mut() = location;
        *self.query.location_name.borrow_mut() = name;
        self.filter.changed(gtk::FilterChange::Different);
        self.refresh_visible_state();
    }

    /// Newer versions found by the update checker, by app id.
    pub fn set_updates(&self, updates: HashMap<String, String>) {
        if *self.updates.borrow() == updates {
            return;
        }
        *self.updates.borrow_mut() = updates;
        if self.store.n_items() == 0 {
            return; // Nothing to annotate; keeps an error or loading state up.
        }
        let entries: Vec<Entry> = (0..self.store.n_items())
            .filter_map(|i| self.store.item(i))
            .filter_map(|o| entry_of(&o))
            .collect();
        self.replace_entries(entries);
        self.refresh_visible_state();
    }

    pub fn set_checked(&self, checked: &str) {
        self.footer.check.set_text(checked);
    }

    pub fn set_footer(&self, checked: &str, apps_dir: &str) {
        self.footer.dir.set_tooltip_text(Some(apps_dir));
        self.footer.check.set_text(checked);
        self.footer.dir.set_text(apps_dir);
    }

    pub fn set_loading(&self, done: usize, total: usize) {
        self.states.loading_label.set_text(&fill(
            "Reading {} of {}",
            &[&done.to_string(), &total.to_string()],
        ));
        if self.store.n_items() == 0 {
            self.states.stack.set_visible_child_name("loading");
        }
    }

    pub fn set_error(&self, message: &str) {
        self.states.error_label.set_text(message);
        self.states.stack.set_visible_child_name("error");
    }

    pub fn set_snapshot(&self, snap: &Snapshot) {
        self.query.location_ids.replace(snap.location_ids.clone());
        if self
            .location()
            .is_some_and(|location| !snap.locations.iter().any(|(dir, _)| *dir == location))
        {
            self.set_location(None, String::new());
        }
        self.replace_entries(snap.entries.clone());
        let n = snap.in_downloads.len();
        *self.adoptable.borrow_mut() = snap.in_downloads.clone();
        self.states.adopt_button.set_visible(n > 0);
        self.states.adopt_button.set_label(&plural(
            "Adopt {n} from Downloads",
            "Adopt {n} from Downloads",
            n,
        ));
        let body = if n > 0 {
            plural(
                "Drop an .AppImage anywhere in this window, or choose one. We found {n} in Downloads you can adopt.",
                "Drop an .AppImage anywhere in this window, or choose one. We found {n} in Downloads you can adopt.",
                n,
            )
        } else {
            gettext("Drop an .AppImage anywhere in this window, or choose one.")
        };
        self.states.empty_body.set_text(&body);
        self.refresh_collection();
    }

    fn replace_entries(&self, mut entries: Vec<Entry>) {
        let updates = self.updates.borrow();
        for e in &mut entries {
            e.update = e.id().and_then(|id| updates.get(id).cloned());
        }
        let objects: Vec<glib::BoxedAnyObject> = entries
            .iter()
            .cloned()
            .map(glib::BoxedAnyObject::new)
            .collect();
        // A refresh replaces every item; keep the selected app selected so
        // keyboard actions (Enter, Delete) still have a target.
        let focused = self.focused_in_views();
        let selected = self
            .selection
            .selected_item()
            .and_then(|item| entry_of(&item));
        self.store.splice(0, self.store.n_items(), &objects);
        let position = self.select_entry(selected);
        // If the original action disappeared, leave focus somewhere Enter is safe.
        if focused.is_some_and(|w| !position.is_some_and(|pos| self.states.focus_item(pos, &w))) {
            self.focus_search();
        }
    }

    fn focused_in_views(&self) -> Option<gtk::Widget> {
        self.states
            .stack
            .root()
            .and_then(|r| r.focus())
            .filter(|f| f.is_ancestor(&self.states.column_view) || f.is_ancestor(&self.states.grid))
    }

    fn refresh_visible_state(&self) {
        // Search and filters can change while a read is pending or has failed.
        // Only a new snapshot replaces those states with collection results.
        if !matches!(
            self.states.stack.visible_child_name().as_deref(),
            Some("loading" | "error")
        ) {
            self.refresh_collection();
        }
    }

    fn refresh_collection(&self) {
        let total = self.store.n_items();
        self.toolbar.set_has_apps(total > 0);
        if total > 0 {
            self.refresh_summary();
        }

        if total == 0 {
            self.show_state("empty");
        } else if self.selection.n_items() == 0 {
            self.states.no_results.show(&self.query);
            self.show_state("noresults");
        } else {
            self.show_results();
        }
    }

    fn refresh_summary(&self) {
        let entries: Vec<_> = (0..self.store.n_items())
            .filter_map(|i| self.store.item(i).and_then(|item| entry_of(&item)))
            .filter(|entry| self.query.in_location(entry))
            .collect();
        let scoped: Vec<_> = entries
            .iter()
            .filter(|entry| self.query.matches_search(entry))
            .collect();
        let mut found = 0;
        for (filter, button, count) in &self.toolbar.chips {
            let n = scoped.iter().filter(|entry| filter.includes(entry)).count();
            count.set_text(&n.to_string());
            button.update_property(&[gtk::accessible::Property::Description(&plural(
                "{n} app", "{n} apps", n,
            ))]);
            if *filter == Filter::Unmanaged {
                found = n;
            }
        }
        let shown = self.selection.n_items() as usize;
        let text = result_count(shown, entries.len(), &self.query.location_name.borrow());
        if self.query.filter.get() == Filter::Unmanaged {
            found = 0;
        }
        self.toolbar.set_summary(&text, found);
    }

    fn show_results(&self) {
        if self.selection.n_items() > 0 {
            let page = match self.view.get() {
                LibraryView::List => "list",
                LibraryView::Grid => "grid",
            };
            self.show_state(page);
        }
    }

    fn show_state(&self, page: &str) {
        // Only the transition from loading uses motion; filtering feels immediate.
        self.states.stack.set_transition_type(
            if self.states.stack.visible_child_name().as_deref() == Some("loading") {
                gtk::StackTransitionType::Crossfade
            } else {
                gtk::StackTransitionType::None
            },
        );
        self.states.stack.set_visible_child_name(page);
    }

    fn connect_model_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.selection.connect_items_changed(move |_, _, _, _| {
            if let Some(p) = weak.upgrade() {
                p.refresh_visible_state();
            }
        });
    }
}

fn entry_of(obj: &impl IsA<glib::Object>) -> Option<Entry> {
    obj.as_ref()
        .downcast_ref::<glib::BoxedAnyObject>()
        .and_then(|b| b.try_borrow::<Entry>().ok().map(|e| e.clone()))
}

struct BuildArgs {
    store: gio::ListStore,
    filter: gtk::CustomFilter,
    sorter: gtk::CustomSorter,
    selection: gtk::SingleSelection,
    query: Rc<Query>,
    sort: Rc<Cell<Sort>>,
    on_action: Emit,
    weak: std::rc::Weak<LibraryPage>,
}

impl LibraryPage {
    fn build(a: BuildArgs) -> Self {
        let emit = a.on_action.clone();
        let header = chrome::header(&emit);
        let toolbar = chrome::toolbar(&a, &emit);
        let states = views::states(&a.selection, &emit, a.weak.clone());
        let footer = chrome::footer();

        let body = vbox(0);
        body.append(&toolbar.bar);
        body.append(&states.stack);
        let root = adw::ToolbarView::new();
        root.add_css_class("ox-content");
        root.add_top_bar(&header.bar);
        root.set_content(Some(&body));
        root.add_bottom_bar(&footer.bar);

        chrome::install_sort_action(&root, &a, &toolbar.sort_label);
        chrome::connect_search(&toolbar.search, &a);
        install_delete_key(&root, &a.selection, emit, &toolbar.search);

        Self {
            root,
            store: a.store,
            filter: a.filter,
            selection: a.selection,
            query: a.query,
            sort: a.sort,
            view: Cell::new(LibraryView::List),
            header,
            toolbar,
            footer,
            states,
            adoptable: RefCell::new(Vec::new()),
            updates: RefCell::new(HashMap::new()),
        }
    }
}

fn result_count(shown: usize, total: usize, location: &str) -> String {
    let count = if shown == total {
        plural("{n} AppImage", "{n} AppImages", shown)
    } else {
        // The noun agrees with the total: "0 of 1 AppImage".
        plural("{} of {n} AppImage", "{} of {n} AppImages", total).replacen(
            "{}",
            &shown.to_string(),
            1,
        )
    };
    if location.is_empty() {
        count
    } else {
        fill("{} in {}", &[&count, location])
    }
}

/// Delete on a selected row asks to remove it (unless typing in search).
fn install_delete_key(
    root: &adw::ToolbarView,
    selection: &gtk::SingleSelection,
    emit: Emit,
    search: &gtk::SearchEntry,
) {
    let keys = gtk::EventControllerKey::new();
    let sel = selection.clone();
    let search = search.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        // The entry's inner text widget holds focus, so check focus-within.
        let typing = search.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
        let selected = (key == gtk::gdk::Key::Delete && !typing)
            .then(|| sel.selected_item().and_then(|o| entry_of(&o)))
            .flatten();
        match selected {
            Some(e) => {
                emit(Action::Remove(e));
                glib::Propagation::Stop
            }
            None => glib::Propagation::Proceed,
        }
    });
    root.add_controller(keys);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::SourceKind;

    fn sample_entry() -> Entry {
        Entry {
            record: None,
            name: "Caffè".into(),
            version: None,
            path: "/apps/Cafe\u{301}.AppImage".into(),
            size: 0,
            status: Status::Unmanaged,
            source: SourceKind::Unknown,
            running: false,
            icon: None,
            last_used: None,
            installed_at: 0,
            update: None,
            missing: false,
            present_at: None,
            kept_sizes: Default::default(),
        }
    }

    #[gtk::test]
    #[ignore = "requires a GTK display"]
    fn unchanged_update_versions_preserve_library_items() {
        assert!(adw::init().is_ok());
        let page = LibraryPage::new(Rc::new(|_| {}));
        page.replace_entries(vec![sample_entry()]);
        let before = page.store.item(0).expect("the Library entry");

        page.set_updates(HashMap::new());

        assert_eq!(page.store.item(0), Some(before));
    }

    #[test]
    fn filtered_counts_agree_with_the_total() {
        assert_eq!(result_count(0, 1, ""), "0 of 1 AppImage");
        assert_eq!(result_count(2, 5, ""), "2 of 5 AppImages");
        assert_eq!(result_count(1, 1, ""), "1 AppImage");
    }

    #[test]
    fn search_matches_canonically_equivalent_names_and_paths() {
        let mut entry = sample_entry();
        let query = Query::default();
        for text in ["CAFFÈ", "CAFFE\u{300}", "CAFÉ.APPIMAGE"] {
            query.set_text(text);
            assert!(query.matches(&entry), "{text:?} should find the app");
        }
        query.set_text("caffe");
        assert!(!query.matches(&entry));

        entry.name = "क़".into();
        query.set_text("क़");
        assert!(query.matches(&entry));
        query.set_text("क");
        assert!(!query.matches(&entry));

        entry.name = "क़क़क".into();
        query.set_text("क़क");
        assert!(query.matches(&entry));

        entry.name = "❤️ Notes".into();
        query.set_text("❤");
        assert!(query.matches(&entry));

        entry.name = "ο\u{fe0f}\u{301} Notes".into();
        query.set_text("ο");
        assert!(!query.matches(&entry));

        entry.name = "1️⃣ Notes".into();
        query.set_text("1");
        assert!(query.matches(&entry));
    }
}

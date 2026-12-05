//! Library screen (`Main.dc.html`, `LibraryLight.dc.html`, `States.dc.html`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib, glib::Unichar};
use oxilift_core::config::LibraryView;

use crate::backend::{Entry, Snapshot, Status};
use crate::i18n::{fill, gettext, n_, plural};
use crate::widgets::vbox;

mod chrome;
mod views;

type Emit = Rc<dyn Fn(Action)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    All,
    Integrated,
    Updates,
    Unmanaged,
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
            .map(|(_, _, t)| gettext(*t))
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
    Details(Entry),
    Remove(Entry),
    Add,
    CheckUpdates,
    Adopt(Vec<PathBuf>),
    Reload,
    ViewChanged(LibraryView),
    /// Search, chips and folder were cleared from the no-results screen.
    FiltersReset,
}

#[derive(Default)]
struct Query {
    filter: Cell<Option<Filter>>,
    text: RefCell<SearchText>,
    location: RefCell<Option<PathBuf>>,
    /// How the location reads in the header (`~/Downloads`).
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
        let filter_ok = match self.filter.get().unwrap_or(Filter::All) {
            Filter::All => true,
            Filter::Integrated => e.status == Status::Integrated,
            Filter::Updates => e.update.is_some(),
            Filter::Unmanaged => e.status == Status::Unmanaged,
        };
        filter_ok && self.in_scope(e)
    }

    /// Search text and location, ignoring the status filter.
    fn in_scope(&self, e: &Entry) -> bool {
        let text = self.text.borrow();
        let text_ok = text.matches(&e.name)
            || text.matches(&e.path.to_string_lossy())
            || e.id().is_some_and(|id| text.matches(id));
        let location_ok = self
            .location
            .borrow()
            .as_ref()
            .is_none_or(|l| e.path.parent() == Some(l.as_path()));
        text_ok && location_ok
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

fn normalize_search(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    glib::normalize(text.to_lowercase(), glib::NormalizeMode::DefaultCompose).into()
}

pub struct LibraryPage {
    root: adw::ToolbarView,
    store: gio::ListStore,
    filter: gtk::CustomFilter,
    selection: gtk::SingleSelection,
    query: Rc<Query>,
    view: Cell<LibraryView>,
    header: chrome::Header,
    toolbar: chrome::Toolbar,
    banner: chrome::Banner,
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

    /// Focuses search: the header field, or in compact mode the bar that
    /// drops down under the header.
    pub fn focus_search(&self) {
        if self.header.search_box.is_visible() {
            self.header.search.grab_focus();
        } else {
            self.header.search_bar.set_search_mode(true);
            self.header.compact_search.grab_focus();
        }
    }

    pub fn set_view(&self, view: LibraryView) {
        self.view.set(view);
        self.toolbar
            .list_toggle
            .set_active(view == LibraryView::List);
        self.toolbar
            .grid_toggle
            .set_active(view == LibraryView::Grid);
        // Before the first snapshot an empty store means "still loading",
        // not "no apps": leave the loading (or error) screen up.
        if self.store.n_items() > 0 {
            self.refresh_visible_state();
        }
    }

    pub fn set_filter(&self, filter: Filter) {
        if let Some((_, button, _)) = self.toolbar.chips.iter().find(|(f, _, _)| *f == filter) {
            button.set_active(true);
        }
    }

    /// The folder filtering the list, if any.
    pub fn location(&self) -> Option<PathBuf> {
        self.query.location.borrow().clone()
    }

    /// Shows only apps in `location` (a sidebar folder); `name` is how it
    /// reads in the header.
    pub fn set_location(&self, location: Option<PathBuf>, name: String) {
        *self.query.location.borrow_mut() = location;
        *self.query.location_name.borrow_mut() = name;
        self.filter.changed(gtk::FilterChange::Different);
        self.refresh_title();
        self.refresh_visible_state();
    }

    /// `10 apps`, or `3 apps in ~/Downloads` while a folder filters the list.
    fn refresh_title(&self) {
        let location = self.query.location.borrow().clone();
        let n = (0..self.store.n_items())
            .filter_map(|i| self.store.item(i))
            .filter_map(|o| entry_of(&o))
            .filter(|e| {
                location
                    .as_ref()
                    .is_none_or(|l| e.path.parent() == Some(l.as_path()))
            })
            .count();
        let count = plural("{n} app", "{n} apps", n);
        let text = match location {
            Some(_) => fill("{} in {}", &[&count, &self.query.location_name.borrow()]),
            None => count,
        };
        self.header.count_label.set_tooltip_text(Some(&text));
        self.header.count_label.set_text(&text);
    }

    fn reset_filters(&self) {
        self.header.search.set_text("");
        self.query.set_text("");
        self.set_filter(Filter::All);
        self.set_location(None, String::new());
        self.focus_search();
    }

    /// Newer versions found by the update checker, by app id.
    pub fn set_updates(&self, updates: HashMap<String, String>) {
        *self.updates.borrow_mut() = updates;
        if self.store.n_items() == 0 {
            return; // Nothing to annotate; keeps an error or loading state up.
        }
        let entries: Vec<Entry> = (0..self.store.n_items())
            .filter_map(|i| self.store.item(i))
            .filter_map(|o| entry_of(&o))
            .collect();
        self.replace_entries(entries);
    }

    pub fn set_checked(&self, checked: &str) {
        self.footer.check.set_text(checked);
    }

    pub fn set_footer(&self, checked: &str, updates: &str, apps_dir: &str) {
        self.footer.dir.set_tooltip_text(Some(apps_dir));
        self.footer.check.set_text(checked);
        self.footer.updates.set_text(updates);
        self.footer.updates.set_visible(!updates.is_empty());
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
    }

    /// Hides secondary columns and swaps header controls below 900 px.
    pub fn add_compact_setters(&self, bp: &adw::Breakpoint) {
        let hidden = self
            .states
            .compact_columns
            .iter()
            .map(|c| c.clone().upcast::<glib::Object>())
            .chain([
                self.header.search_box.clone().upcast(),
                self.toolbar.sort_button.clone().upcast(),
                self.header.add_label.clone().upcast(),
            ]);
        for obj in hidden {
            bp.add_setter(&obj, "visible", Some(&false.to_value()));
        }
        for obj in [
            self.header.search_toggle.clone().upcast::<glib::Object>(),
            self.header.search_bar.clone().upcast(),
            self.header.sort_icon.clone().upcast(),
        ] {
            bp.add_setter(&obj, "visible", Some(&true.to_value()));
        }
        // An active search stays on screen when the header field goes away.
        let (search, bar) = (
            self.header.search.downgrade(),
            self.header.search_bar.downgrade(),
        );
        bp.connect_apply(move |_| {
            if let (Some(search), Some(bar)) = (search.upgrade(), bar.upgrade()) {
                if !search.text().is_empty() {
                    bar.set_search_mode(true);
                }
            }
        });
    }

    pub fn add_narrow_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(
            &self.states.version_column,
            "visible",
            Some(&false.to_value()),
        );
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
        let key = |e: &Entry| (e.id().map(str::to_owned), e.path.clone());
        let focused = self.focused_in_views();
        let selected = self
            .selection
            .selected_item()
            .and_then(|o| entry_of(&o))
            .map(|e| key(&e));
        self.store.splice(0, self.store.n_items(), &objects);
        let position = selected.and_then(|selected| {
            (0..self.selection.n_items()).find(|&i| {
                self.selection
                    .item(i)
                    .and_then(|o| entry_of(&o))
                    .is_some_and(|e| {
                        let k = key(&e);
                        (k.0.is_some() && k.0 == selected.0) || k.1 == selected.1
                    })
            })
        });
        if let Some(position) = position {
            self.selection.set_selected(position);
        }
        // If the original action disappeared, leave focus somewhere Enter is safe.
        if focused.is_some_and(|w| !position.is_some_and(|pos| self.states.focus_item(pos, &w))) {
            self.focus_search();
        }
        self.refresh_title();
        self.refresh_visible_state();
    }

    fn focused_in_views(&self) -> Option<gtk::Widget> {
        self.states
            .stack
            .root()
            .and_then(|r| r.focus())
            .filter(|f| f.is_ancestor(&self.states.column_view) || f.is_ancestor(&self.states.grid))
    }

    /// Counts per filter, within the current search and location, so a
    /// filter never promises rows it can't show.
    fn refresh_chip_counts(&self) {
        let entries: Vec<Entry> = (0..self.store.n_items())
            .filter_map(|i| self.store.item(i))
            .filter_map(|o| entry_of(&o))
            .filter(|e| self.query.in_scope(e))
            .collect();
        let unmanaged = entries
            .iter()
            .filter(|e| e.status == Status::Unmanaged)
            .count();
        for (filter, button, count) in &self.toolbar.chips {
            let n = match filter {
                Filter::All => entries.len(),
                Filter::Integrated => entries
                    .iter()
                    .filter(|e| e.status == Status::Integrated)
                    .count(),
                Filter::Updates => entries.iter().filter(|e| e.update.is_some()).count(),
                Filter::Unmanaged => unmanaged,
            };
            count.set_text(&n.to_string());
            button.update_property(&[gtk::accessible::Property::Description(&plural(
                "{n} app", "{n} apps", n,
            ))]);
        }
    }

    /// The unmanaged-apps banner, counting only what Review would reveal:
    /// the current search and location.
    fn refresh_banner(&self, total: u32) {
        let unmanaged = (0..total)
            .filter_map(|i| self.store.item(i))
            .filter_map(|o| entry_of(&o))
            .filter(|e| e.status == Status::Unmanaged && self.query.in_scope(e))
            .count();
        self.banner.text.set_markup(&format!(
            "<b>{}</b> {}",
            glib::markup_escape_text(&plural(
                "{n} AppImage isn’t managed.",
                "{n} AppImages aren’t managed.",
                unmanaged
            )),
            glib::markup_escape_text(&plural(
                "It runs, but has no menu entry, icon or update source.",
                "They run, but have no menu entry, icon or update source.",
                unmanaged
            ))
        ));
        self.banner.bar.set_visible(
            unmanaged > 0 && self.query.filter.get() != Some(Filter::Unmanaged) && total > 0,
        );
    }

    fn refresh_visible_state(&self) {
        let total = self.store.n_items();
        let shown = self.selection.n_items();
        self.refresh_banner(total);
        self.refresh_chip_counts();
        let page = if total == 0 {
            "empty"
        } else if shown == 0 {
            let text = &self.query.text.borrow().entered;
            self.states.no_results.set_text(&if text.is_empty() {
                gettext("Nothing here.")
            } else {
                fill("No apps match “{}”.", &[text])
            });
            "noresults"
        } else if self.view.get() == LibraryView::Grid {
            "grid"
        } else {
            "list"
        };
        self.toolbar.bar.set_visible(total > 0);
        // Compact mode keeps these in the header; nothing to sort or search.
        self.header.sort_icon.set_sensitive(total > 0);
        self.header.search_toggle.set_sensitive(total > 0);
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
        let banner = chrome::banner(a.weak.clone());
        let states = views::states(&a.selection, &emit, a.weak.clone());
        let footer = chrome::footer();

        let body = vbox(0);
        body.append(&toolbar.bar);
        body.append(&banner.bar);
        body.append(&states.stack);
        let root = adw::ToolbarView::new();
        root.add_css_class("ox-content");
        root.add_top_bar(&header.bar);
        root.add_top_bar(&header.search_bar);
        root.set_content(Some(&body));
        root.add_bottom_bar(&footer.bar);

        chrome::install_sort_action(&root, &a, &toolbar.sort_button);
        chrome::connect_search(&header, &a);
        install_delete_key(&root, &a.selection, emit, &header);

        Self {
            root,
            store: a.store,
            filter: a.filter,
            selection: a.selection,
            query: a.query,
            view: Cell::new(LibraryView::List),
            header,
            toolbar,
            banner,
            footer,
            states,
            adoptable: RefCell::new(Vec::new()),
            updates: RefCell::new(HashMap::new()),
        }
    }
}

/// Delete on a selected row asks to remove it (unless typing in search).
fn install_delete_key(
    root: &adw::ToolbarView,
    selection: &gtk::SingleSelection,
    emit: Emit,
    header: &chrome::Header,
) {
    let keys = gtk::EventControllerKey::new();
    let sel = selection.clone();
    let search = header.search.clone();
    let compact = header.compact_search.clone();
    keys.connect_key_pressed(move |_, key, _, _| {
        // The entry's inner text widget holds focus, so check focus-within.
        let typing = search.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)
            || compact
                .state_flags()
                .contains(gtk::StateFlags::FOCUS_WITHIN);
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

    #[test]
    fn search_matches_canonically_equivalent_names_and_paths() {
        let mut entry = Entry {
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
        };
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

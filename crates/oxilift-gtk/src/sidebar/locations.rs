//! The Locations list: folders that hold AppImages. Activating one filters
//! the library; that folder's row stays marked while the filter applies.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;

use super::{mark_active, nav_list, OnAction, SidebarAction};
use crate::i18n::{fill, gettext};
use crate::widgets::{hbox, label};

pub(super) struct Locations {
    pub(super) list: gtk::ListBox,
    paths: Rc<RefCell<Vec<PathBuf>>>,
    active: RefCell<Option<PathBuf>>,
}

impl Locations {
    pub(super) fn new(on_action: &OnAction) -> Self {
        let list = nav_list(&gettext("Locations"));
        // Marked with `.active`, not list selection: arrow keys would
        // select rows without filtering anything.
        list.set_selection_mode(gtk::SelectionMode::None);
        let paths = Rc::new(RefCell::new(Vec::<PathBuf>::new()));
        let act = on_action.clone();
        let row_paths = paths.clone();
        list.connect_row_activated(move |_, row| {
            let path = usize::try_from(row.index())
                .ok()
                .and_then(|i| row_paths.borrow().get(i).cloned());
            if let Some(dir) = path {
                act(SidebarAction::Location(dir));
            }
        });
        Self {
            list,
            paths,
            active: RefCell::new(None),
        }
    }

    /// Rebuilds the rows, keeping keyboard focus and the mark on the same
    /// folders. Returns true if the marked folder was removed.
    pub(super) fn set(
        &self,
        locations: &[(PathBuf, usize)],
        display: &impl Fn(&Path) -> String,
    ) -> bool {
        let focused = self
            .list
            .focus_child()
            .and_then(|child| child.downcast::<gtk::ListBoxRow>().ok())
            .and_then(|row| usize::try_from(row.index()).ok())
            .and_then(|i| self.paths.borrow().get(i).cloned());
        let active = self.active.borrow().clone();
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        *self.paths.borrow_mut() = locations.iter().map(|(dir, _)| dir.clone()).collect();
        for (dir, n) in locations {
            let row = row(&display(dir), *n);
            self.list.append(&row);
            if focused.as_ref() == Some(dir) {
                row.grab_focus();
            }
        }
        active.is_some() && !self.mark_dir(active.as_deref())
    }

    /// Marks the row of `dir` (`None`: no folder filters the library).
    /// True if a row matched.
    pub(super) fn mark_dir(&self, dir: Option<&Path>) -> bool {
        let matched = self.apply_mark(dir);
        *self.active.borrow_mut() = dir.filter(|_| matched).map(Path::to_path_buf);
        matched
    }

    fn apply_mark(&self, dir: Option<&Path>) -> bool {
        let paths = self.paths.borrow();
        let mut any = false;
        for (i, row) in self.rows().enumerate() {
            let on = dir.is_some() && paths.get(i).map(PathBuf::as_path) == dir;
            mark_active(&row, on);
            any |= on;
        }
        any
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = gtk::ListBoxRow> + '_ {
        (0..).map_while(|i| self.list.row_at_index(i))
    }
}

fn row(shown: &str, n: usize) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let b = hbox(10);
    b.append(&gtk::Image::from_icon_name("folder-symbolic"));
    let name = label(shown, &["ox-mono"]);
    name.set_hexpand(true);
    name.set_valign(gtk::Align::BaselineCenter);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    name.set_max_width_chars(17);
    b.append(&name);
    let count = label(&n.to_string(), &["ox-mono-small", "ox-subtle"]);
    count.set_valign(gtk::Align::BaselineCenter);
    b.append(&count);
    row.set_child(Some(&b));
    row.set_tooltip_text(Some(&fill("Show apps in {}", &[shown])));
    row
}

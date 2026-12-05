//! The Locations list: folders that hold AppImages. Activating one filters
//! the library; that folder's row stays marked while the filter applies.

use std::path::{Path, PathBuf};

use adw::prelude::*;

use super::{nav_list, OnAction, SidebarAction};
use crate::i18n::{fill, gettext};
use crate::widgets::{hbox, label};

pub(super) struct Locations {
    pub(super) list: gtk::ListBox,
}

impl Locations {
    pub(super) fn new(on_action: &OnAction) -> Self {
        let list = nav_list(&gettext("Locations"));
        // Marked with `.active`, not list selection: arrow keys would
        // select rows without filtering anything.
        list.set_selection_mode(gtk::SelectionMode::None);
        let act = on_action.clone();
        list.connect_row_activated(move |_, row| {
            if let Some(p) = row.widget_name().strip_prefix("loc:") {
                act(SidebarAction::Location(PathBuf::from(p)));
            }
        });
        Self { list }
    }

    /// Rebuilds the rows, keeping keyboard focus and the mark on the same
    /// folders.
    pub(super) fn set(&self, locations: &[(PathBuf, usize)], display: &impl Fn(&Path) -> String) {
        let focused = self.list.focus_child().map(|r| r.widget_name());
        let active = self.rows().find(|r| r.has_css_class("active"));
        let active = active.map(|r| r.widget_name());
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        for (dir, n) in locations {
            let row = row(&display(dir), dir, *n);
            self.list.append(&row);
            if focused.as_ref() == Some(&row.widget_name()) {
                row.grab_focus();
            }
        }
        self.mark(active.as_deref());
    }

    /// Marks the row of `dir` (`None`: no folder filters the library).
    /// True if a row matched.
    pub(super) fn mark_dir(&self, dir: Option<&Path>) -> bool {
        self.mark(dir.map(row_name).as_deref())
    }

    fn mark(&self, name: Option<&str>) -> bool {
        let mut any = false;
        for row in self.rows() {
            let on = name == Some(row.widget_name().as_str());
            if on {
                row.add_css_class("active");
            } else {
                row.remove_css_class("active");
            }
            row.update_state(&[gtk::accessible::State::Selected(Some(on))]);
            any |= on;
        }
        any
    }

    fn rows(&self) -> impl Iterator<Item = gtk::ListBoxRow> + '_ {
        (0..).map_while(|i| self.list.row_at_index(i))
    }
}

fn row_name(dir: &Path) -> String {
    format!("loc:{}", dir.display())
}

fn row(shown: &str, dir: &Path, n: usize) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_widget_name(&row_name(dir));
    let b = hbox(10);
    b.append(&gtk::Image::from_icon_name("folder-symbolic"));
    let name = label(shown, &["ox-mono"]);
    name.set_hexpand(true);
    name.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    name.set_max_width_chars(17);
    b.append(&name);
    b.append(&label(&n.to_string(), &["ox-mono-small", "ox-subtle"]));
    row.set_child(Some(&b));
    row.set_tooltip_text(Some(&fill("Show apps in {}", &[shown])));
    row
}

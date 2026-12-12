//! Library layouts for progressively narrower windows.

use adw::prelude::*;

use super::LibraryPage;

pub fn secondary_columns_breakpoint(owner: &impl IsA<gtk::Widget>) -> adw::Breakpoint {
    // The full table needs extra room for several labels whose widths grow
    // with the desktop font, alongside the sidebar and the primary actions.
    crate::widgets::width_breakpoint_with_text_allowance(980.0, 560.0, owner)
}

impl LibraryPage {
    /// Keep the primary data and actions visible beside the sidebar rail.
    pub fn add_compact_setters(&self, bp: &adw::Breakpoint) {
        for column in &self.states.columns.secondary {
            bp.add_setter(column, "visible", Some(&false.to_value()));
        }
    }

    pub fn add_narrow_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(&self.states.grid, "max-columns", Some(&2u32.to_value()));
        bp.add_setter(
            &self.states.columns.version,
            "visible",
            Some(&false.to_value()),
        );
    }

    pub fn add_tight_setters(&self, bp: &adw::Breakpoint) {
        bp.add_setter(&self.header.check_label, "visible", Some(&false.to_value()));
    }

    pub fn add_smallest_width_setters(&self, bp: &adw::Breakpoint) {
        self.add_tight_setters(bp);
        bp.add_setter(&self.header.add_label, "visible", Some(&false.to_value()));
        bp.add_setter(&self.states.grid, "min-columns", Some(&1u32.to_value()));
        for icon in [&self.states.empty_icon, &self.states.no_results.icon] {
            bp.add_setter(icon, "visible", Some(&false.to_value()));
        }
        self.states.add_inline_status_setter(bp);
        self.toolbar.add_compact_control_setters(bp);
    }
}

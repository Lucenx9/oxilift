//! Applies the design tokens to GTK/libadwaita.
//!
//! `design/tokens/tokens.json` is compiled in and turned into
//! `@define-color` blocks for the current light/dark scheme, followed by the
//! component stylesheet. The provider is rebuilt when the scheme flips.

use oxilift_core::config::{Accent, Theme};
use std::cell::Cell;
use std::rc::Rc;

const TOKENS: &str = include_str!("../../../design/tokens/tokens.json");
const STYLE: &str = include_str!("../data/style.css");

/// libadwaita named colors mapped onto our tokens.
const ADW_MAP: &[(&str, &str)] = &[
    ("accent_bg_color", "ox_accent"),
    ("accent_color", "ox_accent_text"),
    ("destructive_bg_color", "ox_danger_fill"),
    ("destructive_color", "ox_danger"),
    ("success_color", "ox_success"),
    ("warning_color", "ox_warning"),
    ("error_color", "ox_danger"),
    ("window_bg_color", "ox_bg_window"),
    ("view_bg_color", "ox_bg_window"),
    ("headerbar_bg_color", "ox_bg_window"),
    ("sidebar_bg_color", "ox_bg_sidebar"),
    ("card_bg_color", "ox_surface"),
    ("dialog_bg_color", "ox_surface"),
    ("popover_bg_color", "ox_surface_raised"),
    ("window_fg_color", "ox_text"),
    ("view_fg_color", "ox_text"),
];

/// High contrast: outlines strong enough to see every panel, row and chip.
const HIGH_CONTRAST: &str = "
@define-color ox_border @ox_text_muted;
@define-color ox_border_strong @ox_text;
@define-color ox_text_subtle @ox_text_muted;
.ox-chip:not(.unmanaged):not(.unknown), .ox-meta, .ox-badge { box-shadow: inset 0 0 0 1px currentColor; }
.ox-chip.unmanaged, .ox-chip.unknown { border-color: currentColor; }
.ox-nav > row:selected, .ox-nav > row.active, .ox-rail button.active, .ox-folder-chip {
  box-shadow: inset 0 0 0 1px @ox_border_strong;
}
.ox-view-switch > button:checked {
  box-shadow: inset 0 0 0 1px @ox_border_strong;
}
.ox-dropzone { background-color: @ox_bg_window; border-color: @ox_accent_text; }
.ox-drop-backdrop.ox-drop-active { filter: none; }
.ox-dropzone-prompt { border-color: @ox_border_strong; box-shadow: none; }
.ox-danger-panel, button.ox-danger-outline { border-color: @ox_danger; }
";

/// Dark only: a light top edge on raised fills, like the selected view switch.
/// On light surfaces a white edge disappears or reads as a gloss line.
const DARK: &str = "
button.suggested-action { box-shadow: inset 0 1px alpha(#FFFFFF, 0.16); }
.ox-dropzone-prompt { box-shadow: inset 0 1px alpha(#FFFFFF, 0.08), 0 4px 14px alpha(#000000, 0.23); }
";

pub struct Styler {
    provider: gtk::CssProvider,
    system_accent: Cell<bool>,
}

impl Styler {
    pub fn install() -> Rc<Self> {
        let styler = Rc::new(Self {
            provider: gtk::CssProvider::new(),
            system_accent: Cell::new(false),
        });
        if let Some(display) = gtk::gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &styler.provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        let manager = adw::StyleManager::default();
        let weak = Rc::downgrade(&styler);
        manager.connect_dark_notify(move |_| {
            if let Some(s) = weak.upgrade() {
                s.reload();
            }
        });
        let weak = Rc::downgrade(&styler);
        manager.connect_high_contrast_notify(move |_| {
            if let Some(s) = weak.upgrade() {
                s.reload();
            }
        });
        styler.reload();
        styler
    }

    pub fn apply(&self, theme: Theme, accent: Accent) {
        let scheme = match theme {
            Theme::System => adw::ColorScheme::Default,
            Theme::Light => adw::ColorScheme::ForceLight,
            Theme::Dark => adw::ColorScheme::ForceDark,
        };
        adw::StyleManager::default().set_color_scheme(scheme);
        self.system_accent.set(accent == Accent::System);
        self.reload();
    }

    fn reload(&self) {
        let manager = adw::StyleManager::default();
        let dark = manager.is_dark();
        // Dev aid: OXILIFT_STYLE=path/to/style.css overrides the built-in sheet.
        let style = std::env::var_os("OXILIFT_STYLE")
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| STYLE.to_owned());
        let mut css = format!(
            "{}\n{style}",
            palette_css(dark, self.system_accent.get(), adw::minor_version() >= 6)
        );
        if dark {
            css.push_str(DARK);
        }
        if manager.is_high_contrast() {
            css.push_str(HIGH_CONTRAST);
        }
        if let Some(path) = std::env::var_os("OXILIFT_DUMP_CSS") {
            let _ = std::fs::write(path, &css);
        }
        self.provider.load_from_string(&css);
    }
}

/// `@define-color` lines for one scheme, plus libadwaita mappings. On
/// libadwaita ≥ 1.6 the same values are also set as CSS variables.
pub fn palette_css(dark: bool, system_accent: bool, css_vars: bool) -> String {
    let scheme = if dark { "dark" } else { "light" };
    let tokens: serde_json::Value = serde_json::from_str(TOKENS).unwrap_or_default();
    let colors: Vec<(String, String)> = tokens
        .get("color")
        .and_then(|c| c.as_object())
        .map(|map| {
            map.iter()
                .filter_map(|(key, value)| {
                    let hex = value.get(scheme)?.as_str()?;
                    let name = format!("ox_{}", key.replace('.', "_"));
                    let value = system_accent
                        .then(|| desktop_accent(&name))
                        .flatten()
                        .unwrap_or(hex);
                    Some((name, value.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    let hex_of = |name: &str| {
        colors
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, h)| h.as_str())
    };

    let mut out: String = colors
        .iter()
        .map(|(n, h)| format!("@define-color {n} {h};\n"))
        .collect();
    let mut vars = String::new();
    for (adw_name, ox) in ADW_MAP {
        if system_accent && adw_name.starts_with("accent") {
            continue;
        }
        out.push_str(&format!("@define-color {adw_name} @{ox};\n"));
        if let Some(hex) = hex_of(ox) {
            vars.push_str(&format!("  --{}: {hex};\n", adw_name.replace('_', "-")));
        }
    }
    if !system_accent {
        out.push_str("@define-color accent_fg_color #FFFFFF;\n");
        vars.push_str("  --accent-fg-color: #FFFFFF;\n");
    }
    if css_vars {
        out.push_str(&format!(":root {{\n{vars}}}\n"));
    }
    out
}

/// With the desktop accent, our accent tokens defer to libadwaita's.
fn desktop_accent(token: &str) -> Option<&'static str> {
    match token {
        "ox_accent" => Some("@accent_bg_color"),
        "ox_accent_text" => Some("@accent_color"),
        "ox_accent_subtle" => Some("alpha(@accent_bg_color, 0.15)"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn palettes_cover_every_token() {
        for dark in [false, true] {
            let css = super::palette_css(dark, false, true);
            assert!(css.contains("@define-color ox_accent #B35A24;"));
            assert!(css.contains("@define-color accent_bg_color @ox_accent;"));
            assert!(css.contains("--accent-bg-color: #B35A24;"));
        }
        assert!(
            super::palette_css(true, false, true).contains("@define-color ox_bg_window #111214;")
        );
        assert!(
            super::palette_css(false, false, true).contains("@define-color ox_bg_window #FBFAF9;")
        );
        assert!(!super::palette_css(false, true, true).contains("define-color accent_bg_color"));
    }

    /// The desktop-accent setting must recolor Oxilift's own widgets, which
    /// all paint with `ox_accent*`, not only libadwaita's.
    #[test]
    fn system_accent_follows_libadwaita() {
        for dark in [false, true] {
            let css = super::palette_css(dark, true, true);
            assert!(css.contains("@define-color ox_accent @accent_bg_color;"));
            assert!(css.contains("@define-color ox_accent_text @accent_color;"));
            assert!(!css.contains("#B35A24"));
        }
    }
}

//! Gettext setup and localized text helpers.

mod catalogs;
pub use catalogs::{language_options, set_language};
use gtk::glib;

pub fn gettext(message: &str) -> String {
    catalogs::active().gettext(message).to_owned()
}

pub fn pgettext(context: &str, message: &str) -> String {
    catalogs::active().pgettext(context, message).to_owned()
}

/// Marks a string for translation where it is defined; translate it with
/// `gettext` where it is shown.
pub const fn n_(s: &'static str) -> &'static str {
    s
}

/// `ngettext` with `{n}` replaced by the count.
pub fn plural(one: &str, many: &str, n: usize) -> String {
    catalogs::active()
        .ngettext(one, many, n as u64)
        .replace("{n}", &n.to_string())
}

/// `gettext` with `{}` placeholders filled in order.
pub fn fill(template: &str, args: &[&str]) -> String {
    substitute(&gettext(template), args)
}

fn substitute(mut remaining: &str, args: &[&str]) -> String {
    let mut out = String::with_capacity(remaining.len());
    for arg in args {
        let Some((prefix, suffix)) = remaining.split_once("{}") else {
            break;
        };
        out.push_str(prefix);
        out.push_str(arg);
        remaining = suffix;
    }
    out.push_str(remaining);
    out
}

/// Case-insensitive search treats canonically equivalent spellings alike.
pub fn normalize_search(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    // Decompose before folding so combining marks are in canonical order.
    let decomposed = glib::normalize(text, glib::NormalizeMode::Default);
    glib::normalize(
        glib::casefold(decomposed),
        glib::NormalizeMode::DefaultCompose,
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_matches_unicode_case_variants() {
        for (name, query) in [
            ("Straße", "STRASSE"),
            ("Σ", "ς"),
            ("α\u{345}\u{301}", "Α\u{301}Ι"),
        ] {
            assert_eq!(normalize_search(name), normalize_search(query), "{name:?}");
        }
    }

    #[test]
    fn fill_preserves_braces_in_arguments() {
        assert_eq!(
            substitute("{} is back on {}", &["Editor {}", "2.0"]),
            "Editor {} is back on 2.0"
        );
    }
}

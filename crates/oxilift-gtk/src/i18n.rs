//! Gettext setup and localized text helpers.

pub use gettextrs::{gettext, ngettext, pgettext};
use gtk::glib;

pub const DOMAIN: &str = "oxilift";

pub fn init() {
    let dir = std::env::var_os("OXILIFT_LOCALEDIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let exe = std::env::current_exe().ok()?;
            Some(exe.parent()?.parent()?.join("share/locale"))
        })
        .unwrap_or_else(|| "/usr/share/locale".into());
    let _ = gettextrs::bindtextdomain(DOMAIN, dir);
    let _ = gettextrs::bind_textdomain_codeset(DOMAIN, "UTF-8");
    let _ = gettextrs::textdomain(DOMAIN);
}

/// Marks a string for translation where it is defined; translate it with
/// `gettext` where it is shown.
pub const fn n_(s: &'static str) -> &'static str {
    s
}

/// `ngettext` with `{n}` replaced by the count.
pub fn plural(one: &str, many: &str, n: usize) -> String {
    ngettext(one, many, u32::try_from(n).unwrap_or(u32::MAX)).replace("{n}", &n.to_string())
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
    glib::normalize(text.to_lowercase(), glib::NormalizeMode::DefaultCompose).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_preserves_braces_in_arguments() {
        assert_eq!(
            substitute("{} is back on {}", &["Editor {}", "2.0"]),
            "Editor {} is back on 2.0"
        );
    }
}

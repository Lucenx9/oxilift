//! gettext setup. Every user-visible string goes through `gettext`.

pub use gettextrs::{gettext, ngettext, pgettext};

pub const DOMAIN: &str = "oxilift";

pub fn init() {
    let dir = std::env::var_os("OXILIFT_LOCALEDIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            let exe = std::env::current_exe().ok()?;
            Some(exe.parent()?.parent()?.join("share/locale"))
        })
        .unwrap_or_else(|| "/usr/share/locale".into());
    let _ = gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "");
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
    let mut out = gettext(template);
    for a in args {
        out = out.replacen("{}", a, 1);
    }
    out
}

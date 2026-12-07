//! Oxilift owns its message catalogs so changing language never mutates the
//! process locale or the environment inherited by launched AppImages.

use gettext::Catalog;
use gtk::glib;
use std::{
    fs::File,
    sync::{
        atomic::{AtomicUsize, Ordering},
        OnceLock,
    },
};

const BUNDLED: &[(&str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/catalogs.rs"));
static CATALOGS: OnceLock<Vec<(&str, Catalog)>> = OnceLock::new();
static ACTIVE: AtomicUsize = AtomicUsize::new(0);

fn catalogs() -> &'static [(&'static str, Catalog)] {
    CATALOGS.get_or_init(|| {
        let directory = std::env::var_os("OXILIFT_LOCALEDIR")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                Some(
                    std::env::current_exe()
                        .ok()?
                        .parent()?
                        .parent()?
                        .join("share/locale"),
                )
            });
        let mut catalogs = vec![("en", Catalog::empty())];
        for &(code, bytes) in BUNDLED {
            let installed = directory.as_ref().and_then(|dir| {
                let file = File::open(dir.join(code).join("LC_MESSAGES/oxilift.mo")).ok()?;
                Catalog::parse(file).ok()
            });
            if let Some(catalog) = installed.or_else(|| Catalog::parse(bytes).ok()) {
                catalogs.push((code, catalog));
            }
        }
        catalogs
    })
}

pub(super) fn active() -> &'static Catalog {
    &catalogs()[ACTIVE.load(Ordering::Relaxed)].1
}

fn language_index(code: &str) -> Option<usize> {
    match code {
        "C" | "POSIX" => Some(0),
        _ => catalogs().iter().position(|(id, _)| *id == code),
    }
}

fn desktop_language_index(code: &str) -> Option<usize> {
    language_index(code).or_else(|| match code {
        "zh_HK" | "zh_MO" => language_index("zh_TW"),
        "zh_SG" => language_index("zh_CN"),
        _ => None,
    })
}

/// Returns whether the displayed language actually changed.
pub fn set_language(preference: Option<&str>) -> bool {
    let selected = preference
        .and_then(language_index)
        .or_else(|| {
            glib::language_names()
                .iter()
                .find_map(|name| desktop_language_index(name))
        })
        .unwrap_or(0);
    ACTIVE.swap(selected, Ordering::Relaxed) != selected
}

pub fn language_options() -> Vec<(Option<&'static str>, String)> {
    let mut options = vec![(None, super::gettext("Auto"))];
    options.extend(catalogs().iter().map(|(code, catalog)| {
        // TRANSLATORS: The name of your language in that language, e.g. Italiano.
        let name = catalog.pgettext("language name", "English");
        let label = if *code != "en" && name == "English" {
            code
        } else {
            name
        };
        (Some(*code), label.to_owned())
    }));
    options
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_locale_stops_the_desktop_fallback_list() {
        for locale in ["C", "POSIX", "en"] {
            assert_eq!([locale, "it"].into_iter().find_map(language_index), Some(0));
        }
    }

    #[test]
    fn chinese_desktop_regions_select_the_matching_script() {
        for (locale, expected) in [("zh_HK", "zh_TW"), ("zh_MO", "zh_TW"), ("zh_SG", "zh_CN")] {
            let index = desktop_language_index(locale).unwrap();
            assert_eq!(catalogs()[index].0, expected);
        }
    }

    #[test]
    fn italian_catalog_translates_singular_and_plural_messages() {
        let catalog = &catalogs()[language_index("it").unwrap()].1;
        assert_eq!(catalog.gettext("Language"), "Lingua");
        for (n, expected) in [(1, "{n} tipo di file"), (2, "{n} tipi di file")] {
            assert_eq!(
                catalog.ngettext("{n} file type", "{n} file types", n),
                expected
            );
        }
    }

    #[test]
    fn picker_lists_the_source_language_and_every_bundled_translation() {
        let options = language_options();
        let codes: Vec<_> = options.iter().map(|(code, _)| *code).collect();
        let expected = [None, Some("en")]
            .into_iter()
            .chain(BUNDLED.iter().map(|(code, _)| Some(*code)))
            .collect::<Vec<_>>();
        assert_eq!(codes, expected);
        assert!(options
            .iter()
            .any(|(code, name)| *code == Some("it") && name == "Italiano"));
    }
}

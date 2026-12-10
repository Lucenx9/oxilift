//! Oxilift — native AppImage manager.

mod app;
mod backend;
mod background_timer;
mod cards;
mod cli;
mod details;
mod i18n;
mod import_page;
mod library_page;
mod logging;
mod remove_dialog;
mod self_update;
mod settings_page;
mod shortcuts;
mod sidebar;
mod theme;
mod update_center;
mod updates_page;
mod widgets;
mod window;

pub const APP_ID: &str = "io.github.lucenx9.Oxilift";
pub const APP_ID_SYMBOLIC: &str = "io.github.lucenx9.Oxilift-symbolic";

/// `~/…` form of a path, for display.
pub fn paths_display(path: &std::path::Path) -> String {
    thread_local! {
        static PATHS: oxilift_core::paths::Paths = oxilift_core::paths::Paths::from_env();
    }
    PATHS.with(|p| p.display(path))
}

fn main() -> gtk::glib::ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    match args.as_slice() {
        [_, flag] if flag == "--version" => {
            println!("Oxilift {}", env!("CARGO_PKG_VERSION"));
            return gtk::glib::ExitCode::SUCCESS;
        }
        [_, flag, executable] if flag == "--desktop-entry-for" => {
            return print_desktop_entry(std::path::Path::new(executable));
        }
        _ => (),
    }
    if let Some(status) = cli::run(args.get(1..).unwrap_or_default()) {
        return status;
    }
    // SAFETY: this runs on the only thread, before logging, GTK or Tokio starts.
    unsafe { gettextrs::setlocale(gettextrs::LocaleCategory::LcAll, "") };
    i18n::set_language(None);
    logging::init();
    // X11 window class, matched against the desktop entry's StartupWMClass.
    gtk::glib::set_prgname(Some(APP_ID));
    app::run()
}

fn print_desktop_entry(executable: &std::path::Path) -> gtk::glib::ExitCode {
    use oxilift_core::desktop_entry::{DesktopFile, MAIN_GROUP};
    use oxilift_core::{integration, library::LaunchOptions};

    if !executable.is_absolute() || executable.to_str().is_none() {
        eprintln!("Oxilift's executable path must be absolute and valid UTF-8");
        return gtk::glib::ExitCode::FAILURE;
    }
    let mut entry = DesktopFile::parse(include_str!("../data/io.github.lucenx9.Oxilift.desktop"));
    let Some(template) = entry.main("Exec") else {
        eprintln!("Oxilift's bundled desktop entry is missing Exec");
        return gtk::glib::ExitCode::FAILURE;
    };
    let exec = integration::rewrite_exec(template, executable, &LaunchOptions::default());
    entry.set(MAIN_GROUP, "Exec", &exec);
    print!("{entry}");
    gtk::glib::ExitCode::SUCCESS
}

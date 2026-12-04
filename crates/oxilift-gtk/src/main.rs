//! Oxilift — native AppImage manager.

mod app;
mod backend;
mod cards;
mod details;
mod i18n;
mod import_page;
mod library_page;
mod remove_dialog;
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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("OXILIFT_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .init();
    i18n::init();
    app::run()
}

//! Logging to stderr. The level comes from `OXILIFT_LOG` when set, else from
//! Settings → Advanced, and can change while running.

use std::sync::OnceLock;

use tracing_subscriber::prelude::*;
use tracing_subscriber::{fmt, reload, EnvFilter, Registry};

static FILTER: OnceLock<reload::Handle<EnvFilter, Registry>> = OnceLock::new();

pub fn init() {
    let filter = EnvFilter::try_from_env("OXILIFT_LOG").unwrap_or_else(|_| "info".into());
    let (filter, handle) = reload::Layer::new(filter);
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer())
        .init();
    let _ = FILTER.set(handle);
}

/// Applies the Settings level (`error` … `trace`), unless `OXILIFT_LOG`
/// overrides it.
pub fn set_level(level: &str) {
    if std::env::var_os("OXILIFT_LOG").is_some() {
        return;
    }
    let Ok(filter) = EnvFilter::try_new(level) else {
        return;
    };
    if let Some(handle) = FILTER.get() {
        let _ = handle.modify(|f| *f = filter);
    }
}

//! Oxilift core: everything except the UI.
//!
//! No GTK dependency. The UI talks to this crate through the public modules
//! below; long-running work is either blocking (call from a worker thread) or
//! `async` on tokio.

pub mod appimage;
pub mod config;
pub mod desktop_entry;
pub mod diagnostics;
pub mod fsutil;
pub mod host;
pub mod integration;
pub mod launcher;
pub mod library;
pub mod paths;
pub mod updates;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;

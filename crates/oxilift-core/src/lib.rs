//! Oxilift core: everything except the UI.
//!
//! No GTK dependency. The UI talks to this crate through the public modules
//! below; long-running work is either blocking (call from a worker thread) or
//! `async` on tokio.

pub mod appimage;
pub mod desktop_entry;

#[cfg(any(test, feature = "test-support"))]
pub mod testing;

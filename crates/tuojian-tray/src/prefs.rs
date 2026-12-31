//! Tray preferences.
//!
//! The storage moved to `tuojian_core::prefs` so the settings panel and the tray
//! share one file and one validation path; this module keeps the tray's original
//! import surface.

#[cfg(test)]
pub use tuojian_core::prefs::store;
pub use tuojian_core::prefs::{Preferences, load};

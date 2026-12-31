//! Bind a lease to one immutable, locally validated settings snapshot.
//! No file access, waiting, or authority to enable input or learning.
use moxu_core::input::InputMode;
use moxu_settings_spike::Mode;
pub use moxu_settings_spike::{Snapshot, Store};
use std::{io, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub revision: u64,
    pub default_mode: InputMode,
    pub learning_requested: bool,
}

/// Hold the exact Store and snapshot. Replacing a snapshot and then
/// restoring identical settings never revalidates this binding.
/// Capture only from the caller's trusted local settings Store.
#[derive(Clone)]
pub struct Binding {
    store: Arc<Store>,
    snapshot: Arc<Snapshot>,
}

impl Binding {
    pub fn capture(store: Arc<Store>) -> io::Result<Self> {
        let snapshot = store.snapshot().map_err(|_| super::invalid())?;
        if snapshot.revision == 0 || snapshot.settings.schema != 1 {
            return Err(super::invalid());
        }
        Ok(Self { store, snapshot })
    }

    /// Nonblocking: no fallback to a last-known authorization if busy.
    /// The returned snapshot is a point-in-time check, not a guard
    /// against a later concurrent reload. Recheck at each policy boundary.
    pub fn current(&self) -> io::Result<&Snapshot> {
        let live = self.store.snapshot().map_err(|_| super::invalid())?;
        if !Arc::ptr_eq(&live, &self.snapshot) {
            return Err(super::invalid());
        }
        Ok(&self.snapshot)
    }

    pub fn preferences(&self) -> io::Result<Preferences> {
        let snapshot = self.current()?;
        let default_mode = match snapshot.settings.mode {
            Mode::Auto => InputMode::Auto,
            Mode::Zhuyin => InputMode::Zhuyin,
            Mode::Pinyin => InputMode::Pinyin,
            Mode::English => InputMode::English,
        };
        Ok(Preferences {
            revision: snapshot.revision,
            default_mode,
            learning_requested: snapshot.settings.learning,
        })
    }
}

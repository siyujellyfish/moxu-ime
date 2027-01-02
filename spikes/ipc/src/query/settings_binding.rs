//! Bind a lease to one immutable, locally validated settings snapshot.
//! No file access, waiting, or authority to enable input or learning.
use moxu_core::input::InputMode;
use moxu_settings_spike::Mode;
pub use moxu_settings_spike::{Snapshot, Store};
use std::{
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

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
        let snapshot = store.authorized_snapshot().map_err(|_| super::invalid())?;
        if snapshot.revision == 0 || snapshot.settings.schema != 1 {
            return Err(super::invalid());
        }
        Ok(Self { store, snapshot })
    }

    /// Nonblocking: no fallback to a last-known authorization if busy.
    /// The returned snapshot is a point-in-time check, not a guard
    /// against a later concurrent reload. Recheck at each policy boundary.
    pub fn current(&self) -> io::Result<&Snapshot> {
        let live = self
            .store
            .authorized_snapshot()
            .map_err(|_| super::invalid())?;
        if !Arc::ptr_eq(&live, &self.snapshot) {
            return Err(super::invalid());
        }
        Ok(&self.snapshot)
    }

    /// A settings-driven replacement must come from the same source,
    /// with a strictly newer, currently authorized immutable snapshot.
    /// The old binding need not be current.
    pub fn supersedes(&self, old: &Self) -> bool {
        Arc::ptr_eq(&self.store, &old.store)
            && self.snapshot.revision > old.snapshot.revision
            && self.current().is_ok()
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

/// Explicit consent owner for one bounded service lifetime. The caller
/// must obtain independent user/host approval; settings are not consent.
/// Dropping the owner permanently retires every snapshot.
pub struct LaunchAuthority(LaunchPermit);

#[derive(Clone)]
pub struct LaunchPermit {
    binding: Binding,
    first: u64,
    last: u64,
    revoked: Arc<AtomicBool>,
}

impl LaunchAuthority {
    /// Exactly one first connection and at most three replacements.
    /// No grant is constructed from default settings or absent consent.
    pub fn issue(
        binding: Binding,
        first: u64,
        last: u64,
        independently_approved: bool,
    ) -> io::Result<Self> {
        if !independently_approved
            || first == 0
            || last < first
            || last - first > 3
            || binding.preferences()?.default_mode == InputMode::English
        {
            return Err(super::invalid());
        }
        Ok(Self(LaunchPermit {
            binding,
            first,
            last,
            revoked: Arc::new(AtomicBool::new(false)),
        }))
    }

    /// Match the actual Store and snapshot, not just a numeric revision.
    pub fn matches_binding(&self, binding: &Binding) -> bool {
        Arc::ptr_eq(&self.0.binding.store, &binding.store)
            && Arc::ptr_eq(&self.0.binding.snapshot, &binding.snapshot)
    }

    pub fn permit(&self) -> LaunchPermit {
        self.0.clone()
    }

    pub fn revoke(&self) {
        self.0.revoke();
    }
}

impl Drop for LaunchAuthority {
    fn drop(&mut self) {
        self.revoke();
    }
}

impl LaunchPermit {
    /// Revocation-only access for focus and other independent transition
    /// sources. No new consent can be created from this snapshot.
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }

    /// Supervisor-only policy input, never a TSF edit or learning grant.
    /// A stale/busy settings binding or out-of-range identity permanently
    /// retires the lifetime. Recheck immediately before each launch.
    pub fn current(&self, connection: u64) -> bool {
        if self.revoked.load(Ordering::Acquire) {
            return false;
        }
        if !(self.first..=self.last).contains(&connection)
            || !self
                .binding
                .preferences()
                .is_ok_and(|prefs| prefs.default_mode != InputMode::English)
        {
            self.revoked.store(true, Ordering::Release);
            return false;
        }
        !self.revoked.load(Ordering::Acquire)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_consent_is_explicit_bounded_and_irreversible() {
        let store = Arc::new(Store::default());
        let binding = Binding::capture(store).unwrap();
        assert!(LaunchAuthority::issue(binding.clone(), 1, 4, false).is_err());
        assert!(LaunchAuthority::issue(binding.clone(), 1, 5, true).is_err());
        let owner = LaunchAuthority::issue(binding.clone(), 1, 4, true).unwrap();
        assert!(owner.matches_binding(&binding));
        assert!(!owner.matches_binding(&Binding::capture(Arc::new(Store::default())).unwrap()));
        let permit = owner.permit();
        assert!(permit.current(1));
        assert!(permit.current(4));
        assert!(!permit.current(5));
        assert!(!permit.current(1));
        let owner = LaunchAuthority::issue(binding, 10, 10, true).unwrap();
        let permit = owner.permit();
        assert!(permit.current(10));
        drop(owner);
        assert!(!permit.current(10));
    }

    #[test]
    fn persisted_settings_and_invalid_source_retire_old_authority() {
        use moxu_settings_spike::{persistence, worker::ReloadWorker, Settings};
        use std::time::{Duration, Instant};

        let root =
            std::env::temp_dir().join(format!("moxu-settings-authority-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("settings.toml");
        let original = Settings::default();
        persistence::save(&root, None, &original).unwrap();
        let store = Arc::new(Store::default());
        let reload =
            ReloadWorker::spawn_strict(store.clone(), path.clone(), Duration::from_millis(50))
                .unwrap();
        let binding = Binding::capture(store.clone()).unwrap();
        let owner = LaunchAuthority::issue(binding.clone(), 1, 1, true).unwrap();
        let permit = owner.permit();
        let next = Settings {
            page_size: 6,
            ..original.clone()
        };
        // Same persistence API as the settings helper used by GPUI.
        persistence::save(&root, Some(&original), &next).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while !store
            .authorized_snapshot()
            .is_ok_and(|snapshot| snapshot.settings == next)
        {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(binding.current().is_err());
        assert!(!permit.current(1));
        let current = Binding::capture(store.clone()).unwrap();
        assert!(current.supersedes(&binding));
        assert!(!current.supersedes(&current));
        assert!(!current.supersedes(&Binding::capture(Arc::new(Store::default())).unwrap()));
        let owner = LaunchAuthority::issue(current.clone(), 2, 2, true).unwrap();
        let permit = owner.permit();
        std::fs::write(&path, b"invalid =").unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while store.authorized_snapshot().is_ok() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(store.snapshot().unwrap().settings, next);
        assert!(current.current().is_err());
        assert!(!permit.current(2));
        assert!(Binding::capture(store.clone()).is_err());
        // Identical restoration must not revive the old Arc or consent.
        std::fs::remove_file(&path).unwrap();
        persistence::save(&root, None, &next).unwrap();
        let end = Instant::now() + Duration::from_secs(5);
        while Binding::capture(store.clone()).is_err() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(current.current().is_err());
        assert!(!permit.current(2));
        reload.shutdown().unwrap();
        assert!(Binding::capture(store).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn settings_replacement_cannot_restore_launch_consent() {
        let store = Arc::new(Store::default());
        let binding = Binding::capture(store.clone()).unwrap();
        let owner = LaunchAuthority::issue(binding, 1, 1, true).unwrap();
        let permit = owner.permit();
        assert!(permit.current(1));
        let bytes = crate::bridge_fixture::RUNTIME_SETTINGS;
        store.reload_bytes(bytes).unwrap();
        assert!(!permit.current(1));
        assert!(!permit.current(1));
    }
}

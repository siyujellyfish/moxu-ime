//! Settings research boundary. Parse on a worker, publish immutable snapshots.
//! No keyboard text, network, or disk access in snapshot().
#![forbid(unsafe_code)]
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
    sync::{Arc, RwLock},
};

pub mod persistence;
pub mod worker;

pub const MAX_BYTES: usize = 16 * 1024;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Auto,
    Zhuyin,
    Pinyin,
    English,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    Horizontal,
    Vertical,
}
/// A/C are persistent orientation preferences; expanded D is transient UI state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    #[default]
    Standard,
    Compact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HintLevel {
    Off,
    #[default]
    Basic,
    Full,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub schema: u32,
    pub mode: Mode,
    pub orientation: Orientation,
    pub page_size: u8,
    pub font_size: u8,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub density: Density,
    #[serde(default)]
    pub hints: HintLevel,
    /// None follows the system accent; an explicit color is #RRGGBB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent: Option<String>,
    pub learning: bool,
    pub translation: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: 1,
            mode: Mode::Auto,
            orientation: Orientation::Horizontal,
            page_size: 9,
            font_size: 18,
            theme: Theme::System,
            density: Density::Standard,
            hints: HintLevel::Basic,
            accent: None,
            learning: false,
            translation: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadError {
    Io,
    Oversized,
    Invalid,
    UnsupportedSchema,
    Range,
    Busy,
    Exhausted,
}
impl Settings {
    pub fn parse(bytes: &[u8]) -> Result<Self, LoadError> {
        if bytes.len() > MAX_BYTES {
            return Err(LoadError::Oversized);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| LoadError::Invalid)?;
        // Never return parser diagnostics containing user-provided file contents.
        let settings: Self = toml::from_str(text).map_err(|_| LoadError::Invalid)?;
        if settings.schema != 1 {
            return Err(LoadError::UnsupportedSchema);
        }
        if !(1..=16).contains(&settings.page_size) || !(12..=36).contains(&settings.font_size) {
            return Err(LoadError::Range);
        }
        if settings.accent.as_ref().is_some_and(|color| {
            color.len() != 7
                || !color.starts_with('#')
                || !color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit)
        }) {
            return Err(LoadError::Invalid);
        }
        Ok(settings)
    }

    /// A single numbered column never exposes keys above 9. Preserve the
    /// configured value (including old 10–16 settings); the presenter
    /// must paginate the complete candidate list using this effective size.
    pub fn numbered_rows(&self) -> u8 {
        self.page_size.min(9)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub revision: u64,
    pub settings: Settings,
}

struct SourceState {
    snapshot: Arc<Snapshot>,
    available: bool,
}

pub struct Store {
    current: RwLock<SourceState>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            current: RwLock::new(SourceState {
                snapshot: Arc::new(Snapshot {
                    revision: 1,
                    settings: Settings::default(),
                }),
                available: true,
            }),
        }
    }
}

impl Store {
    /// Non-blocking read. Caller retains its last valid snapshot on Busy.
    pub fn snapshot(&self) -> Result<Arc<Snapshot>, LoadError> {
        self.current
            .try_read()
            .map(|s| Arc::clone(&s.snapshot))
            .map_err(|_| LoadError::Busy)
    }

    /// Safety-sensitive callers never use a display-only last-good
    /// snapshot when the strict source has become unavailable.
    pub fn authorized_snapshot(&self) -> Result<Arc<Snapshot>, LoadError> {
        let state = self.current.try_read().map_err(|_| LoadError::Busy)?;
        if !state.available {
            return Err(LoadError::Invalid);
        }
        Ok(state.snapshot.clone())
    }

    /// Single-owner reload worker only. No filesystem read while holding the lock.
    /// Parse failures leave the last valid snapshot untouched.
    pub fn reload_bytes(&self, bytes: &[u8]) -> Result<bool, LoadError> {
        let next = Settings::parse(bytes)?;
        let mut current = self.current.write().map_err(|_| LoadError::Busy)?;
        if current.available && current.snapshot.settings == next {
            return Ok(false);
        }
        let revision = current
            .snapshot
            .revision
            .checked_add(1)
            .ok_or(LoadError::Exhausted)?;
        current.snapshot = Arc::new(Snapshot {
            revision,
            settings: next,
        });
        current.available = true;
        Ok(true)
    }

    /// Caller supplies an already validated path under the installation data root.
    /// Invoke only from the settings worker, not from TSF callbacks.
    pub fn reload_file(&self, path: &Path) -> Result<bool, LoadError> {
        let mut bytes = Vec::new();
        File::open(path)
            .and_then(|file| file.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
            .map_err(|_: io::Error| LoadError::Io)?;
        self.reload_bytes(&bytes)
    }

    /// Strict source owner only, outside callbacks. Keep the last good
    /// display values but withdraw all authorization on any read/parse
    /// error. Recovery, even to identical values, publishes a new Arc.
    /// The caller still verifies the local root and serializes writers.
    pub fn reload_authorized_file(&self, path: &Path) -> Result<bool, LoadError> {
        let result = self.reload_file(path);
        if result.is_err() {
            let mut current = self.current.write().map_err(|_| LoadError::Busy)?;
            current.available = false;
        }
        result
    }

    /// A strict source that has stopped is no longer authoritative.
    /// Only the source owner may call this, never a key/edit callback.
    pub(crate) fn withdraw_source(&self) {
        if let Ok(mut current) = self.current.write() {
            current.available = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = include_str!("../fixtures/settings.toml");

    #[test]
    fn defaults_roundtrip_and_noop() {
        let text = toml::to_string(&Settings::default()).unwrap();
        assert_eq!(
            Settings::parse(text.as_bytes()).unwrap(),
            Settings::default()
        );
        let store = Store::default();
        assert!(!store.reload_bytes(VALID.as_bytes()).unwrap());
        assert_eq!(store.snapshot().unwrap().revision, 1);
    }

    #[test]
    fn invalid_never_replaces_snapshot() {
        let store = Store::default();
        let before = store.snapshot().unwrap();
        for bad in [
            VALID.replace("schema = 1", "schema = 2"),
            VALID.replace("page_size = 9", "page_size = 0"),
            VALID.replace("font_size = 18", "font_size = 99"),
            VALID.replace("auto", "unknown"),
            format!("{VALID}\ntelemetry = true"),
            format!("{VALID}\ntheme = \"unknown\""),
            format!("{VALID}\ndensity = \"expanded\""),
            format!("{VALID}\nhints = \"verbose\""),
            format!("{VALID}\naccent = \"#12345G\""),
            format!("{VALID}\naccent = \"#12345678\""),
            format!("{VALID}\npage_size = 8"),
            "schema = 1".into(),
        ] {
            assert!(store.reload_bytes(bad.as_bytes()).is_err());
            assert!(Arc::ptr_eq(&before, &store.snapshot().unwrap()));
        }
        assert_eq!(
            store.reload_bytes(&vec![0; MAX_BYTES + 1]),
            Err(LoadError::Oversized)
        );
        assert_eq!(store.reload_bytes(&[255]), Err(LoadError::Invalid));
    }

    #[test]
    fn old_snapshot_remains_valid() {
        let store = Store::default();
        let before = store.snapshot().unwrap();
        let updated = VALID
            .replace("horizontal", "vertical")
            .replace("page_size = 9", "page_size = 6");
        assert!(store.reload_bytes(updated.as_bytes()).unwrap());
        let next = store.snapshot().unwrap();
        assert_eq!(next.revision, 2);
        assert_eq!(next.settings.orientation, Orientation::Vertical);
        assert_eq!(next.settings.page_size, 6);
        assert_eq!(before.settings.orientation, Orientation::Horizontal);
        assert_eq!(before.revision, 1);
        assert!(!store.reload_bytes(updated.as_bytes()).unwrap());

        let appearance = format!(
            "{}\ntheme = \"dark\"\ndensity = \"compact\"\nhints = \"off\"\naccent = \"#4779B8\"",
            VALID.replace("page_size = 9", "page_size = 16")
        );
        assert!(store.reload_bytes(appearance.as_bytes()).unwrap());
        let current = store.snapshot().unwrap();
        assert_eq!(current.settings.page_size, 16);
        assert_eq!(current.settings.numbered_rows(), 9);
        assert_eq!(current.settings.theme, Theme::Dark);
        assert_eq!(current.settings.density, Density::Compact);
        assert_eq!(current.settings.hints, HintLevel::Off);
        assert_eq!(current.settings.accent.as_deref(), Some("#4779B8"));
        assert_eq!(next.settings.hints, HintLevel::Basic);
        assert_eq!(
            Settings::parse(toml::to_string(&current.settings).unwrap().as_bytes()).unwrap(),
            current.settings
        );
    }

    #[test]
    fn reader_does_not_wait_for_writer() {
        let store = Store::default();
        let guard = store.current.write().unwrap();
        assert_eq!(store.snapshot().unwrap_err(), LoadError::Busy);
        drop(guard);
        assert!(store.snapshot().is_ok());
    }

    #[test]
    fn bounded_file_reload_and_missing_file() {
        let root = std::env::temp_dir().join(format!("moxu-settings-spike-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("settings.toml");
        let store = Store::default();
        {
            assert_eq!(store.reload_file(&path), Err(LoadError::Io));
            std::fs::write(&path, VALID.replace("page_size = 9", "page_size = 7")).unwrap();
            assert!(store.reload_file(&path).unwrap());
            std::fs::write(&path, "truncated =").unwrap();
            assert_eq!(store.reload_file(&path), Err(LoadError::Invalid));
            assert_eq!(store.snapshot().unwrap().settings.page_size, 7);
            std::fs::write(&path, vec![0; MAX_BYTES + 1]).unwrap();
            assert_eq!(store.reload_file(&path), Err(LoadError::Oversized));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}

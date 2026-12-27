//! Single-writer persistence experiment for a trusted local data directory.
//! Never run on the TSF callback thread.
use crate::{LoadError, Settings, MAX_BYTES};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, PartialEq, Eq)]
pub enum SaveError {
    Invalid(LoadError),
    Io,
    Conflict,
}

fn read_valid(path: &Path) -> Result<Option<Vec<u8>>, SaveError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() => return Err(SaveError::Io),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(SaveError::Io),
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| SaveError::Io)?;
    Settings::parse(&bytes).map_err(SaveError::Invalid)?;
    Ok(Some(bytes))
}

struct Pending(PathBuf);
impl Drop for Pending {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn stage(root: &Path, bytes: &[u8]) -> Result<Pending, SaveError> {
    let path = root.join(format!(
        ".settings-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| SaveError::Io)?;
    let pending = Pending(path);
    file.write_all(bytes).map_err(|_| SaveError::Io)?;
    file.sync_all().map_err(|_| SaveError::Io)?;
    drop(file);
    Ok(pending)
}

/// Load current settings; corrupt content is not silently treated as absent.
pub fn load(root: &Path) -> Result<Option<Settings>, SaveError> {
    read_valid(&root.join("settings.toml"))?
        .map(|bytes| Settings::parse(&bytes).map_err(SaveError::Invalid))
        .transpose()
}

/// Explicit recovery source; never automatically overwrites current settings.
pub fn load_backup(root: &Path) -> Result<Option<Settings>, SaveError> {
    read_valid(&root.join("settings.previous.toml"))?
        .map(|bytes| Settings::parse(&bytes).map_err(SaveError::Invalid))
        .transpose()
}

/// Caller serializes all writes and validates a private, local, non-reparse root.
/// expected=None means first creation only. Invalid existing files are refused.
/// A previous valid version is saved before replacing the current file.
/// This is not an interprocess CAS or a power-loss durability guarantee.
pub fn save(root: &Path, expected: Option<&Settings>, next: &Settings) -> Result<(), SaveError> {
    save_with(root, expected, next, |from, to| fs::rename(from, to))
}

fn save_with(
    root: &Path,
    expected: Option<&Settings>,
    next: &Settings,
    replace: impl Fn(&Path, &Path) -> io::Result<()>,
) -> Result<(), SaveError> {
    let bytes = toml::to_string(next).map_err(|_| SaveError::Io)?;
    Settings::parse(bytes.as_bytes()).map_err(SaveError::Invalid)?;
    let current = root.join("settings.toml");
    let backup = root.join("settings.previous.toml");
    let original = read_valid(&current)?;
    let previous = original
        .as_deref()
        .map(Settings::parse)
        .transpose()
        .map_err(SaveError::Invalid)?;
    if previous.as_ref() != expected {
        return Err(SaveError::Conflict);
    }
    if previous.as_ref() == Some(next) {
        return Ok(());
    }
    let pending = stage(root, bytes.as_bytes())?;
    // Retain only a validated prior version. Refuse invalid backup target types.
    if let Some(old) = original {
        match fs::symlink_metadata(&backup) {
            Ok(m) if !m.is_file() => return Err(SaveError::Io),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(SaveError::Io),
        }
        let previous_file = stage(root, &old)?;
        replace(&previous_file.0, &backup).map_err(|_| SaveError::Io)?;
    }
    replace(&pending.0, &current).map_err(|_| SaveError::Io)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "moxu-save-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn saves_and_keeps_previous_valid_version() {
        let root = Root::new();
        let old = Settings::default();
        let next = Settings {
            page_size: 6,
            ..old.clone()
        };
        save(&root.0, None, &old).unwrap();
        save(&root.0, Some(&old), &next).unwrap();
        assert_eq!(load(&root.0).unwrap(), Some(next.clone()));
        assert_eq!(load_backup(&root.0).unwrap(), Some(old.clone()));
        assert_eq!(save(&root.0, Some(&old), &old), Err(SaveError::Conflict));
        save(&root.0, Some(&next), &next).unwrap();
        assert_eq!(load_backup(&root.0).unwrap(), Some(old));
    }

    #[test]
    fn failed_replace_preserves_original_and_cleans_staging() {
        let root = Root::new();
        let old = Settings::default();
        let next = Settings {
            page_size: 7,
            ..old.clone()
        };
        save(&root.0, None, &old).unwrap();
        let result = save_with(&root.0, Some(&old), &next, |from, to| {
            if to.ends_with("settings.toml") {
                Err(io::Error::other("injected replace failure"))
            } else {
                fs::rename(from, to)
            }
        });
        assert_eq!(result, Err(SaveError::Io));
        assert_eq!(load(&root.0).unwrap(), Some(old.clone()));
        assert_eq!(load_backup(&root.0).unwrap(), Some(old));
        assert_eq!(fs::read_dir(&root.0).unwrap().count(), 2);
    }

    #[test]
    fn invalid_input_and_corrupt_current_are_not_overwritten() {
        let root = Root::new();
        let old = Settings::default();
        let invalid = Settings {
            page_size: 0,
            ..old.clone()
        };
        assert_eq!(
            save(&root.0, None, &invalid),
            Err(SaveError::Invalid(LoadError::Range))
        );
        assert_eq!(load(&root.0).unwrap(), None);
        fs::write(root.0.join("settings.toml"), b"broken =").unwrap();
        assert!(matches!(
            save(&root.0, None, &old),
            Err(SaveError::Invalid(_))
        ));
        assert_eq!(fs::read(root.0.join("settings.toml")).unwrap(), b"broken =");
    }
}

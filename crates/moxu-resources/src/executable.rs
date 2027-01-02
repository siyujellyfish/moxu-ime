//! Worker-only executable integrity check, not a release trust provider.
//! The installer must independently approve the digest and secure the
//! directory namespace and dependent DLLs. Never use PATH or a self-pin
//! as production approval. No executable is launched by this module.
use crate::{sha256, Digest};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
    process::Command,
};

const MAX_EXECUTABLE_BYTES: u64 = 128 * 1024 * 1024;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unapproved service executable",
    )
}

fn check_path(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || !matches!(
            path.components().next(),
            Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        )
        || path.components().any(|part| part == Component::ParentDir)
        || !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("moxu-service.exe"))
    {
        return Err(denied());
    }
    for (index, ancestor) in path.ancestors().enumerate() {
        let metadata = fs::symlink_metadata(ancestor)?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || (index == 0 && !metadata.is_file())
            || (index != 0 && !metadata.is_dir())
        {
            return Err(denied());
        }
    }
    Ok(())
}

/// Retain the verified file with read sharing only; other handles cannot
/// write/delete it while this owner lives. Keep the guard alive through
/// process creation and recovery. Parent directory ACL and namespace
/// integrity are independent prerequisites, not proven by this guard.
pub struct VerifiedExecutable {
    path: PathBuf,
    _file: File,
}

impl VerifiedExecutable {
    /// Off the host apartment. Expected digest comes from an independently
    /// approved artifact manifest, never from the untrusted installation.
    pub fn open(path: &Path, approved: Digest) -> io::Result<Self> {
        check_path(path)?;
        let canonical = fs::canonicalize(path)?;
        check_path(&canonical)?;
        let mut file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&canonical)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || !(2..=MAX_EXECUTABLE_BYTES).contains(&metadata.len())
        {
            return Err(denied());
        }
        let mut bytes = Vec::new();
        (&mut file)
            .take(MAX_EXECUTABLE_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 != metadata.len()
            || !bytes.starts_with(b"MZ")
            || sha256(&bytes)? != approved
        {
            return Err(denied());
        }
        check_path(&canonical)?;
        Ok(Self {
            path: canonical,
            _file: file,
        })
    }

    /// Use the exact absolute image path, not PATH search. The trusted
    /// caller retains this owner and supplies only approved arguments.
    pub fn command(&self) -> io::Result<Command> {
        check_path(&self.path)?;
        if fs::canonicalize(&self.path)? != self.path {
            return Err(denied());
        }
        let mut command = Command::new(&self.path);
        command.current_dir(self.path.parent().ok_or_else(denied)?);
        Ok(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn independently_pinned_file_refuses_mutation_and_wrong_hash() {
        let root = std::env::temp_dir().join(format!("moxu-executable-pin-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("moxu-service.exe");
        let bytes = b"MZ disposable test data, never executed";
        fs::write(&path, bytes).unwrap();
        let pin = sha256(bytes).unwrap();
        assert!(VerifiedExecutable::open(Path::new("moxu-service.exe"), pin).is_err());
        assert!(VerifiedExecutable::open(&path, [0; 32]).is_err());
        let guard = VerifiedExecutable::open(&path, pin).unwrap();
        assert_eq!(
            guard.command().unwrap().get_program(),
            fs::canonicalize(&path).unwrap().as_os_str()
        );
        assert!(fs::write(&path, b"MZ modified").is_err());
        assert!(fs::remove_file(&path).is_err());
        drop(guard);
        fs::write(&path, b"MZ modified").unwrap();
        assert!(VerifiedExecutable::open(&path, pin).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}

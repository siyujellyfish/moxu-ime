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
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

fn denied() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "unapproved service executable",
    )
}

fn check_path(path: &Path, name: &str) -> io::Result<()> {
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
            .is_some_and(|actual| actual.eq_ignore_ascii_case(name))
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
        Self::open_image(path, "moxu-service.exe", approved)
    }

    fn open_image(path: &Path, name: &str, approved: Digest) -> io::Result<Self> {
        check_path(path, name)?;
        let canonical = fs::canonicalize(path)?;
        check_path(&canonical, name)?;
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
        check_path(&canonical, name)?;
        Ok(Self {
            path: canonical,
            _file: file,
        })
    }

    /// Use the exact absolute image path, not PATH search. The trusted
    /// caller retains this owner and supplies only approved arguments.
    pub fn command(&self) -> io::Result<Command> {
        check_path(&self.path, "moxu-service.exe")?;
        if fs::canonicalize(&self.path)? != self.path {
            return Err(denied());
        }
        let mut command = Command::new(&self.path);
        command.current_dir(self.path.parent().ok_or_else(denied)?);
        Ok(command)
    }
}

/// Independently approved binary directory and per-image hashes. The
/// caller must obtain these from trusted setup, never by scanning the
/// installation it is about to verify. No paths come from IPC or TOML.
pub struct InstallationInventory<'a> {
    pub directory: &'a Path,
    pub service: Digest,
    pub tip: Digest,
    pub local_dlls: &'a [(&'a str, Digest)],
}

/// Hold every approved image open for the lifetime of registration or
/// launch. This checks the on-disk inventory, not its issuer or the ACLs.
pub struct VerifiedInstallation {
    service: VerifiedExecutable,
    tip: VerifiedExecutable,
    dependencies: Vec<VerifiedExecutable>,
    _directory: File,
}

impl VerifiedInstallation {
    pub fn open(inventory: InstallationInventory<'_>) -> io::Result<Self> {
        let root = inventory.directory;
        let path = root.join("moxu-service.exe");
        check_path(&path, "moxu-service.exe")?;
        // Deny delete sharing on the binary directory through the handoff.
        let directory = OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(root)?;
        let metadata = directory.metadata()?;
        if !metadata.is_dir() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(denied());
        }
        let service = VerifiedExecutable::open(&path, inventory.service)?;
        let tip = VerifiedExecutable::open_image(
            &root.join("moxu_tsf.dll"),
            "moxu_tsf.dll",
            inventory.tip,
        )?;
        let mut dependencies = Vec::new();
        for &(name, pin) in inventory.local_dlls {
            // A local dependency is a single DLL name, never a relative
            // path, an alternate stream or a second copy of the TIP.
            if !name.to_ascii_lowercase().ends_with(".dll")
                || name.eq_ignore_ascii_case("moxu_tsf.dll")
                || name.contains(['/', '\\', ':', '\0'])
            {
                return Err(denied());
            }
            dependencies.push(VerifiedExecutable::open_image(&root.join(name), name, pin)?);
        }
        let verified = Self {
            service,
            tip,
            dependencies,
            _directory: directory,
        };
        verified.check_directory()?;
        Ok(verified)
    }

    // Require an exact binary-only directory. In particular, an extra
    // loader redirection file or unlisted DLL is not silently ignored.
    fn check_directory(&self) -> io::Result<()> {
        let root = self.service.path.parent().ok_or_else(denied)?;
        let mut expected = std::collections::BTreeSet::new();
        for image in [&self.service, &self.tip]
            .into_iter()
            .chain(&self.dependencies)
        {
            if image.path.parent() != Some(root) || !expected.insert(image.path.as_path()) {
                return Err(denied());
            }
        }
        for entry in fs::read_dir(root)? {
            if !expected.remove(entry?.path().as_path()) {
                return Err(denied());
            }
        }
        if !expected.is_empty() {
            return Err(denied());
        }
        Ok(())
    }

    pub fn tip_path(&self) -> io::Result<&Path> {
        self.check_directory()?;
        check_path(&self.tip.path, "moxu_tsf.dll")?;
        Ok(&self.tip.path)
    }

    pub fn service_command(&self) -> io::Result<Command> {
        self.check_directory()?;
        self.service.command()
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

    #[test]
    fn installation_requires_the_exact_pinned_binary_set() {
        let root = std::env::temp_dir().join(format!("moxu-inventory-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let write = |name: &str| {
            let bytes = format!("MZ fixture {name}");
            fs::write(root.join(name), &bytes).unwrap();
            sha256(bytes.as_bytes()).unwrap()
        };
        let service = write("moxu-service.exe");
        let tip = write("moxu_tsf.dll");
        let dep = write("support.dll");
        let open = |name: &str, pin| {
            VerifiedInstallation::open(InstallationInventory {
                directory: &root,
                service,
                tip,
                local_dlls: &[(name, pin)],
            })
        };
        assert!(open("../support.dll", dep).is_err());
        assert!(open("support.dll", tip).is_err());
        let guard = open("support.dll", dep).unwrap();
        assert!(guard.tip_path().unwrap().ends_with("moxu_tsf.dll"));
        assert!(guard.service_command().is_ok());
        assert!(fs::remove_file(root.join("support.dll")).is_err());
        write("unexpected.dll");
        assert!(guard.tip_path().is_err());
        assert!(guard.service_command().is_err());
        drop(guard);
        fs::remove_dir_all(root).unwrap();
    }
}

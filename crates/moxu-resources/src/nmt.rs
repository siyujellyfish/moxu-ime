//! Verified local NMT assets, not a download or license approval mechanism.
//! Caller must supply installation-owned, ACL-protected directories and
//! independently approved executable/DLL digests. No runtime model discovery.
//! File handles deny ordinary writes/deletion while retained. This does not
//! defend against privileged writers or untrusted ancestor directory swaps.
use crate::{invalid, parse_digest, sha256, Digest};
use moxu_core::translation::Direction;
use std::{
    fs::{File, OpenOptions},
    io::{self, Read},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};

const MAX_FILE: u64 = 64 * 1024 * 1024;
const REPARSE_POINT: u32 = 0x400;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;

struct Asset {
    name: &'static str,
    bytes: u64,
    hash: &'static str,
}

const ZH_EN: [Asset; 4] = [
    Asset {
        name: "model.zhen.intgemm.alphas.bin",
        bytes: 43849787,
        hash: "0aee91790894458f5d367551f6edcd4c9cb97852c34f221bcbf9f4701ebcf0cd",
    },
    Asset {
        name: "srcvocab.zhen.spm",
        bytes: 769669,
        hash: "5cc6a76611dbf86219f109141533606b15ecb34eee83673bb86b2c16b14734db",
    },
    Asset {
        name: "trgvocab.zhen.spm",
        bytes: 812572,
        hash: "7bf002db37c10d3b114cc5588d7fdcb16c57d0fd1e2c34354c22cc9f0b6c3c29",
    },
    Asset {
        name: "lex.50.50.zhen.s2t.bin",
        bytes: 6385944,
        hash: "aa7daf6cfc85c0cd2c10e2944d66f6da55497c9c6408789f3adfded4074c2fb1",
    },
];

const EN_ZH: [Asset; 4] = [
    Asset {
        name: "model.enzh.intgemm.alphas.bin",
        bytes: 43849787,
        hash: "559ab90d723a58c1f1e2ab7cc12137bc667af5ba3e325e3eb30b5cdc930db520",
    },
    Asset {
        name: "srcvocab.enzh.spm",
        bytes: 803694,
        hash: "2266df70492162a249ab1c0154f929bd6098b246544c666c1a0d5a24dde7d2ea",
    },
    Asset {
        name: "trgvocab.enzh.spm",
        bytes: 751671,
        hash: "22b91a4436d70b91ab8777c677252ab5fae2bc284d71f977df5206c110e3444c",
    },
    Asset {
        name: "lex.50.50.enzh.s2t.bin",
        bytes: 4057188,
        hash: "d891404d1436a7334df12539fe30a26f9e9f2b80bd42fdb8b5f8849e8a1e942b",
    },
];

/// Pin of an independently approved runtime build, not a digest learned
/// from a candidate executable at launch.
#[derive(Clone, Copy)]
pub struct RuntimePin {
    pub bytes: u64,
    pub hash: Digest,
}

fn local_path(path: &Path) -> bool {
    let mut parts = path.components();
    matches!(parts.next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        && matches!(parts.next(), Some(Component::RootDir))
        && parts.all(|p| matches!(p, Component::Normal(name) if !name.to_string_lossy().contains(':')))
}

fn directory(path: &Path) -> io::Result<File> {
    if !local_path(path) {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_dir() || metadata.file_attributes() & REPARSE_POINT != 0 {
        return Err(invalid());
    }
    Ok(file)
}

fn open_exact(path: &Path, expected: u64) -> io::Result<(File, Vec<u8>)> {
    if !(1..=MAX_FILE).contains(&expected) {
        return Err(invalid());
    }
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.file_attributes() & REPARSE_POINT != 0
        || metadata.len() != expected
    {
        return Err(invalid());
    }
    // One file at a time, <=64 MiB transient; bytes dropped before worker
    // launch. No claim that this is a streaming or zero-copy hash.
    let mut bytes = Vec::with_capacity(expected as usize);
    (&mut file).take(expected + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != expected {
        return Err(invalid());
    }
    Ok((file, bytes))
}

fn verify_file(path: &Path, pin: RuntimePin) -> io::Result<File> {
    let (file, bytes) = open_exact(path, pin.bytes)?;
    if sha256(&bytes)? != pin.hash {
        return Err(invalid());
    }
    Ok(file)
}

fn config(assets: &[Asset; 4]) -> String {
    format!(
        "relative-paths: true\nmodels:\n- {}\nvocabs:\n- {}\n- {}\nshortlist:\n- {}\n- false\nbeam-size: 1\nnormalize: 1.0\nword-penalty: 0\nmax-length-break: 128\nmini-batch-words: 256\nworkspace: 16\nmax-length-factor: 2.0\nskip-cost: true\ncpu-threads: 0\nquiet: true\nquiet-translation: true\ngemm-precision: int8shiftAlphaAll",
        assets[0].name, assets[1].name, assets[2].name, assets[3].name
    )
}

fn verify_config(path: &Path, expected: &str) -> io::Result<File> {
    // Only the exact fixed config, LF or CRLF, with optional final newline.
    // No arbitrary YAML, absolute paths, alternative precision or extra keys.
    let length = std::fs::symlink_metadata(path)?.len();
    if length > 2048 {
        return Err(invalid());
    }
    let (file, bytes) = open_exact(path, length)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| invalid())?;
    let normalized = text.replace("\r\n", "\n");
    if normalized != expected && normalized.strip_suffix('\n') != Some(expected) {
        return Err(invalid());
    }
    Ok(file)
}

/// One verified direction plus runtime. Hold through worker exit/reap.
/// Directory ACLs and trusted ancestor paths are separate prerequisites.
/// The caller must not publish paths or launch on any partial verification.
pub struct VerifiedNmt {
    executable: PathBuf,
    config: PathBuf,
    direction: Direction,
    _locks: Vec<File>,
}

impl VerifiedNmt {
    /// Local staging only. Runtime names and model roles are fixed.
    /// This is integrity verification, not a signature or a sandbox.
    pub fn load(
        runtime: &Path,
        models: &Path,
        direction: Direction,
        exe_pin: RuntimePin,
        dll_pin: RuntimePin,
    ) -> io::Result<Self> {
        let (name, assets) = match direction {
            Direction::ZhEn => ("zh-Hant-en", &ZH_EN),
            Direction::EnZh => ("en-zh-Hant", &EN_ZH),
        };
        let model = models.join(name);
        let mut locks = vec![directory(runtime)?, directory(models)?, directory(&model)?];
        let executable = runtime.join("native-sample.exe");
        locks.push(verify_file(&executable, exe_pin)?);
        locks.push(verify_file(&runtime.join("bergamot.dll"), dll_pin)?);
        for asset in assets {
            let pin = RuntimePin {
                bytes: asset.bytes,
                hash: parse_digest(asset.hash)?,
            };
            locks.push(verify_file(&model.join(asset.name), pin)?);
        }
        let config_path = model.join("workspace-16.yml");
        locks.push(verify_config(&config_path, &config(assets))?);
        Ok(Self {
            executable,
            config: config_path,
            direction,
            _locks: locks,
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn config(&self) -> &Path {
        &self.config
    }

    pub fn direction(&self) -> Direction {
        self.direction
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "moxu-nmt-pin-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn exact_hash_size_and_share_lock() {
        let temp = Temp::new();
        let path = temp.0.join("asset.bin");
        std::fs::write(&path, b"original").unwrap();
        let pin = RuntimePin {
            bytes: 8,
            hash: sha256(b"original").unwrap(),
        };
        let file = verify_file(&path, pin).unwrap();
        assert!(std::fs::write(&path, b"modified").is_err());
        assert!(std::fs::remove_file(&path).is_err());
        drop(file);
        std::fs::write(&path, b"modified").unwrap();
        assert!(verify_file(&path, pin).is_err());
        std::fs::write(&path, b"short").unwrap();
        assert!(verify_file(&path, pin).is_err());
        assert!(verify_file(&path, RuntimePin { bytes: MAX_FILE + 1, ..pin }).is_err());
    }

    #[test]
    fn config_is_exact_and_direction_specific() {
        let temp = Temp::new();
        let path = temp.0.join("config.yml");
        let expected = config(&ZH_EN);
        std::fs::write(&path, &expected).unwrap();
        assert!(verify_config(&path, &expected).is_ok());
        assert!(verify_config(&path, &config(&EN_ZH)).is_err());
        std::fs::write(&path, expected.replace('\n', "\r\n") + "\r\n").unwrap();
        assert!(verify_config(&path, &expected).is_ok());
        std::fs::write(&path, format!("{expected}\nmodels:\n- C:/other.bin")).unwrap();
        assert!(verify_config(&path, &expected).is_err());
    }

    #[test]
    fn fixed_pins_and_local_paths() {
        for assets in [&ZH_EN, &EN_ZH] {
            assert_eq!(assets.len(), 4);
            for asset in assets {
                assert!(parse_digest(asset.hash).is_ok());
                assert!(asset.bytes <= MAX_FILE);
            }
        }
        for path in ["relative", r"\\server\share", r"C:\one\..\two", r"C:\one:stream"] {
            assert!(!local_path(Path::new(path)));
        }
        assert!(local_path(Path::new(r"C:\Program Files\MoXu")));
    }
}

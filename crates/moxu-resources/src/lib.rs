//! Windows resource boundary: integrity, canonical manifest and local generation ledger.
//! A trusted caller supplies an independently approved manifest hash. A hash
//! is not a signature, license approval, or protection against profile rollback.
#![cfg(windows)]
#![deny(unsafe_code)]

pub mod context;
pub mod corpus;
mod mapped;
pub mod naer;
pub mod nmt;
mod nmt_hash;
pub mod symbols;
pub mod translation;
pub mod unihan;
pub mod unihan_catalog;
pub mod words;

use moxu_core::{
    lexicon::{Lexicon, MAX_INDEX_BYTES, MAX_RESOURCE_BYTES},
    snapshot::VersionedEngine,
};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    num::NonZeroU32,
    os::windows::fs::OpenOptionsExt,
    path::Path,
    sync::Arc,
};

pub const MAX_MANIFEST_BYTES: usize = 2048;
const MAX_GENERATIONS: usize = 65_536;
const RECORD_BYTES: usize = 64;
const MAGIC: &[u8; 4] = b"MGR1";

pub type Digest = [u8; 32];

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid MoXu resource or registry",
    )
}

#[allow(unsafe_code)]
pub fn sha256(data: &[u8]) -> io::Result<Digest> {
    use std::ffi::c_void;
    // Windows SDK bcrypt.h; BCryptHash uses an algorithm pseudo-handle
    // (BCRYPT_SHA256_ALG_HANDLE = 0x41). It is not an owned handle.
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptHash(
            algorithm: *mut c_void,
            secret: *const u8,
            secret_len: u32,
            input: *const u8,
            input_len: u32,
            output: *mut u8,
            output_len: u32,
        ) -> i32;
    }
    let length = u32::try_from(data.len()).map_err(|_| invalid())?;
    let mut output = [0; 32];
    // SAFETY: input/output slices stay live for this synchronous call, sizes
    // match exactly, no MAC key, and the SDK-defined pseudo-handle is constant.
    let status = unsafe {
        BCryptHash(
            0x41usize as *mut c_void,
            std::ptr::null(),
            0,
            data.as_ptr(),
            length,
            output.as_mut_ptr(),
            32,
        )
    };
    if status < 0 {
        return Err(io::Error::other("Windows SHA-256 failed"));
    }
    Ok(output)
}

pub fn hex(digest: &Digest) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(64);
    for byte in digest {
        write!(&mut text, "{byte:02x}").expect("writing to String cannot fail");
    }
    text
}

pub fn parse_digest(text: &str) -> io::Result<Digest> {
    if text.len() != 64
        || !text
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(invalid());
    }
    let mut result = [0; 32];
    for (index, byte) in result.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).map_err(|_| invalid())?;
    }
    Ok(result)
}

fn label(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && text
            .bytes()
            .all(|b| (b'!'..=b'~').contains(&b) && b != b'=')
}

#[derive(Debug, PartialEq, Eq)]
pub struct Manifest {
    version: String,
    source: String,
    license: String,
    source_hash: Digest,
    binary_hash: Digest,
    binary_bytes: usize,
    index: Option<(Digest, usize)>,
}

impl Manifest {
    pub fn encode(&self) -> String {
        let magic = if self.index.is_some() { "MXR2" } else { "MXR1" };
        let mut out = format!(
            "{magic}\nformat=MXD1\nversion={}\nsource={}\nlicense={}\nsource_sha256={}\nbinary_sha256={}\nbinary_bytes={}\n",
            self.version, self.source, self.license, hex(&self.source_hash),
            hex(&self.binary_hash), self.binary_bytes
        );
        if let Some((digest, size)) = self.index {
            use std::fmt::Write as _;
            writeln!(
                &mut out,
                "index_format=MXF1\nindex_sha256={}\nindex_bytes={size}",
                hex(&digest)
            )
            .expect("writing to String cannot fail");
        }
        out
    }

    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(invalid());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        let mut lines = text.lines();
        let indexed = match lines.next() {
            Some("MXR1") => false,
            Some("MXR2") => true,
            _ => return Err(invalid()),
        };
        if lines.next() != Some("format=MXD1") {
            return Err(invalid());
        }
        let mut field = |name: &str| -> io::Result<&str> {
            lines
                .next()
                .and_then(|line| line.strip_prefix(name))
                .ok_or_else(invalid)
        };
        let mut manifest = Self {
            version: field("version=")?.to_owned(),
            source: field("source=")?.to_owned(),
            license: field("license=")?.to_owned(),
            source_hash: parse_digest(field("source_sha256=")?)?,
            binary_hash: parse_digest(field("binary_sha256=")?)?,
            binary_bytes: field("binary_bytes=")?.parse().map_err(|_| invalid())?,
            index: None,
        };
        if indexed {
            if field("index_format=")? != "MXF1" {
                return Err(invalid());
            }
            let digest = parse_digest(field("index_sha256=")?)?;
            let bytes: usize = field("index_bytes=")?.parse().map_err(|_| invalid())?;
            if !(44..=MAX_INDEX_BYTES).contains(&bytes) {
                return Err(invalid());
            }
            manifest.index = Some((digest, bytes));
        }
        if !label(&manifest.version)
            || !label(&manifest.source)
            || !label(&manifest.license)
            || !(8..=MAX_RESOURCE_BYTES).contains(&manifest.binary_bytes)
            || manifest.encode().as_bytes() != bytes
        {
            return Err(invalid());
        }
        Ok(manifest)
    }

    pub fn binary_hash(&self) -> Digest {
        self.binary_hash
    }

    pub fn source_hash(&self) -> Digest {
        self.source_hash
    }

    pub fn index_hash(&self) -> Option<Digest> {
        self.index.map(|(hash, _)| hash)
    }

    pub fn version(&self) -> &str {
        &self.version
    }
}

/// Deterministic compiler. Source/rights approval belongs to the caller and
/// external provenance ledger. A self-authored manifest is not approval.
pub fn compile(
    source_tsv: &[u8],
    version: &str,
    source: &str,
    license: &str,
) -> io::Result<(Manifest, Vec<u8>)> {
    if source_tsv.len() > MAX_RESOURCE_BYTES || !label(version) || !label(source) || !label(license)
    {
        return Err(invalid());
    }
    let text = std::str::from_utf8(source_tsv).map_err(|_| invalid())?;
    let binary = Lexicon::from_tsv(text).map_err(|_| invalid())?.to_binary();
    let manifest = Manifest {
        version: version.to_owned(),
        source: source.to_owned(),
        license: license.to_owned(),
        source_hash: sha256(source_tsv)?,
        binary_hash: sha256(&binary)?,
        binary_bytes: binary.len(),
        index: None,
    };
    Ok((manifest, binary))
}

/// Formal compiler output, with both canonical rows and precompiled index.
pub struct IndexedResource {
    pub manifest: Manifest,
    pub rows: Vec<u8>,
    pub index: Vec<u8>,
}

pub fn compile_indexed(
    source_tsv: &[u8],
    version: &str,
    source: &str,
    license: &str,
) -> io::Result<IndexedResource> {
    if source_tsv.len() > MAX_RESOURCE_BYTES || !label(version) || !label(source) || !label(license)
    {
        return Err(invalid());
    }
    let text = std::str::from_utf8(source_tsv).map_err(|_| invalid())?;
    let lexicon = Lexicon::from_tsv(text).map_err(|_| invalid())?;
    let rows = lexicon.to_binary();
    let index = lexicon.index_binary();
    if index.len() > MAX_INDEX_BYTES {
        return Err(invalid());
    }
    let manifest = Manifest {
        version: version.to_owned(),
        source: source.to_owned(),
        license: license.to_owned(),
        source_hash: sha256(source_tsv)?,
        binary_hash: sha256(&rows)?,
        binary_bytes: rows.len(),
        index: Some((sha256(&index)?, index.len())),
    };
    Ok(IndexedResource {
        manifest,
        rows,
        index,
    })
}

/// Own an immutable validated lexicon; discard unneeded source bytes after
/// parsing so activation does not re-read disk or rebuild the FST.
pub struct VerifiedResource {
    manifest_hash: Digest,
    lexicon: Arc<Lexicon>,
}

impl VerifiedResource {
    pub fn verify(approved_manifest: Digest, manifest: &[u8], binary: Vec<u8>) -> io::Result<Self> {
        Self::verify_inner(approved_manifest, manifest, &binary, None)
    }

    pub fn verify_indexed(
        approved_manifest: Digest,
        manifest: &[u8],
        rows: &[u8],
        index: &[u8],
    ) -> io::Result<Self> {
        Self::verify_inner(
            approved_manifest,
            manifest,
            rows,
            Some(Cow::Borrowed(index)),
        )
    }

    fn verify_inner(
        approved_manifest: Digest,
        manifest: &[u8],
        binary: &[u8],
        index: Option<Cow<'_, [u8]>>,
    ) -> io::Result<Self> {
        if manifest.len() > MAX_MANIFEST_BYTES || sha256(manifest)? != approved_manifest {
            return Err(invalid());
        }
        let metadata = Manifest::parse(manifest)?;
        if binary.len() != metadata.binary_bytes || sha256(binary)? != metadata.binary_hash {
            return Err(invalid());
        }
        let lexicon = match (metadata.index, index) {
            (None, None) => Lexicon::from_binary(binary),
            (Some((hash, size)), Some(index))
                if index.len() == size && sha256(index.as_ref())? == hash =>
            {
                Lexicon::from_indexed_binary_owned(binary, index.into_owned())
            }
            _ => return Err(invalid()),
        }
        .map_err(|_| invalid())?;
        Ok(Self {
            manifest_hash: approved_manifest,
            lexicon: Arc::new(lexicon),
        })
    }

    /// Bounded private reads from an independently approved staging/resource
    /// directory. File content is hashed before use; no borrowed mapped view
    /// into a file that another process could mutate.
    pub fn load_dir(path: &Path, approved_manifest: Digest) -> io::Result<Self> {
        Self::load_dir_with(path, approved_manifest, Self::read_bounded)
    }

    /// Experimental mapped staging read. Copy into owned storage through
    /// Windows before verifying and parsing. No persistent mapped view or
    /// fault-prone direct pointer in lookup; not a zero-copy runtime.
    /// Explicit opt-in, no silent fallback on a failed read or integrity check.
    pub fn load_dir_mapped(path: &Path, approved_manifest: Digest) -> io::Result<Self> {
        Self::load_dir_with(path, approved_manifest, mapped::read)
    }

    fn read_bounded(path: &Path, cap: usize) -> io::Result<Vec<u8>> {
        let file = OpenOptions::new().read(true).share_mode(1).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut data = Vec::new();
        file.take(cap as u64 + 1).read_to_end(&mut data)?;
        if data.len() > cap {
            return Err(invalid());
        }
        Ok(data)
    }

    fn load_dir_with(
        path: &Path,
        approved_manifest: Digest,
        read_binary: fn(&Path, usize) -> io::Result<Vec<u8>>,
    ) -> io::Result<Self> {
        let manifest = Self::read_bounded(&path.join("manifest.mxr"), MAX_MANIFEST_BYTES)?;
        if sha256(&manifest)? != approved_manifest {
            return Err(invalid());
        }
        let metadata = Manifest::parse(&manifest)?;
        let rows = read_binary(&path.join("lexicon.mxd"), metadata.binary_bytes)?;
        match metadata.index {
            Some((_, size)) => {
                let index = read_binary(&path.join("lexicon.mxf"), size)?;
                Self::verify_inner(approved_manifest, &manifest, &rows, Some(Cow::Owned(index)))
            }
            None => Self::verify(approved_manifest, &manifest, rows),
        }
    }

    /// Worker-only, outside keystroke callbacks. A generation binds the entire
    /// approved manifest; changed provenance conservatively gets a new ID.
    pub fn activate(
        &self,
        registry: &mut Registry,
        english: &[&str],
    ) -> io::Result<VersionedEngine> {
        let generation = registry.register(self.manifest_hash)?;
        Ok(VersionedEngine::from_shared(
            generation,
            self.lexicon.clone(),
            english,
        ))
    }
}

fn chain(previous: Digest, manifest: Digest, generation: u32) -> io::Result<Digest> {
    let mut record = [0; 68];
    record[..32].copy_from_slice(&previous);
    record[32..64].copy_from_slice(&manifest);
    record[64..].copy_from_slice(&generation.to_le_bytes());
    sha256(&record)
}

/// Exclusive append-only local ledger. Only explicit fresh-profile provisioning
/// creates it; opening a missing or malformed ledger never silently resets IDs.
/// Backups must bind this file and the learning database to the same history.
/// Full-file rollback/deletion by a privileged writer is not detectable here.
pub struct Registry {
    file: File,
    ids: BTreeMap<Digest, NonZeroU32>,
    last: Digest,
    poisoned: bool,
}

impl Registry {
    /// Only for a new profile with no existing learning data. No overwrite.
    pub fn provision(path: &Path) -> io::Result<Self> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(path)?;
        file.write_all(MAGIC)?;
        file.sync_all()?;
        Self::read(file)
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(path)?;
        Self::read(file)
    }

    fn read(mut file: File) -> io::Result<Self> {
        let bound = MAGIC.len() + MAX_GENERATIONS * RECORD_BYTES;
        let mut bytes = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        (&mut file).take(bound as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > bound || !bytes.starts_with(MAGIC) {
            return Err(invalid());
        }
        let records = &bytes[MAGIC.len()..];
        if records.len() % RECORD_BYTES != 0 {
            return Err(invalid());
        }
        let mut ids = BTreeMap::new();
        let mut last = [0; 32];
        for (index, record) in records.chunks_exact(RECORD_BYTES).enumerate() {
            let generation = NonZeroU32::new(index as u32 + 1).ok_or_else(invalid)?;
            let manifest: Digest = record[..32].try_into().map_err(|_| invalid())?;
            let expected = chain(last, manifest, generation.get())?;
            if expected.as_slice() != &record[32..] || ids.insert(manifest, generation).is_some() {
                return Err(invalid());
            }
            last = expected;
        }
        Ok(Self {
            file,
            ids,
            last,
            poisoned: false,
        })
    }

    fn register(&mut self, manifest: Digest) -> io::Result<NonZeroU32> {
        if self.poisoned {
            return Err(invalid());
        }
        if let Some(&generation) = self.ids.get(&manifest) {
            return Ok(generation);
        }
        if self.ids.len() >= MAX_GENERATIONS {
            return Err(invalid());
        }
        let generation = NonZeroU32::new(self.ids.len() as u32 + 1).ok_or_else(invalid)?;
        let digest = chain(self.last, manifest, generation.get())?;
        // If any append or sync fails, do not publish or reuse the proposed ID.
        self.poisoned = true;
        self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&manifest)?;
        self.file.write_all(&digest)?;
        self.file.sync_all()?;
        self.ids.insert(manifest, generation);
        self.last = digest;
        self.poisoned = false;
        Ok(generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::input::InputMode;
    use std::num::NonZeroU64;

    const TSV: &[u8] = "pinyin\tming\t命\t100\npinyin\tming\t名\t80\n".as_bytes();

    fn verified(version: &str) -> VerifiedResource {
        let (manifest, binary) = compile(TSV, version, "original-fixture", "MIT").unwrap();
        let encoded = manifest.encode();
        VerifiedResource::verify(
            sha256(encoded.as_bytes()).unwrap(),
            encoded.as_bytes(),
            binary,
        )
        .unwrap()
    }

    #[test]
    fn known_sha256_and_canonical_manifest() {
        assert_eq!(
            hex(&sha256(b"abc").unwrap()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let (manifest, binary) = compile(TSV, "1", "original-fixture", "MIT").unwrap();
        let encoded = manifest.encode();
        assert_eq!(Manifest::parse(encoded.as_bytes()).unwrap(), manifest);
        assert_eq!(manifest.source_hash(), sha256(TSV).unwrap());
        assert_eq!(manifest.binary_hash(), sha256(&binary).unwrap());
        assert!(Manifest::parse(encoded.replace('\n', "\r\n").as_bytes()).is_err());
        assert!(Manifest::parse(format!("{encoded}extra=1\n").as_bytes()).is_err());
        assert!(compile(TSV, "bad\nlabel", "original-fixture", "MIT").is_err());
    }

    #[test]
    fn mismatched_approval_and_binary_fail_before_activation() {
        let (manifest, mut binary) = compile(TSV, "1", "original-fixture", "MIT").unwrap();
        let encoded = manifest.encode();
        assert!(VerifiedResource::verify([0; 32], encoded.as_bytes(), binary.clone()).is_err());
        binary[10] ^= 1;
        let approved = sha256(encoded.as_bytes()).unwrap();
        assert!(VerifiedResource::verify(approved, encoded.as_bytes(), binary).is_err());

        // Reuse existing real indexed-file loader for separate directions.
        use moxu_core::translation::Direction;
        use translation::VerifiedDictionary;
        let root = std::env::temp_dir().join(format!("moxu-translation-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let stage = |name: &str, source: &str| {
            let path = root.join(name);
            std::fs::create_dir(&path).unwrap();
            let pack = compile_indexed(source.as_bytes(), "1", name, "MIT").unwrap();
            let manifest = pack.manifest.encode();
            std::fs::write(path.join("manifest.mxr"), manifest.as_bytes()).unwrap();
            std::fs::write(path.join("lexicon.mxd"), &pack.rows).unwrap();
            std::fs::write(path.join("lexicon.mxf"), &pack.index).unwrap();
            (path, sha256(manifest.as_bytes()).unwrap())
        };
        let (forward, zh_pin) = stage("zh-en", "translation\t測試\ttest\t100");
        let (reverse, en_pin) = stage(
            "en-zh",
            "translation\ttest\t測試\t100\ntranslation\ttest\t檢驗\t90",
        );
        assert!(VerifiedDictionary::load(&forward, zh_pin, &reverse, zh_pin).is_err());
        assert!(VerifiedDictionary::load(&forward, [0; 32], &reverse, en_pin).is_err());
        let dictionary = VerifiedDictionary::load(&forward, zh_pin, &reverse, en_pin).unwrap();
        assert_eq!(dictionary.pins(), [zh_pin, en_pin]);
        assert_eq!(
            dictionary
                .dictionary()
                .lookup(Direction::EnZh, "TEST", 1)
                .unwrap()[0]
                .surface,
            "測試"
        );
        let mut query = dictionary
            .dictionary()
            .query(Direction::EnZh, "TEST")
            .unwrap();
        let first = query.next_page(1).unwrap().unwrap();
        assert_eq!(first.total, 2);
        assert_eq!(first.entries[0].surface, "測試");
        assert_eq!(first.next_offset, Some(1));
        std::fs::write(reverse.join("lexicon.mxf"), b"bad").unwrap();
        assert!(VerifiedDictionary::load(&forward, zh_pin, &reverse, en_pin).is_err());
        // The retained immutable resource, not a newly read file, supplies
        // the next page even when a replacement resource fails verification.
        let last = query.next_page(1).unwrap().unwrap();
        assert_eq!(last.total, 2);
        assert_eq!(last.entries[0].surface, "檢驗");
        assert!(last.next_offset.is_none());
        assert!(query.next_page(1).unwrap().is_none());
        assert_eq!(
            dictionary
                .dictionary()
                .lookup(Direction::ZhEn, "測試", 1)
                .unwrap()[0]
                .surface,
            "test"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn indexed_manifest_and_actual_file_load() {
        let pack = compile_indexed(TSV, "2", "original-fixture", "MIT").unwrap();
        let encoded = pack.manifest.encode();
        let approved = sha256(encoded.as_bytes()).unwrap();
        assert_eq!(Manifest::parse(encoded.as_bytes()).unwrap(), pack.manifest);
        assert_eq!(
            pack.manifest.index_hash(),
            Some(sha256(&pack.index).unwrap())
        );
        assert!(VerifiedResource::verify(approved, encoded.as_bytes(), pack.rows.clone()).is_err());
        let mut bad = pack.index.clone();
        bad[0] ^= 1;
        assert!(
            VerifiedResource::verify_indexed(approved, encoded.as_bytes(), &pack.rows, &bad)
                .is_err()
        );
        let root = std::env::temp_dir().join(format!("moxu-index-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("manifest.mxr"), encoded.as_bytes()).unwrap();
        std::fs::write(root.join("lexicon.mxd"), &pack.rows).unwrap();
        assert!(VerifiedResource::load_dir(&root, approved).is_err());
        assert!(VerifiedResource::load_dir_mapped(&root, approved).is_err());
        std::fs::write(root.join("lexicon.mxf"), &pack.index).unwrap();
        let loaded = VerifiedResource::load_dir(&root, approved).unwrap();
        let mut registry = Registry::provision(&root.join("registry")).unwrap();
        let engine = loaded.activate(&mut registry, &[]).unwrap();
        let mapped = VerifiedResource::load_dir_mapped(&root, approved).unwrap();
        assert_eq!(mapped.lexicon.index_binary(), pack.index);
        assert_eq!(mapped.lexicon.to_binary(), pack.rows);
        let mapped_engine = mapped.activate(&mut registry, &[]).unwrap();
        assert_eq!(mapped_engine.generation(), engine.generation());
        let mapped_set =
            mapped_engine.query(NonZeroU64::new(1).unwrap(), "ming", InputMode::Pinyin);
        assert_eq!(
            mapped_set.page(mapped_set.stamp(), 0, 9).unwrap().items[0]
                .candidate()
                .surface,
            "命"
        );
        assert!(VerifiedResource::load_dir_mapped(&root, [0; 32]).is_err());
        assert!(mapped::read(&root.join("lexicon.mxf"), 0).is_err());
        assert!(mapped::read(&root.join("lexicon.mxf"), pack.index.len() + 1).is_err());
        let set = engine.query(NonZeroU64::new(1).unwrap(), "ming", InputMode::Pinyin);
        assert_eq!(
            set.page(set.stamp(), 0, 9).unwrap().items[0]
                .candidate()
                .surface,
            "命"
        );
        std::fs::write(root.join("lexicon.mxf"), bad).unwrap();
        assert!(VerifiedResource::load_dir(&root, approved).is_err());
        assert!(VerifiedResource::load_dir_mapped(&root, approved).is_err());
        let retained = mapped_engine.query(NonZeroU64::new(2).unwrap(), "ming", InputMode::Pinyin);
        assert_eq!(
            retained.page(retained.stamp(), 0, 9).unwrap().items[0]
                .candidate()
                .surface,
            "命"
        );
        // The already-loaded engine retains the validated immutable version.
        assert_eq!(
            engine
                .query(NonZeroU64::new(2).unwrap(), "ming", InputMode::Pinyin)
                .stamp()
                .generation
                .get(),
            1
        );
        drop(registry);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn generation_persists_and_changed_manifest_cannot_alias() {
        let root = std::env::temp_dir().join(format!("moxu-resource-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("registry");
        assert!(Registry::open(&path).is_err());
        let first = verified("1");
        let second = verified("2");
        {
            let mut registry = Registry::provision(&path).unwrap();
            assert!(Registry::open(&path).is_err());
            assert!(Registry::provision(&path).is_err());
            let engine = first.activate(&mut registry, &[]).unwrap();
            let set = engine.query(NonZeroU64::new(1).unwrap(), "ming", InputMode::Pinyin);
            let page = set.page(set.stamp(), 0, 9).unwrap();
            assert_eq!(page.items[0].candidate().surface, "命");
            assert_eq!(page.items[0].dictionary_id().unwrap().generation.get(), 1);
            assert_eq!(
                second
                    .activate(&mut registry, &[])
                    .unwrap()
                    .generation()
                    .get(),
                2
            );
        }
        {
            let mut registry = Registry::open(&path).unwrap();
            assert_eq!(
                first
                    .activate(&mut registry, &[])
                    .unwrap()
                    .generation()
                    .get(),
                1
            );
            assert_eq!(
                second
                    .activate(&mut registry, &[])
                    .unwrap()
                    .generation()
                    .get(),
                2
            );
        }
        let mut damaged = std::fs::read(&path).unwrap();
        damaged[10] ^= 1;
        std::fs::write(&path, &damaged).unwrap();
        assert!(Registry::open(&path).is_err());
        damaged.truncate(damaged.len() - 1);
        std::fs::write(&path, &damaged).unwrap();
        assert!(Registry::open(&path).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}

//! Verified Unicode character shard catalog. Exact-key routing only;
//! caller loads on a resource worker and owns caching/session invalidation.
use crate::{hex, invalid, parse_digest, sha256, Digest, VerifiedResource};
use moxu_core::{
    lexicon::Mode,
    phonetic::{parse_dachen, pinyin_key},
};
use std::{
    fs::OpenOptions,
    io::{self, Read},
    path::Path,
};

const MAX_CATALOG_BYTES: usize = 64 * 1024;
const MAX_SHARDS: usize = 128;
const MAX_SHARD_ROWS: usize = 80_000;

#[derive(Debug)]
pub struct Descriptor {
    pub id: String,
    pub mode: Mode,
    pub first_key: String,
    pub last_key: String,
    pub rows: usize,
    pub manifest_hash: Digest,
}

pub struct Catalog {
    source_hash: Digest,
    shards: Vec<Descriptor>,
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Pinyin => "pinyin",
        Mode::Zhuyin => "zhuyin",
        _ => unreachable!("catalog contains only phonetic shards"),
    }
}

fn valid_key(mode: Mode, key: &str) -> bool {
    match mode {
        Mode::Pinyin => pinyin_key(key).is_some_and(|normalized| normalized == key),
        Mode::Zhuyin => {
            key.is_ascii()
                && key.bytes().all(|b| !b.is_ascii_uppercase())
                && parse_dachen(key).is_some()
        }
        _ => false,
    }
}

impl Catalog {
    pub fn parse(approved_hash: Digest, bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_CATALOG_BYTES || sha256(bytes)? != approved_hash {
            return Err(invalid());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        let mut lines = text.lines();
        if lines.next() != Some("MXU1") {
            return Err(invalid());
        }
        let source_hash = parse_digest(
            lines
                .next()
                .and_then(|line| line.strip_prefix("source_sha256="))
                .ok_or_else(invalid)?,
        )?;
        let count: usize = lines
            .next()
            .and_then(|line| line.strip_prefix("shards="))
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        if !(1..=MAX_SHARDS).contains(&count) {
            return Err(invalid());
        }
        let mut shards: Vec<Descriptor> = Vec::with_capacity(count);
        for index in 0..count {
            let mut fields = lines.next().ok_or_else(invalid)?.split('\t');
            let id = fields.next().ok_or_else(invalid)?;
            let mode = match fields.next() {
                Some("pinyin") => Mode::Pinyin,
                Some("zhuyin") => Mode::Zhuyin,
                _ => return Err(invalid()),
            };
            let first_key = fields.next().ok_or_else(invalid)?;
            let last_key = fields.next().ok_or_else(invalid)?;
            let rows: usize = fields
                .next()
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?;
            let manifest_hash = parse_digest(fields.next().ok_or_else(invalid)?)?;
            if id != format!("{}-{index:04}", mode_name(mode))
                || !valid_key(mode, first_key)
                || !valid_key(mode, last_key)
                || first_key > last_key
                || !(1..=MAX_SHARD_ROWS).contains(&rows)
                || fields.next().is_some()
            {
                return Err(invalid());
            }
            if let Some(previous) = shards.last() {
                // Compiler order is Pinyin, then Zhuyin, each lexicographic.
                if mode_name(previous.mode) > mode_name(mode)
                    || (previous.mode == mode && previous.last_key.as_str() >= first_key)
                {
                    return Err(invalid());
                }
            }
            shards.push(Descriptor {
                id: id.to_owned(),
                mode,
                first_key: first_key.to_owned(),
                last_key: last_key.to_owned(),
                rows,
                manifest_hash,
            });
        }
        let catalog = Self {
            source_hash,
            shards,
        };
        if lines.next().is_some() || catalog.encode().as_bytes() != bytes {
            return Err(invalid());
        }
        Ok(catalog)
    }

    fn encode(&self) -> String {
        use std::fmt::Write as _;
        let mut out = format!(
            "MXU1\nsource_sha256={}\nshards={}\n",
            hex(&self.source_hash),
            self.shards.len()
        );
        for shard in &self.shards {
            writeln!(
                &mut out,
                "{}\t{}\t{}\t{}\t{}\t{}",
                shard.id,
                mode_name(shard.mode),
                shard.first_key,
                shard.last_key,
                shard.rows,
                hex(&shard.manifest_hash)
            )
            .expect("String write");
        }
        out
    }

    pub fn load(root: &Path, approved_hash: Digest) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(root.join("catalog.mxu"))?;
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(MAX_CATALOG_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::parse(approved_hash, &bytes)
    }

    pub fn source_hash(&self) -> Digest {
        self.source_hash
    }

    /// A covered range may have gaps; a returned shard is not proof that
    /// the exact key exists. Never search by Unicode codepoint or Big Five.
    pub fn route(&self, mode: Mode, key: &str) -> Option<&Descriptor> {
        if !valid_key(mode, key) {
            return None;
        }
        self.shards.iter().find(|shard| {
            shard.mode == mode && shard.first_key.as_str() <= key && key <= shard.last_key.as_str()
        })
    }

    /// Verify the selected manifest and contents, including the catalog's
    /// claimed mode, boundaries and row count. Caller uses trusted root and
    /// performs all disk work off the TSF callback. No fallback on corruption.
    pub fn load_for_key(
        &self,
        root: &Path,
        mode: Mode,
        key: &str,
    ) -> io::Result<Option<VerifiedResource>> {
        let Some(shard) = self.route(mode, key) else {
            return Ok(None);
        };
        let resource = VerifiedResource::load_dir(&root.join(&shard.id), shard.manifest_hash)?;
        let mut count = 0;
        let mut first = None;
        let mut last = None;
        for entry in resource.lexicon.entries() {
            if entry.mode != mode {
                return Err(invalid());
            }
            first.get_or_insert(entry.key.as_str());
            last = Some(entry.key.as_str());
            count += 1;
        }
        if first != Some(shard.first_key.as_str())
            || last != Some(shard.last_key.as_str())
            || count != shard.rows
        {
            return Err(invalid());
        }
        Ok(Some(resource))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile_indexed, Registry};
    use moxu_core::input::InputMode;
    use std::num::NonZeroU64;

    #[test]
    fn approved_catalog_routes_and_checks_loaded_shard() {
        let root = std::env::temp_dir().join(format!("moxu-catalog-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let pack = compile_indexed(
            "pinyin\tming2\t\u{20001}\t0\n".as_bytes(),
            "1",
            "original-fixture",
            "MIT",
        )
        .unwrap();
        let manifest = pack.manifest.encode();
        let manifest_hash = sha256(manifest.as_bytes()).unwrap();
        let dir = root.join("pinyin-0000");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("manifest.mxr"), &manifest).unwrap();
        std::fs::write(dir.join("lexicon.mxd"), &pack.rows).unwrap();
        std::fs::write(dir.join("lexicon.mxf"), &pack.index).unwrap();
        let text = format!(
            "MXU1\nsource_sha256={}\nshards=1\npinyin-0000\tpinyin\tming2\tming2\t1\t{}\n",
            hex(&[7; 32]),
            hex(&manifest_hash)
        );
        std::fs::write(root.join("catalog.mxu"), &text).unwrap();
        let approved = sha256(text.as_bytes()).unwrap();
        let catalog = Catalog::load(&root, approved).unwrap();
        assert_eq!(catalog.source_hash(), [7; 32]);
        assert!(Catalog::load(&root, [0; 32]).is_err());
        assert!(catalog.route(Mode::Pinyin, "ming3").is_none());
        let resource = catalog
            .load_for_key(&root, Mode::Pinyin, "ming2")
            .unwrap()
            .unwrap();
        let mut registry = Registry::provision(&root.join("registry")).unwrap();
        let engine = resource.activate(&mut registry, &[]).unwrap();
        let set = engine.query(NonZeroU64::new(1).unwrap(), "ming2", InputMode::Pinyin);
        let page = set.page(set.stamp(), 0, 9).unwrap();
        assert_eq!(page.items[0].candidate().surface, "\u{20001}");
        assert_eq!(page.items[0].candidate().surface.encode_utf16().count(), 2);
        for bad in [
            text.replace("pinyin-0000", "../escape"),
            text.replace("\tming2\tming2\t", "\tming3\tming2\t"),
            text.replace("\t1\t", "\t01\t"),
        ] {
            assert!(Catalog::parse(sha256(bad.as_bytes()).unwrap(), bad.as_bytes()).is_err());
        }
        let bad_count = text.replace("\t1\t", "\t2\t");
        let bad =
            Catalog::parse(sha256(bad_count.as_bytes()).unwrap(), bad_count.as_bytes()).unwrap();
        assert!(bad.load_for_key(&root, Mode::Pinyin, "ming2").is_err());
        std::fs::write(dir.join("lexicon.mxf"), b"corrupt").unwrap();
        assert!(catalog.load_for_key(&root, Mode::Pinyin, "ming2").is_err());
        drop(registry);
        std::fs::remove_dir_all(root).unwrap();
    }
}

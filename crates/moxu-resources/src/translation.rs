//! Independently pinned directional dictionaries. Hash verification does
//! not itself establish provenance, licensing or trusted path ownership.
use crate::{invalid, Digest, VerifiedResource};
use moxu_core::translation::Dictionary;
use std::{io, path::Path};

pub struct VerifiedDictionary {
    dictionary: Dictionary,
    pins: [Digest; 2],
}

impl VerifiedDictionary {
    /// Call outside input callbacks. Both resources must verify before
    /// publishing a dictionary. Pin order is always zh-en, en-zh.
    pub fn load(
        zh_en: &Path,
        zh_en_pin: Digest,
        en_zh: &Path,
        en_zh_pin: Digest,
    ) -> io::Result<Self> {
        if zh_en_pin == en_zh_pin {
            return Err(invalid());
        }
        let forward = VerifiedResource::load_dir(zh_en, zh_en_pin)?;
        let reverse = VerifiedResource::load_dir(en_zh, en_zh_pin)?;
        Self::from_verified(&forward, &reverse)
    }

    pub fn from_verified(
        zh_en: &VerifiedResource,
        en_zh: &VerifiedResource,
    ) -> io::Result<Self> {
        if zh_en.manifest_hash == en_zh.manifest_hash {
            return Err(invalid());
        }
        let dictionary = Dictionary::new(zh_en.lexicon.clone(), en_zh.lexicon.clone())
            .map_err(|_| invalid())?;
        Ok(Self {
            dictionary,
            pins: [zh_en.manifest_hash, en_zh.manifest_hash],
        })
    }

    pub fn dictionary(&self) -> &Dictionary {
        &self.dictionary
    }

    /// Immutable ordered resource identity for a future translation worker.
    /// These hashes are not candidate IDs or learning generations.
    pub fn pins(&self) -> [Digest; 2] {
        self.pins
    }
}

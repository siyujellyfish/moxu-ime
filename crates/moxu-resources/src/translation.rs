//! Independently pinned directional dictionaries. Hash verification does
//! not itself establish provenance, licensing or trusted path ownership.
use crate::{invalid, Digest, VerifiedResource};
use moxu_core::translation::{Dictionary, DictionaryQuery, Direction, InvalidQuery, MAX_RESULTS};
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

    pub fn from_verified(zh_en: &VerifiedResource, en_zh: &VerifiedResource) -> io::Result<Self> {
        if zh_en.manifest_hash == en_zh.manifest_hash {
            return Err(invalid());
        }
        let dictionary =
            Dictionary::new(zh_en.lexicon.clone(), en_zh.lexicon.clone()).map_err(|_| invalid())?;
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

/// Reserve room for metadata in a future bounded response. Lexicon
/// surfaces are at most 256 UTF-8 bytes; 15 rows carry at most 3840 text
/// bytes. This is a local typed response, not a wire encoding contract.
pub const MAX_SERVICE_PAGE: usize = 15;

/// A display suggestion, not a learning identity or an edit instruction.
/// Deliberately no Debug implementation for result text.
pub struct DictionaryCandidate {
    pub index: usize,
    pub surface: String,
    pub score: u32,
}

pub struct CandidatePage {
    pub pins: [Digest; 2],
    pub direction: Direction,
    pub offset: usize,
    pub total: usize,
    pub next_offset: Option<usize>,
    pub rows: Vec<DictionaryCandidate>,
}

/// Immutable, explicitly loaded dictionary-only service. The owning
/// broker must check its own live policy before query and publication.
/// A dictionary miss never starts a model, invokes learning or edits text.
pub struct DictionaryService {
    dictionary: VerifiedDictionary,
}

impl DictionaryService {
    pub fn new(dictionary: VerifiedDictionary) -> Self {
        Self { dictionary }
    }

    pub fn begin(
        &self,
        direction: Direction,
        text: &str,
    ) -> Result<CandidateQuery<'_>, InvalidQuery> {
        Ok(CandidateQuery {
            cursor: self.dictionary.dictionary().query(direction, text)?,
            pins: self.dictionary.pins(),
            direction,
            offset: 0,
        })
    }
}

/// Local, non-cloneable query owner. Holds the verified resource alive
/// through every sequential page. Dropping it discards the continuation.
pub struct CandidateQuery<'a> {
    cursor: DictionaryQuery<'a>,
    pins: [Digest; 2],
    direction: Direction,
    offset: usize,
}

impl CandidateQuery<'_> {
    /// Accept the existing 1..=16 request limit but return at most 15
    /// candidates. The continuation includes every remaining result.
    pub fn next_page(&mut self, limit: usize) -> Result<Option<CandidatePage>, InvalidQuery> {
        if !(1..=MAX_RESULTS).contains(&limit) {
            return Err(InvalidQuery);
        }
        let Some(page) = self.cursor.next_page(limit.min(MAX_SERVICE_PAGE))? else {
            return Ok(None);
        };
        let offset = self.offset;
        let rows = page
            .entries
            .into_iter()
            .enumerate()
            .map(|(i, entry)| DictionaryCandidate {
                index: offset + i,
                surface: entry.surface.clone(),
                score: entry.score,
            })
            .collect();
        self.offset = page.next_offset.unwrap_or(page.total);
        Ok(Some(CandidatePage {
            pins: self.pins,
            direction: self.direction,
            offset,
            total: page.total,
            next_offset: page.next_offset,
            rows,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile, sha256};

    fn verified(source: &str, name: &str) -> VerifiedResource {
        let (manifest, bytes) = compile(source.as_bytes(), "1", name, "MIT").unwrap();
        let encoded = manifest.encode();
        let pin = sha256(encoded.as_bytes()).unwrap();
        VerifiedResource::verify(pin, encoded.as_bytes(), bytes).unwrap()
    }

    #[test]
    fn service_bounds_long_candidates_and_preserves_every_index() {
        let mut source = String::new();
        for i in 0..17 {
            let surface = format!("{}{:02}", "詞".repeat(84), i);
            source.push_str(&format!("translation\tword\t{surface}\t{}\n", 100 - i));
        }
        let forward = verified("translation\t詞\tword\t100", "zh-en");
        let reverse = verified(&source, "en-zh");
        let dictionary = VerifiedDictionary::from_verified(&forward, &reverse).unwrap();
        let pins = dictionary.pins();
        let service = DictionaryService::new(dictionary);
        let mut query = service.begin(Direction::EnZh, " WORD ").unwrap();
        assert!(query.next_page(0).is_err());
        let first = query.next_page(16).unwrap().unwrap();
        assert_eq!(first.pins, pins);
        assert_eq!(first.direction, Direction::EnZh);
        assert_eq!(first.offset, 0);
        assert_eq!(first.total, 17);
        assert_eq!(first.rows.len(), MAX_SERVICE_PAGE);
        assert_eq!(first.next_offset, Some(15));
        assert!(
            first
                .rows
                .iter()
                .map(|row| row.surface.len())
                .sum::<usize>()
                <= 3840
        );
        for (i, row) in first.rows.iter().enumerate() {
            assert_eq!(row.index, i);
            assert_eq!(row.score, 100 - i as u32);
            assert!(row.surface.ends_with(&format!("{i:02}")));
        }
        assert!(query.next_page(17).is_err());
        let last = query.next_page(16).unwrap().unwrap();
        assert_eq!(last.pins, pins);
        assert_eq!(last.offset, 15);
        assert_eq!(last.rows.len(), 2);
        assert_eq!(last.rows[0].index, 15);
        assert_eq!(last.rows[1].index, 16);
        assert!(last.next_offset.is_none());
        assert!(query.next_page(16).unwrap().is_none());

        let mut miss = service.begin(Direction::ZhEn, "word").unwrap();
        let page = miss.next_page(1).unwrap().unwrap();
        assert_eq!(page.total, 0);
        assert!(page.rows.is_empty() && page.next_offset.is_none());
        assert!(miss.next_page(1).unwrap().is_none());
        assert!(service.begin(Direction::EnZh, "word\n").is_err());
    }
}

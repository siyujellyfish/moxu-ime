//! Exact, offline bilingual dictionary. No inference, network or learning.
//! Separate directional resources: a reverse translation is not inferred
//! from a forward entry. Caller must independently approve each resource.
use crate::lexicon::{Entry, InvalidResource, Lexicon, Mode, Page};
use std::sync::Arc;

pub const MAX_QUERY_BYTES: usize = 256;
pub const MAX_RESULTS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ZhEn,
    EnZh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidQuery;

impl std::fmt::Display for InvalidQuery {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid translation query")
    }
}

impl std::error::Error for InvalidQuery {}

fn normalize(direction: Direction, text: &str) -> Result<String, InvalidQuery> {
    if text.len() > MAX_QUERY_BYTES
        || text
            .chars()
            .any(|c| c.is_control() || (c.is_whitespace() && c != ' '))
    {
        return Err(InvalidQuery);
    }
    let mut key = text
        .split(' ')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if key.is_empty() {
        return Err(InvalidQuery);
    }
    // ASCII English case folding only. Preserve UTF-8 Chinese text and
    // punctuation; no implicit simplified/traditional or Unicode conversion.
    if direction == Direction::EnZh {
        key.make_ascii_lowercase();
    }
    Ok(key)
}

pub struct Dictionary {
    zh_en: Arc<Lexicon>,
    en_zh: Arc<Lexicon>,
}

impl Dictionary {
    /// Called at worker startup, never in a TSF key callback. Reject mixed
    /// resource modes, empty dictionaries and noncanonical source keys.
    /// Direction is explicit; this validates structure, not semantic quality
    /// or corpus licensing.
    pub fn new(zh_en: Arc<Lexicon>, en_zh: Arc<Lexicon>) -> Result<Self, InvalidResource> {
        for (direction, lexicon) in [(Direction::ZhEn, &zh_en), (Direction::EnZh, &en_zh)] {
            if lexicon.entries().next().is_none() {
                return Err(InvalidResource);
            }
            for row in lexicon.entries() {
                if row.mode != Mode::Translation
                    || normalize(direction, &row.key).as_deref() != Ok(row.key.as_str())
                {
                    return Err(InvalidResource);
                }
            }
        }
        Ok(Self { zh_en, en_zh })
    }

    /// Exact ranked results from one directional FST, bounded to 16.
    /// An empty result is a genuine miss, not an invalid query or a
    /// synthesized translation. Results borrow the immutable resource.
    pub fn lookup(
        &self,
        direction: Direction,
        text: &str,
        limit: usize,
    ) -> Result<Vec<&Entry>, InvalidQuery> {
        Ok(self.lookup_page(direction, text, 0, limit)?.entries)
    }

    /// Stable exact-key pages from the same immutable directional resource.
    /// A zero total is a dictionary miss; an empty page with a nonzero
    /// total is an exhausted offset. Each page is bounded to MAX_RESULTS.
    /// Consumers must retain the same direction, normalized query and
    /// dictionary resource identity across pages. No inference fallback.
    pub fn lookup_page(
        &self,
        direction: Direction,
        text: &str,
        offset: usize,
        limit: usize,
    ) -> Result<Page<'_>, InvalidQuery> {
        if !(1..=MAX_RESULTS).contains(&limit) {
            return Err(InvalidQuery);
        }
        let key = normalize(direction, text)?;
        let lexicon = match direction {
            Direction::ZhEn => &self.zh_en,
            Direction::EnZh => &self.en_zh,
        };
        Ok(lexicon.lookup_page(Mode::Translation, &key, offset, limit))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_pages_preserve_order_and_distinguish_miss_from_exhaustion() {
        let mut source = String::new();
        for i in 0..35 {
            source.push_str(&format!("translation\tword\t詞{i:02}\t{}\n", 100 - i));
        }
        let forward = Arc::new(Lexicon::from_tsv("translation\t詞\tword\t100").unwrap());
        let reverse = Arc::new(Lexicon::from_tsv(&source).unwrap());
        let dictionary = Dictionary::new(forward, reverse).unwrap();
        let first = dictionary
            .lookup_page(Direction::EnZh, " WORD ", 0, 16)
            .unwrap();
        assert_eq!(first.total, 35);
        assert_eq!(first.next_offset, Some(16));
        assert_eq!(
            first.entries,
            dictionary.lookup(Direction::EnZh, "word", 16).unwrap()
        );
        let mut entries = first.entries;
        let mut next = first.next_offset;
        while let Some(offset) = next {
            let page = dictionary
                .lookup_page(Direction::EnZh, "word", offset, 16)
                .unwrap();
            assert_eq!(page.total, 35);
            assert!(page.entries.len() <= MAX_RESULTS);
            entries.extend(page.entries);
            next = page.next_offset;
        }
        assert_eq!(entries.len(), 35);
        for (i, row) in entries.iter().enumerate() {
            assert_eq!(row.surface, format!("詞{i:02}"));
        }
        let end = dictionary
            .lookup_page(Direction::EnZh, "word", usize::MAX, 16)
            .unwrap();
        assert_eq!(end.total, 35);
        assert!(end.entries.is_empty() && end.next_offset.is_none());
        let miss = dictionary
            .lookup_page(Direction::ZhEn, "word", 0, 16)
            .unwrap();
        assert_eq!(miss.total, 0);
        assert!(miss.entries.is_empty() && miss.next_offset.is_none());
        for limit in [0, 17, usize::MAX] {
            assert!(dictionary
                .lookup_page(Direction::EnZh, "word", 0, limit)
                .is_err());
        }
        assert!(dictionary
            .lookup_page(Direction::EnZh, "word\n", 0, 16)
            .is_err());
    }
}

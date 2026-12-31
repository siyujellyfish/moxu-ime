//! Exact, offline bilingual dictionary. No inference, network or learning.
//! Separate directional resources: a reverse translation is not inferred
//! from a forward entry. Caller must independently approve each resource.
use crate::lexicon::{Entry, InvalidResource, Lexicon, Mode};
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
    pub fn new(
        zh_en: Arc<Lexicon>,
        en_zh: Arc<Lexicon>,
    ) -> Result<Self, InvalidResource> {
        for (direction, lexicon) in [
            (Direction::ZhEn, &zh_en),
            (Direction::EnZh, &en_zh),
        ] {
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
        if !(1..=MAX_RESULTS).contains(&limit) {
            return Err(InvalidQuery);
        }
        let key = normalize(direction, text)?;
        let lexicon = match direction {
            Direction::ZhEn => &self.zh_en,
            Direction::EnZh => &self.en_zh,
        };
        Ok(lexicon.lookup(Mode::Translation, &key, limit))
    }
}

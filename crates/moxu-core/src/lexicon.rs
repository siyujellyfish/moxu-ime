//! Bounded deterministic dictionary compiler and minimal FST index.
//! MXD1 remains the canonical row format; MXF1 stores the validated FST index.
use crate::fst::{Cursor, Index};
use std::collections::BTreeSet;

pub use crate::fst::IndexStats;

const MAGIC: &[u8; 4] = b"MXD1";
pub const MAX_RESOURCE_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_INDEX_BYTES: usize = 16 * 1024 * 1024;
const MAX_ROWS: usize = 100_000;
const MAX_NODES: usize = 250_000;
const MAX_KEY: usize = 256;
const MAX_SURFACE: usize = 256;
const MAX_SCORE: u32 = 1_000_000;
const MAX_RESULTS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Mode {
    Zhuyin = 1,
    Pinyin = 2,
    Translation = 3,
    Symbol = 4,
}

impl Mode {
    fn from_byte(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Zhuyin),
            2 => Some(Self::Pinyin),
            3 => Some(Self::Translation),
            4 => Some(Self::Symbol),
            _ => None,
        }
    }

    fn from_label(value: &str) -> Option<Self> {
        match value {
            "zhuyin" => Some(Self::Zhuyin),
            "pinyin" => Some(Self::Pinyin),
            "translation" => Some(Self::Translation),
            "symbol" => Some(Self::Symbol),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Entry {
    pub mode: Mode,
    pub key: String,
    pub surface: String,
    pub score: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidResource;

impl std::fmt::Display for InvalidResource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid or oversized MoXu dictionary")
    }
}
impl std::error::Error for InvalidResource {}

type Result<T> = std::result::Result<T, InvalidResource>;

pub struct Lexicon {
    entries: Vec<Entry>,
    index: Index,
}

impl Lexicon {
    fn validate_rows(entries: &[Entry]) -> Result<()> {
        if entries.len() > MAX_ROWS {
            return Err(InvalidResource);
        }
        let mut seen = BTreeSet::new();
        let mut bytes = 8usize;
        for entry in entries {
            if entry.key.is_empty()
                || entry.key.len() > MAX_KEY
                || entry.surface.is_empty()
                || entry.surface.len() > MAX_SURFACE
                || entry.score > MAX_SCORE
                || entry.key.chars().any(char::is_control)
                || entry.surface.chars().any(char::is_control)
                || !seen.insert((entry.mode, &entry.key, &entry.surface))
            {
                return Err(InvalidResource);
            }
            bytes += 9 + entry.key.len() + entry.surface.len();
            if bytes > MAX_RESOURCE_BYTES {
                return Err(InvalidResource);
            }
        }
        Ok(())
    }

    fn new(mut entries: Vec<Entry>) -> Result<Self> {
        entries.sort();
        Self::validate_rows(&entries)?;
        // One extra unified root relative to the old per-mode trie limit.
        let index = Index::build(&entries, MAX_NODES + 1)?;
        Ok(Self { entries, index })
    }

    /// Structural index counts, not heap or working-set measurements.
    pub fn index_stats(&self) -> IndexStats {
        self.index.stats()
    }

    pub fn from_tsv(tsv: &str) -> Result<Self> {
        if tsv.len() > MAX_RESOURCE_BYTES {
            return Err(InvalidResource);
        }
        let mut entries = Vec::new();
        for line in tsv.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if entries.len() == MAX_ROWS {
                return Err(InvalidResource);
            }
            let mut fields = line.split('\t');
            let mode =
                Mode::from_label(fields.next().ok_or(InvalidResource)?).ok_or(InvalidResource)?;
            let key = fields.next().ok_or(InvalidResource)?.to_owned();
            let surface = fields.next().ok_or(InvalidResource)?.to_owned();
            let score = fields
                .next()
                .ok_or(InvalidResource)?
                .parse()
                .map_err(|_| InvalidResource)?;
            if fields.next().is_some() {
                return Err(InvalidResource);
            }
            entries.push(Entry {
                mode,
                key,
                surface,
                score,
            });
        }
        Self::new(entries)
    }

    /// Stable little-endian format: magic, count, mode, key length,
    /// surface length, score, then UTF-8 key/surface for each sorted row.
    pub fn to_binary(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        for e in &self.entries {
            out.push(e.mode as u8);
            out.extend_from_slice(&(e.key.len() as u16).to_le_bytes());
            out.extend_from_slice(&(e.surface.len() as u16).to_le_bytes());
            out.extend_from_slice(&e.score.to_le_bytes());
            out.extend_from_slice(e.key.as_bytes());
            out.extend_from_slice(e.surface.as_bytes());
        }
        out
    }

    pub fn from_binary(bytes: &[u8]) -> Result<Self> {
        Self::new(Self::decode_rows(bytes)?)
    }

    pub fn index_binary(&self) -> Vec<u8> {
        self.index.encode()
    }

    /// Load canonical rows and a precompiled index, without building a trie.
    pub fn from_indexed_binary(rows: &[u8], index: &[u8]) -> Result<Self> {
        if index.len() > MAX_INDEX_BYTES {
            return Err(InvalidResource);
        }
        Self::from_indexed_binary_owned(rows, index.to_vec())
    }

    /// Consume private, verified MXF1 bytes without duplicating the image.
    /// Structural validation is identical to the borrowed entrypoint.
    pub fn from_indexed_binary_owned(rows: &[u8], index: Vec<u8>) -> Result<Self> {
        if index.len() > MAX_INDEX_BYTES {
            return Err(InvalidResource);
        }
        let entries = Self::decode_rows(rows)?;
        Self::validate_rows(&entries)?;
        let index = Index::decode_owned(index, &entries, MAX_NODES + 1)?;
        Ok(Self { entries, index })
    }

    fn decode_rows(mut bytes: &[u8]) -> Result<Vec<Entry>> {
        fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8]> {
            if n > bytes.len() {
                return Err(InvalidResource);
            }
            let (value, rest) = bytes.split_at(n);
            *bytes = rest;
            Ok(value)
        }
        fn u16_le(bytes: &mut &[u8]) -> Result<usize> {
            Ok(
                u16::from_le_bytes(take(bytes, 2)?.try_into().map_err(|_| InvalidResource)?)
                    as usize,
            )
        }
        fn u32_le(bytes: &mut &[u8]) -> Result<u32> {
            Ok(u32::from_le_bytes(
                take(bytes, 4)?.try_into().map_err(|_| InvalidResource)?,
            ))
        }
        fn text(bytes: &mut &[u8], n: usize) -> Result<String> {
            std::str::from_utf8(take(bytes, n)?)
                .map(str::to_owned)
                .map_err(|_| InvalidResource)
        }
        if bytes.len() > MAX_RESOURCE_BYTES || take(&mut bytes, 4)? != MAGIC {
            return Err(InvalidResource);
        }
        let count = u32_le(&mut bytes)? as usize;
        if count > MAX_ROWS || count > bytes.len() / 9 {
            return Err(InvalidResource);
        }
        let mut entries = Vec::new();
        for _ in 0..count {
            let mode = Mode::from_byte(take(&mut bytes, 1)?[0]).ok_or(InvalidResource)?;
            let key_len = u16_le(&mut bytes)?;
            let surface_len = u16_le(&mut bytes)?;
            let score = u32_le(&mut bytes)?;
            if key_len == 0 || key_len > MAX_KEY || surface_len == 0 || surface_len > MAX_SURFACE {
                return Err(InvalidResource);
            }
            let key = text(&mut bytes, key_len)?;
            let surface = text(&mut bytes, surface_len)?;
            let entry = Entry {
                mode,
                key,
                surface,
                score,
            };
            if entries.last().is_some_and(|last| last >= &entry) {
                return Err(InvalidResource);
            }
            entries.push(entry);
        }
        if !bytes.is_empty() {
            return Err(InvalidResource);
        }
        Ok(entries)
    }

    /// Iterate validated rows for offline index construction, not a keystroke scan.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    /// One-based row identity for this exact immutable dictionary only.
    /// A resource generation must change whenever canonical rows change.
    pub fn entry_id(&self, entry: &Entry) -> Option<u32> {
        self.entries
            .binary_search(entry)
            .ok()
            .and_then(|index| u32::try_from(index + 1).ok())
    }

    fn node_for(&self, mode: Mode, key: &str) -> Option<Cursor> {
        if key.len() > MAX_KEY {
            return None;
        }
        self.index.find(mode, key)
    }

    pub fn lookup(&self, mode: Mode, key: &str, limit: usize) -> Vec<&Entry> {
        let Some(node) = self.node_for(mode, key) else {
            return Vec::new();
        };
        self.index
            .exact(node)
            .take(limit.min(MAX_RESULTS))
            .map(|id| &self.entries[id])
            .collect()
    }

    /// Exact-key page in stable score/surface order. The immutable lexicon must
    /// remain the same across pages; adapters must invalidate on resource change.
    /// No offset arithmetic overflow, and each response is bounded to 64 entries.
    pub fn lookup_page(&self, mode: Mode, key: &str, offset: usize, limit: usize) -> Page<'_> {
        let Some(node) = self.node_for(mode, key) else {
            return Page {
                total: 0,
                next_offset: None,
                entries: Vec::new(),
            };
        };
        let ids = self.index.exact(node);
        let total = ids.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit.min(MAX_RESULTS)).min(total);
        Page {
            total,
            next_offset: (end > start && end < total).then_some(end),
            entries: ids
                .skip(start)
                .take(end - start)
                .map(|id| &self.entries[id])
                .collect(),
        }
    }

    pub fn prefix(&self, mode: Mode, key: &str, limit: usize) -> Vec<&Entry> {
        if key.is_empty() || limit == 0 {
            return Vec::new();
        }
        let Some(root) = self.node_for(mode, key) else {
            return Vec::new();
        };
        self.rank(self.index.prefix(root), limit)
    }

    fn rank(&self, ids: impl IntoIterator<Item = usize>, limit: usize) -> Vec<&Entry> {
        let mut out: Vec<_> = ids.into_iter().map(|id| &self.entries[id]).collect();
        out.sort_unstable_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.surface.cmp(&b.surface))
                .then_with(|| a.key.cmp(&b.key))
        });
        out.truncate(limit.min(MAX_RESULTS));
        out
    }

    /// Best complete path in a byte-indexed DAG; exact per-mode trie edges.
    /// Synthetic additive scores; tie-break fewer words then lexical text.
    /// No language-model context or unknown-word replacement.
    pub fn best_path(&self, mode: Mode, raw: &str) -> Option<Path> {
        if !matches!(mode, Mode::Zhuyin | Mode::Pinyin)
            || raw.is_empty()
            || raw.len() > MAX_KEY
            || !raw.is_ascii()
        {
            return None;
        }
        let root = self.index.mode(mode)?;
        let n = raw.len();
        let mut dp: Vec<Option<Path>> = vec![None; n + 1];
        dp[n] = Some(Path {
            text: String::new(),
            score: 0,
            words: 0,
        });
        for start in (0..n).rev() {
            let mut node = root;
            for (offset, byte) in raw.as_bytes()[start..].iter().enumerate() {
                let Some(next) = self.index.step(node, *byte) else {
                    break;
                };
                node = next;
                let end = start + offset + 1;
                let Some(tail) = dp[end].as_ref() else {
                    continue;
                };
                let mut best = dp[start].clone();
                for id in self.index.exact(node) {
                    let e = &self.entries[id];
                    let candidate = Path {
                        text: format!("{}{}", e.surface, tail.text),
                        score: u64::from(e.score) + tail.score,
                        words: 1 + tail.words,
                    };
                    if best.as_ref().is_none_or(|old| candidate.better_than(old)) {
                        best = Some(candidate);
                    }
                }
                dp[start] = best;
            }
        }
        dp[0].take()
    }
}

#[derive(Debug)]
pub struct Page<'a> {
    pub total: usize,
    pub next_offset: Option<usize>,
    pub entries: Vec<&'a Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    pub text: String,
    pub score: u64,
    pub words: usize,
}

impl Path {
    fn better_than(&self, other: &Self) -> bool {
        self.score > other.score
            || (self.score == other.score
                && (self.words < other.words
                    || (self.words == other.words && self.text < other.text)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FIXTURE: &str = include_str!("../../../resources/fixtures/lexicon.tsv");

    #[test]
    fn precompiled_index_roundtrip_and_rejection() {
        let d = Lexicon::from_tsv(FIXTURE).unwrap();
        let rows = d.to_binary();
        let index = d.index_binary();
        let loaded = Lexicon::from_indexed_binary(&rows, &index).unwrap();
        assert_eq!(loaded.index_binary(), index);
        assert_eq!(loaded.to_binary(), rows);
        assert_eq!(loaded.index_stats(), d.index_stats());
        let owned = Lexicon::from_indexed_binary_owned(&rows, index.clone()).unwrap();
        assert_eq!(owned.index_binary(), index);
        assert_eq!(owned.index_stats(), loaded.index_stats());
        assert_eq!(
            owned.lookup_page(Mode::Pinyin, "ming", 1, 1).entries,
            loaded.lookup_page(Mode::Pinyin, "ming", 1, 1).entries
        );
        assert_eq!(
            loaded.lookup(Mode::Pinyin, "ming", 64),
            d.lookup(Mode::Pinyin, "ming", 64)
        );
        assert_eq!(
            loaded.prefix(Mode::Pinyin, "m", 64),
            d.prefix(Mode::Pinyin, "m", 64)
        );
        for n in 0..index.len() {
            assert!(Lexicon::from_indexed_binary(&rows, &index[..n]).is_err());
        }
        let mut bad = index.clone();
        bad[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Lexicon::from_indexed_binary(&rows, &bad).is_err());
        let mut bad = index.clone();
        let end = bad.len();
        bad[end - 4..].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Lexicon::from_indexed_binary(&rows, &bad).is_err());
        let other = Lexicon::from_tsv("pinyin\tother\t甲\t1").unwrap();
        assert!(Lexicon::from_indexed_binary(&other.to_binary(), &index).is_err());
        let empty = Lexicon::from_tsv("").unwrap();
        assert!(Lexicon::from_indexed_binary(&empty.to_binary(), &empty.index_binary()).is_ok());
    }

    #[test]
    fn minimized_suffixes_preserve_mode_prefix_and_posting_identity() {
        let d = Lexicon::from_tsv(
            "pinyin\tab\t乙\t2\npinyin\tab\t甲\t3\npinyin\tcb\t丙\t4\npinyin\ta\t丁\t1\npinyin\tcd\t戊\t2\nzhuyin\tab\t己\t7\nsymbol\t星星\t🌟\t5",
        ).unwrap();
        let stats = d.index_stats();
        assert!(stats.states < stats.trie_nodes);
        assert_eq!(stats.groups, 6);
        assert_eq!(stats.postings, 7);
        for mode in [Mode::Zhuyin, Mode::Pinyin, Mode::Translation, Mode::Symbol] {
            for key in ["a", "ab", "c", "cb", "cd", "x", "星", "星星"] {
                let mut expected: Vec<_> = d
                    .entries()
                    .filter(|e| e.mode == mode && e.key.starts_with(key))
                    .collect();
                expected.sort_unstable_by(|a, b| {
                    b.score
                        .cmp(&a.score)
                        .then_with(|| a.surface.cmp(&b.surface))
                        .then_with(|| a.key.cmp(&b.key))
                });
                assert_eq!(d.prefix(mode, key, 64), expected);
                expected.retain(|e| e.key == key);
                assert_eq!(d.lookup(mode, key, 64), expected);
                assert_eq!(d.lookup_page(mode, key, 0, 64).entries, expected);
            }
        }
        assert_eq!(d.best_path(Mode::Pinyin, "abcb").unwrap().text, "甲丙");
        let rebuilt = Lexicon::from_binary(&d.to_binary()).unwrap();
        assert_eq!(rebuilt.index_stats(), stats);
        assert_eq!(
            rebuilt.entry_id(rebuilt.lookup(Mode::Pinyin, "cb", 1)[0]),
            d.entry_id(d.lookup(Mode::Pinyin, "cb", 1)[0])
        );
        let empty = Lexicon::from_tsv("").unwrap();
        assert_eq!(empty.index_stats().groups, 0);
        assert!(empty.lookup(Mode::Pinyin, "a", 1).is_empty());
    }

    #[test]
    fn all_ranked_homophones_are_pageable() {
        let mut tsv = String::new();
        for i in 0..804u32 {
            tsv.push_str(&format!(
                "pinyin\tming\t{}\t{}\n",
                char::from_u32(0x4e00 + i).unwrap(),
                i % 7
            ));
        }
        let d = Lexicon::from_tsv(&tsv).unwrap();
        let mut offset = 0;
        let mut all = Vec::new();
        loop {
            let page = d.lookup_page(Mode::Pinyin, "ming", offset, 16);
            assert_eq!(page.total, 804);
            assert!(page.entries.len() <= 16);
            all.extend(page.entries);
            match page.next_offset {
                Some(next) => offset = next,
                None => break,
            }
        }
        assert_eq!(all.len(), 804);
        assert_eq!(
            all.iter()
                .map(|e| &e.surface)
                .collect::<BTreeSet<_>>()
                .len(),
            804
        );
        assert!(all.windows(2).all(|w| w[0].score > w[1].score
            || (w[0].score == w[1].score && w[0].surface < w[1].surface)));
        assert_eq!(d.lookup(Mode::Pinyin, "ming", 64), all[..64]);
        let rebuilt = Lexicon::from_binary(&d.to_binary()).unwrap();
        assert_eq!(
            rebuilt.lookup_page(Mode::Pinyin, "ming", 800, 16).entries,
            all[800..]
        );
        assert!(d
            .lookup_page(Mode::Pinyin, "ming", usize::MAX, usize::MAX)
            .entries
            .is_empty());
        assert_eq!(
            d.lookup_page(Mode::Pinyin, "ming", 0, usize::MAX)
                .entries
                .len(),
            64
        );
        assert!(d
            .lookup_page(Mode::Pinyin, "ming", 0, 0)
            .next_offset
            .is_none());
        assert_eq!(d.lookup_page(Mode::Zhuyin, "ming", 0, 16).total, 0);
    }

    #[test]
    fn requested_modes_and_ranking() {
        let d = Lexicon::from_tsv(FIXTURE).unwrap();
        assert_eq!(d.lookup(Mode::Zhuyin, "au/", 1)[0].surface, "命");
        assert_eq!(d.lookup(Mode::Pinyin, "ming", 2)[0].surface, "命");
        assert_eq!(d.lookup(Mode::Pinyin, "ming", 2)[1].surface, "名");
        assert_eq!(d.prefix(Mode::Pinyin, "mi", 1)[0].surface, "命");
        assert_eq!(d.lookup(Mode::Translation, "測試", 1)[0].surface, "test");
        assert_eq!(d.lookup(Mode::Symbol, "讚", 1)[0].surface, "👍");
        assert_eq!(d.lookup(Mode::Symbol, "星星", 1)[0].surface, "★☆");
        assert!(d.lookup(Mode::Zhuyin, "ming", 1).is_empty());
        assert!(d.lookup(Mode::Pinyin, "ming", 0).is_empty());

        // Separate directional resources, never automatically invert rows.
        use crate::translation::{Dictionary, Direction};
        use std::sync::Arc;
        let forward = Arc::new(
            Lexicon::from_tsv("translation\t測試\ttest\t100\ntranslation\t測試\ttrial\t10")
                .unwrap(),
        );
        let reverse = Arc::new(
            Lexicon::from_tsv("translation\ttest\t測試\t100\ntranslation\tgood morning\t早安\t90")
                .unwrap(),
        );
        let dictionary = Dictionary::new(forward.clone(), reverse.clone()).unwrap();
        assert_eq!(
            dictionary.lookup(Direction::ZhEn, " 測試 ", 2).unwrap()[0].surface,
            "test"
        );
        assert_eq!(
            dictionary
                .lookup(Direction::EnZh, "  GOOD   MORNING ", 1)
                .unwrap()[0]
                .surface,
            "早安"
        );
        assert_eq!(
            dictionary.lookup(Direction::EnZh, "TEST", 1).unwrap()[0].surface,
            "測試"
        );
        assert!(dictionary
            .lookup(Direction::EnZh, "trial", 1)
            .unwrap()
            .is_empty());
        assert!(dictionary
            .lookup(Direction::ZhEn, "测试", 1)
            .unwrap()
            .is_empty());
        for invalid in ["", " ", "test\n", "test\t", "test\u{3000}"] {
            assert!(dictionary.lookup(Direction::EnZh, invalid, 1).is_err());
        }
        assert!(dictionary
            .lookup(Direction::EnZh, &"x".repeat(257), 1)
            .is_err());
        assert!(dictionary.lookup(Direction::EnZh, "test", 0).is_err());
        assert!(dictionary.lookup(Direction::EnZh, "test", 17).is_err());
        assert!(Dictionary::new(Arc::new(d), reverse.clone()).is_err());
        assert!(Dictionary::new(
            forward.clone(),
            Arc::new(Lexicon::from_tsv("translation\tTEST\t測試\t1").unwrap())
        )
        .is_err());
        assert!(Dictionary::new(forward, Arc::new(Lexicon::from_tsv("").unwrap())).is_err());
    }

    #[test]
    fn deterministic_binary_and_rejection() {
        let d = Lexicon::from_tsv(FIXTURE).unwrap();
        let bytes = d.to_binary();
        let reversed = FIXTURE.lines().rev().collect::<Vec<_>>().join("\n");
        assert_eq!(Lexicon::from_tsv(&reversed).unwrap().to_binary(), bytes);
        assert_eq!(Lexicon::from_binary(&bytes).unwrap().to_binary(), bytes);
        for n in 0..bytes.len() {
            assert!(Lexicon::from_binary(&bytes[..n]).is_err());
        }
        let mut bad = bytes.clone();
        bad[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Lexicon::from_binary(&bad).is_err());
        let mut bad = bytes;
        bad.push(0);
        assert!(Lexicon::from_binary(&bad).is_err());
        assert!(Lexicon::from_tsv("pinyin\tx\t甲\t1\npinyin\tx\t甲\t2").is_err());
        assert!(Lexicon::from_tsv("pinyin\tx\t甲\t1000001").is_err());
    }

    #[test]
    fn dag_considers_multiword_alternatives() {
        let sample = "pinyin\ttian\t天\t20\npinyin\tyu\t語\t15\npinyin\tyu\t雨\t10\n\
                      pinyin\tlu\t錄\t15\npinyin\thua\t滑\t20\npinyin\tyulu\t雨路\t40\n\
                      pinyin\tyuluhua\t語錄滑\t30";
        let d = Lexicon::from_tsv(sample).unwrap();
        let best = d.best_path(Mode::Pinyin, "tianyuluhua").unwrap();
        assert_eq!(best.text, "天雨路滑");
        assert_eq!(best.score, 80);
        assert!(d.best_path(Mode::Pinyin, "tianyuluhua!").is_none());
        assert!(d.best_path(Mode::Zhuyin, "tianyuluhua").is_none());
    }

    #[test]
    fn ties_are_stable() {
        let d = Lexicon::from_tsv("pinyin\tx\t乙\t1\npinyin\tx\t甲\t1\npinyin\txx\t丙\t2").unwrap();
        assert_eq!(d.best_path(Mode::Pinyin, "xx").unwrap().text, "丙");
        assert_eq!(d.lookup(Mode::Pinyin, "x", 2)[0].surface, "乙");
    }
}

//! Bounded deterministic dictionary compiler and byte-trie feasibility prototype.
//! Not the final mmap/FST format or statistical language model.
use std::collections::{BTreeMap, BTreeSet};

const MAGIC: &[u8; 4] = b"MXD1";
pub const MAX_RESOURCE_BYTES: usize = 32 * 1024 * 1024;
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

#[derive(Default)]
struct Node {
    edges: BTreeMap<u8, usize>,
    entries: Vec<usize>,
}

pub struct Lexicon {
    entries: Vec<Entry>,
    nodes: Vec<Node>,
    roots: BTreeMap<Mode, usize>,
}

impl Lexicon {
    fn new(mut entries: Vec<Entry>) -> Result<Self> {
        if entries.len() > MAX_ROWS {
            return Err(InvalidResource);
        }
        entries.sort();
        let mut seen = BTreeSet::new();
        let mut bytes = 8usize;
        for entry in &entries {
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
        let mut nodes: Vec<Node> = Vec::new();
        let mut roots = BTreeMap::new();
        for (idx, entry) in entries.iter().enumerate() {
            let mut node = *roots.entry(entry.mode).or_insert_with(|| {
                nodes.push(Node::default());
                nodes.len() - 1
            });
            for &byte in entry.key.as_bytes() {
                if let Some(&next) = nodes[node].edges.get(&byte) {
                    node = next;
                } else {
                    if nodes.len() >= MAX_NODES {
                        return Err(InvalidResource);
                    }
                    let next = nodes.len();
                    nodes.push(Node::default());
                    nodes[node].edges.insert(byte, next);
                    node = next;
                }
            }
            nodes[node].entries.push(idx);
        }
        // Rank exact-key groups once, at load time; paging then only slices IDs.
        for node in &mut nodes {
            node.entries.sort_unstable_by(|&a, &b| {
                entries[b]
                    .score
                    .cmp(&entries[a].score)
                    .then_with(|| entries[a].surface.cmp(&entries[b].surface))
            });
        }
        Ok(Self {
            entries,
            nodes,
            roots,
        })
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

    pub fn from_binary(mut bytes: &[u8]) -> Result<Self> {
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
        Self::new(entries)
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

    fn node_for(&self, mode: Mode, key: &str) -> Option<usize> {
        if key.len() > MAX_KEY {
            return None;
        }
        let mut node = *self.roots.get(&mode)?;
        for byte in key.bytes() {
            node = *self.nodes[node].edges.get(&byte)?;
        }
        Some(node)
    }

    pub fn lookup(&self, mode: Mode, key: &str, limit: usize) -> Vec<&Entry> {
        let Some(node) = self.node_for(mode, key) else {
            return Vec::new();
        };
        self.nodes[node]
            .entries
            .iter()
            .take(limit.min(MAX_RESULTS))
            .map(|&id| &self.entries[id])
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
        let ids = &self.nodes[node].entries;
        let total = ids.len();
        let start = offset.min(total);
        let end = start.saturating_add(limit.min(MAX_RESULTS)).min(total);
        Page {
            total,
            next_offset: (end > start && end < total).then_some(end),
            entries: ids[start..end]
                .iter()
                .map(|&id| &self.entries[id])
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
        let mut stack = vec![root];
        let mut ids = Vec::new();
        while let Some(node) = stack.pop() {
            ids.extend(self.nodes[node].entries.iter().copied());
            stack.extend(self.nodes[node].edges.values().copied());
        }
        self.rank(ids, limit)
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
        let root = *self.roots.get(&mode)?;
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
                let Some(&next) = self.nodes[node].edges.get(byte) else {
                    break;
                };
                node = next;
                let end = start + offset + 1;
                let Some(tail) = dp[end].as_ref() else {
                    continue;
                };
                let mut best = dp[start].clone();
                for &id in &self.nodes[node].entries {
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

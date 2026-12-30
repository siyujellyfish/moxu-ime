//! Offline compiler for independently reviewed, presegmented text.
//! Each line is one sentence; tabs separate tokens. Never train on live input.
use crate::{invalid, sha256, Digest};
use moxu_core::language::ContextModel;
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Read},
    os::windows::fs::OpenOptionsExt,
    path::Path,
};

pub const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_MODEL_BYTES: usize = 4 * 1024 * 1024;
const MAX_MODEL_ROWS: usize = 32_768;
const MAX_DISTINCT: usize = 262_144;
const MAX_TOKENS: usize = 2_000_000;
const MAX_SENTENCE: usize = 128;

#[derive(Debug, PartialEq, Eq)]
pub struct Stats {
    pub sentences: usize,
    pub tokens: usize,
    pub distinct: usize,
    pub singleton_excluded: usize,
    pub budget_excluded: usize,
    pub bigrams: usize,
    pub trigrams: usize,
}

fn valid(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 256
        && !word.chars().any(|ch| ch.is_control() || ch.is_whitespace())
}

/// Build a bounded, deterministic integer bonus table, not calibrated
/// log-probabilities. No transition crosses a sentence boundary.
/// Only recurring ngrams are eligible; higher support wins the export budget.
/// Report every omitted row, including those lost to the byte limit.
pub fn compile(source: &str) -> io::Result<(String, Stats)> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(invalid());
    }
    let mut counts: BTreeMap<Vec<&str>, u32> = BTreeMap::new();
    let mut stats = Stats {
        sentences: 0,
        tokens: 0,
        distinct: 0,
        singleton_excluded: 0,
        budget_excluded: 0,
        bigrams: 0,
        trigrams: 0,
    };
    for line in source.lines().filter(|line| !line.is_empty()) {
        let words: Vec<_> = line.split('\t').take(MAX_SENTENCE + 1).collect();
        if words.len() > MAX_SENTENCE || !words.iter().all(|word| valid(word)) {
            return Err(invalid());
        }
        stats.sentences += 1;
        stats.tokens += words.len();
        if stats.tokens > MAX_TOKENS {
            return Err(invalid());
        }
        for n in [2, 3] {
            for window in words.windows(n) {
                if !counts.contains_key(window) && counts.len() == MAX_DISTINCT {
                    return Err(invalid());
                }
                *counts.entry(window.to_vec()).or_insert(0) += 1;
            }
        }
    }
    stats.distinct = counts.len();
    // Context totals include singleton successors, even if not exported.
    let mut totals: BTreeMap<Vec<&str>, u64> = BTreeMap::new();
    for (key, count) in &counts {
        *totals.entry(key[..key.len() - 1].to_vec()).or_insert(0) += u64::from(*count);
    }
    let mut ranked: Vec<_> = counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .collect();
    stats.singleton_excluded = stats.distinct - ranked.len();
    ranked.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut selected = BTreeMap::new();
    let mut bytes = 0;
    for (key, count) in ranked {
        let total = totals.get(&key[..key.len() - 1]).ok_or_else(invalid)?;
        // Modest support bonus plus empirical successor share, both
        // integer-only. Corpus-specific calibration remains separate.
        let bonus = 32 * count.ilog2() + (256 * u64::from(count) / total) as u32;
        let line = format!("{}\t{bonus}\n", key.join("\t"));
        if selected.len() == MAX_MODEL_ROWS || bytes + line.len() > MAX_MODEL_BYTES {
            stats.budget_excluded += 1;
            continue;
        }
        bytes += line.len();
        if key.len() == 2 {
            stats.bigrams += 1;
        } else {
            stats.trigrams += 1;
        }
        selected.insert(key, line);
    }
    if selected.is_empty() {
        return Err(invalid());
    }
    let mut output = String::with_capacity(bytes);
    for line in selected.into_values() {
        output.push_str(&line);
    }
    ContextModel::from_tsv(&output).map_err(|_| invalid())?;
    Ok((output, stats))
}

/// Verify exact bytes before parsing. Digest approval and source provenance
/// are separate responsibilities; a digest is not a license approval.
pub struct VerifiedContext {
    digest: Digest,
    model: ContextModel,
}

impl VerifiedContext {
    pub fn verify(approved: Digest, bytes: &[u8]) -> io::Result<Self> {
        if bytes.is_empty() || bytes.len() > MAX_MODEL_BYTES || sha256(bytes)? != approved {
            return Err(invalid());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| invalid())?;
        let model = ContextModel::from_tsv(text).map_err(|_| invalid())?;
        Ok(Self {
            digest: approved,
            model,
        })
    }

    pub fn load(path: &Path, approved: Digest) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).share_mode(1).open(path)?;
        if !file.metadata()?.is_file() {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        file.take(MAX_MODEL_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        Self::verify(approved, &bytes)
    }

    pub fn digest(&self) -> Digest {
        self.digest
    }

    pub fn model(&self) -> &ContextModel {
        &self.model
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_context_counts_and_approved_loader() {
        let source = "我\t想\t吃\n我\t想\t吃\n我\t想\t喝\n茶\t好\n";
        let (output, stats) = compile(source).unwrap();
        assert_eq!(stats.sentences, 4);
        assert_eq!(stats.tokens, 11);
        assert_eq!(
            (stats.bigrams, stats.trigrams, stats.singleton_excluded),
            (2, 1, 3)
        );
        assert_eq!(stats.distinct, 6);
        assert_eq!(stats.budget_excluded, 0);
        assert_eq!(output, "想\t吃\t202\n我\t想\t288\n我\t想\t吃\t202\n");
        let reversed = source.lines().rev().collect::<Vec<_>>().join("\n");
        assert_eq!(compile(&reversed).unwrap(), (output.clone(), stats));
        let digest = sha256(output.as_bytes()).unwrap();
        let verified = VerifiedContext::verify(digest, output.as_bytes()).unwrap();
        assert_eq!(verified.digest(), digest);
        let _model = verified.model();
        assert!(VerifiedContext::verify([0; 32], output.as_bytes()).is_err());
        assert!(compile("我\t想\n吃\t飯\n").is_err());
        assert!(compile("我\t\t吃\n").is_err());
    }
}

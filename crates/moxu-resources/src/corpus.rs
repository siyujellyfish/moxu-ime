//! Development corpus adapter for Tatoeba's detailed Mandarin export.
//! Exact input approval is required separately; no script conversion or
//! claim of Taiwan usage. All tokens must occur in the approved word pack.
use crate::{invalid, sha256, VerifiedResource};
use moxu_core::lexicon::{Lexicon, Mode};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
};

pub const MAX_EXPORT_BYTES: usize = 32 * 1024 * 1024;
const MAX_RECORDS: usize = 200_000;
const MAX_ACCEPTED: usize = 20_000;
const MAX_CHARS: usize = 128;
const MAX_WORD: usize = 16;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub source_rows: usize,
    pub missing_attribution: usize,
    pub unsupported: usize,
    pub duplicate_text: usize,
    pub budget_excluded: usize,
    pub train: usize,
    pub holdout: usize,
}

pub struct Prepared {
    pub train: String,
    pub holdout: String,
    pub attribution: String,
    pub stats: Stats,
}

fn han(c: char) -> bool {
    matches!(
        u32::from(c),
        0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xf900..=0xfaff
            | 0x20000..=0x2ffff | 0x30000..=0x323af
    )
}

#[derive(Clone, Copy)]
struct Path {
    words: usize,
    score: u64,
    next: usize,
    ambiguous: bool,
}

fn segment<'a>(text: &'a str, words: &BTreeMap<&str, u32>) -> Option<Vec<&'a str>> {
    let text = text.trim_end_matches(['。', '！', '？', '.', '!', '?']);
    let positions: Vec<_> = text
        .char_indices()
        .take(MAX_CHARS + 1)
        .map(|(i, _)| i)
        .chain(std::iter::once(text.len()))
        .collect();
    let len = positions.len() - 1;
    if !(2..=MAX_CHARS).contains(&len) || !text.chars().all(han) {
        return None;
    }
    let mut best = vec![None; len + 1];
    best[len] = Some(Path {
        words: 0,
        score: 0,
        next: len,
        ambiguous: false,
    });
    for start in (0..len).rev() {
        for end in start + 1..=len.min(start + MAX_WORD) {
            let token = &text[positions[start]..positions[end]];
            let (Some(&score), Some(tail)) = (words.get(token), best[end]) else {
                continue;
            };
            let path = Path {
                words: tail.words + 1,
                score: tail.score + u64::from(score),
                next: end,
                ambiguous: tail.ambiguous,
            };
            match best[start] {
                None => best[start] = Some(path),
                Some(previous) => match (Reverse(path.words), path.score)
                    .cmp(&(Reverse(previous.words), previous.score))
                {
                    std::cmp::Ordering::Greater => best[start] = Some(path),
                    std::cmp::Ordering::Equal => {
                        best[start] = Some(Path {
                            ambiguous: true,
                            ..previous
                        });
                    }
                    std::cmp::Ordering::Less => {}
                },
            }
        }
    }
    let first = best[0]?;
    if first.ambiguous || first.words < 2 {
        return None;
    }
    let mut tokens = Vec::with_capacity(first.words);
    let mut start = 0;
    while start < len {
        let end = best[start]?.next;
        tokens.push(&text[positions[start]..positions[end]]);
        start = end;
    }
    Some(tokens)
}

fn prepare_with_lexicon(source: &str, lexicon: &Lexicon) -> io::Result<Prepared> {
    if source.len() > MAX_EXPORT_BYTES {
        return Err(invalid());
    }
    let mut words = BTreeMap::<&str, u32>::new();
    for entry in lexicon.entries() {
        if matches!(entry.mode, Mode::Zhuyin | Mode::Pinyin)
            && entry.surface.chars().count() <= MAX_WORD
            && entry.surface.chars().all(han)
        {
            let score = words.entry(&entry.surface).or_default();
            *score = (*score).max(entry.score);
        }
    }
    if words.is_empty() {
        return Err(invalid());
    }
    // Stable source ID order, independent of upstream export order.
    let mut records = BTreeMap::new();
    for line in source.lines() {
        let fields: Vec<_> = line.split('\t').take(7).collect();
        if fields.len() != 6 || fields[1] != "cmn" || records.len() == MAX_RECORDS {
            return Err(invalid());
        }
        let id: u64 = fields[0].parse().map_err(|_| invalid())?;
        if id == 0 || records.insert(id, (fields[2], fields[3])).is_some() {
            return Err(invalid());
        }
    }
    let mut result = Prepared {
        train: String::new(),
        holdout: String::new(),
        attribution: String::new(),
        stats: Stats {
            source_rows: records.len(),
            ..Stats::default()
        },
    };
    let mut seen = BTreeSet::new();
    for (id, (text, author)) in records {
        if author.is_empty()
            || author == "\\N"
            || author.len() > 128
            || author.chars().any(char::is_control)
        {
            result.stats.missing_attribution += 1;
            continue;
        }
        let Some(tokens) = segment(text, &words) else {
            result.stats.unsupported += 1;
            continue;
        };
        // Deduplicate the normalized sentence BEFORE partitioning. No
        // transition crosses punctuation or an unknown token: reject such
        // rows instead of silently dropping characters or joining spans.
        let surface = tokens.concat();
        if !seen.insert(surface.clone()) {
            result.stats.duplicate_text += 1;
            continue;
        }
        if result.stats.train + result.stats.holdout >= MAX_ACCEPTED {
            result.stats.budget_excluded += 1;
            continue;
        }
        let held = sha256(surface.as_bytes())?[0] < 26;
        let (output, count, partition) = if held {
            (&mut result.holdout, &mut result.stats.holdout, "holdout")
        } else {
            (&mut result.train, &mut result.stats.train, "train")
        };
        writeln!(output, "{}", tokens.join("\t")).expect("String write");
        writeln!(&mut result.attribution, "{id}\t{author}\t{partition}").expect("String write");
        *count += 1;
    }
    if result.stats.train + result.stats.holdout == 0
        || result.train.len() > crate::context::MAX_SOURCE_BYTES
        || result.holdout.len() > crate::context::MAX_SOURCE_BYTES
    {
        return Err(invalid());
    }
    Ok(result)
}

/// Conservative dictionary-based segmentation, not an annotated training
/// corpus. The approved word pack determines coverage and segmentation bias.
pub fn prepare(source: &str, pack: &VerifiedResource) -> io::Result<Prepared> {
    prepare_with_lexicon(source, pack.lexicon.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conservative_segmentation_and_disjoint_partitions() {
        let lexicon = Lexicon::from_tsv(
            "pinyin\two\t我\t10\npinyin\txiang\t想\t10\npinyin\tchi\t吃\t10\npinyin\txiangchi\t想吃\t30\npinyin\tfan\t飯\t10\n",
        )
        .unwrap();
        let rows = "4\tcmn\t我想吃飯！\tBob\t2020\t2020\n2\tcmn\t我想吃飯。\tAlice\t2020\t2020\n3\tcmn\t我想吃X\tAlice\t2020\t2020\n5\tcmn\t我想吃飯\t\\N\t2020\t2020\n6\tcmn\t我，想吃飯\tAlice\t2020\t2020\n";
        let result = prepare_with_lexicon(rows, &lexicon).unwrap();
        assert_eq!(result.stats.source_rows, 5);
        assert_eq!(result.stats.duplicate_text, 1);
        assert_eq!(result.stats.unsupported, 2);
        assert_eq!(result.stats.missing_attribution, 1);
        assert_eq!(result.stats.train + result.stats.holdout, 1);
        assert_eq!(
            format!("{}{}", result.train, result.holdout),
            "我\t想吃\t飯\n"
        );
        assert!(result.attribution.starts_with("2\tAlice\t"));
        let reverse = rows.lines().rev().collect::<Vec<_>>().join("\n");
        let other = prepare_with_lexicon(&reverse, &lexicon).unwrap();
        assert_eq!(result.train, other.train);
        assert_eq!(result.holdout, other.holdout);
        assert_eq!(result.attribution, other.attribution);
        assert!(prepare_with_lexicon(&format!("{rows}{rows}"), &lexicon).is_err());
    }
}

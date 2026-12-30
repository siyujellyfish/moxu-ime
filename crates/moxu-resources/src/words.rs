//! Reviewed word pronunciations joined with an independent word-frequency table.
//! The normalized inputs are not a parser for any uninspected provider workbook.
use crate::{invalid, unihan::dachen};
use moxu_core::{
    lexicon::{Lexicon, MAX_RESOURCE_BYTES},
    phonetic::pinyin_key,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
};

pub const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_WORD_ROWS: usize = 25_000;
const MAX_FREQUENCY_ROWS: usize = 500_000;
const MAX_SYLLABLES: usize = 16;
const MAX_RAW: usize = 64;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub pronunciations: usize,
    pub words: usize,
    pub words_with_frequency: usize,
    pub frequency_rows: usize,
    pub index_rows: usize,
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
}

fn pair(line: &str) -> io::Result<(&str, &str)> {
    let (word, value) = line.split_once('\t').ok_or_else(invalid)?;
    if word.is_empty()
        || word.len() > 256
        || word.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || value.is_empty()
        || value.contains('\t')
    {
        return Err(invalid());
    }
    Ok((word, value))
}

/// Integer logarithmic weight, monotone in an observed count. This is a
/// provisional heuristic, not a calibrated probability or TBCL level.
fn weight(count: u64) -> u32 {
    if count == 0 {
        0
    } else {
        100 + 32 * count.ilog2()
    }
}

/// Input A: word TAB explicitly reviewed lowercase numbered pinyin syllables
/// separated by one ASCII space. Input B: word TAB nonnegative integer count
/// in one consistent source population. No inferred character readings,
/// missing frequency is neutral, and duplicate frequency rows fail closed.
/// Alternate readings remain distinct; identical derived rows are merged.
pub fn import(pronunciations: &str, frequencies: &str) -> io::Result<(String, Stats)> {
    if pronunciations.len() > MAX_SOURCE_BYTES || frequencies.len() > MAX_SOURCE_BYTES {
        return Err(invalid());
    }
    let mut counts = BTreeMap::new();
    for line in lines(frequencies) {
        let (word, value) = pair(line)?;
        if counts.len() >= MAX_FREQUENCY_ROWS || !value.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let count: u64 = value.parse().map_err(|_| invalid())?;
        if counts.insert(word, count).is_some() {
            return Err(invalid());
        }
    }
    let mut stats = Stats {
        frequency_rows: counts.len(),
        ..Stats::default()
    };
    let mut readings = BTreeSet::new();
    let mut words = BTreeSet::new();
    let mut rows = BTreeMap::new();
    for line in lines(pronunciations) {
        let (word, value) = pair(line)?;
        if readings.len() >= MAX_WORD_ROWS || !readings.insert((word, value)) {
            return Err(invalid());
        }
        let mut pinyin = String::new();
        let mut pinyin_toned = String::new();
        let mut zhuyin = String::new();
        let mut zhuyin_toned = String::new();
        let mut syllables = 0;
        for syllable in value.split(' ') {
            syllables += 1;
            if syllables > MAX_SYLLABLES || pinyin_key(syllable).as_deref() != Some(syllable) {
                return Err(invalid());
            }
            let tone = *syllable.as_bytes().last().ok_or_else(invalid)?;
            if !matches!(tone, b'1'..=b'5') {
                return Err(invalid());
            }
            let key = &syllable[..syllable.len() - 1];
            let canonical = dachen(key).ok_or_else(invalid)?;
            pinyin.push_str(key);
            pinyin_toned.push_str(syllable);
            zhuyin.push_str(&canonical);
            zhuyin_toned.push_str(&canonical);
            zhuyin_toned.push([' ', '6', '3', '4', '7'][usize::from(tone - b'1')]);
        }
        // Do not silently align erhua, abbreviations or non-Han mixed readings.
        if syllables != word.chars().count()
            || [
                pinyin.len(),
                pinyin_toned.len(),
                zhuyin.len(),
                zhuyin_toned.len(),
            ]
            .into_iter()
            .any(|len| len > MAX_RAW)
        {
            return Err(invalid());
        }
        let score = weight(counts.get(word).copied().unwrap_or(0));
        for (mode, key) in [
            ("pinyin", pinyin),
            ("pinyin", pinyin_toned),
            ("zhuyin", zhuyin),
            ("zhuyin", zhuyin_toned),
        ] {
            rows.insert((mode, key, word), score);
        }
        words.insert(word);
    }
    if readings.is_empty() {
        return Err(invalid());
    }
    stats.pronunciations = readings.len();
    stats.words = words.len();
    stats.words_with_frequency = words
        .iter()
        .filter(|word| counts.contains_key(**word))
        .count();
    stats.index_rows = rows.len();
    let mut output = String::new();
    for ((mode, key, word), score) in rows {
        writeln!(&mut output, "{mode}\t{key}\t{word}\t{score}").expect("String write");
        if output.len() > MAX_RESOURCE_BYTES {
            return Err(invalid());
        }
    }
    // Enforce actual resource row, key and structural index bounds before export.
    Lexicon::from_tsv(&output).map_err(|_| invalid())?;
    Ok((output, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::lexicon::Mode;

    #[test]
    fn reviewed_word_rows_join_counts_and_preserve_polyphony() {
        let readings =
            "銀行\tyin2 hang2\n行為\txing2 wei2\n行\thang2\n行\txing2\n名字\tming2 zi4\n";
        let counts = "銀行\t128\n行為\t64\n行\t16\n";
        let (text, stats) = import(readings, counts).unwrap();
        assert_eq!(
            (
                stats.pronunciations,
                stats.words,
                stats.words_with_frequency
            ),
            (5, 4, 3)
        );
        let reversed = readings.lines().rev().collect::<Vec<_>>().join("\n");
        assert_eq!(import(&reversed, counts).unwrap(), (text.clone(), stats));
        let lex = Lexicon::from_tsv(&text).unwrap();
        for (mode, key, expected) in [
            (Mode::Pinyin, "yinhang", "銀行"),
            (Mode::Pinyin, "yin2hang2", "銀行"),
            (Mode::Pinyin, "xing2wei2", "行為"),
            (Mode::Pinyin, "hang2", "行"),
            (Mode::Pinyin, "xing2", "行"),
            (Mode::Zhuyin, "up6c;6", "銀行"),
        ] {
            assert_eq!(lex.lookup(mode, key, 1)[0].surface, expected);
        }
        assert_eq!(lex.lookup(Mode::Pinyin, "ming2zi4", 1)[0].score, 0);
        assert!(
            lex.lookup(Mode::Pinyin, "yinhang", 1)[0].score
                > lex.lookup(Mode::Pinyin, "xingwei", 1)[0].score
        );
        for bad in [
            "銀行\tyin hang",
            "銀行\tyin2",
            "銀行\tyin2  hang2",
            "行\txyz2",
            "行\txing2\n行\txing2",
        ] {
            assert!(import(bad, counts).is_err());
        }
        assert!(import(readings, "銀行\t1\n銀行\t2").is_err());
        assert!(import(readings, "銀行\t-1").is_err());
    }
}

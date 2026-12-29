//! TBCL source adapter. Explicitly cross-check both published phonetic
//! columns; do not infer pronunciations from the individual characters.
use crate::{
    invalid,
    unihan::{dachen, normalize},
    words,
};
use moxu_core::phonetic::dachen_symbol;
use std::{collections::BTreeSet, fmt::Write as _, io};

const MAX_RECORDS: usize = 13_290;
const MAX_STEPS: usize = 4096;

#[derive(Debug)]
pub struct Stats {
    pub source_rows: usize,
    pub unsupported: usize,
    pub duplicate: usize,
    pub words: words::Stats,
}

fn reviewed_reading(word: &str, zhuyin: &str, pinyin: &str) -> Option<String> {
    let count = word.chars().count();
    if !(1..=16).contains(&count)
        || word.len() > 256
        || word.chars().any(|c| c.is_control() || c.is_whitespace())
        || zhuyin.len() > 256
        || pinyin.len() > 256
    {
        return None;
    }
    let p: Vec<char> = pinyin
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '\'' | '’'))
        .collect();
    let z: Vec<char> = zhuyin.chars().filter(|c| !c.is_whitespace()).collect();
    let mut stack = vec![(0, 0, Vec::<String>::new())];
    let mut results = BTreeSet::new();
    let mut steps = 0;
    while let Some((pi, zi, path)) = stack.pop() {
        if path.len() == count {
            if pi == p.len() && zi == z.len() {
                results.insert(path.join(" "));
                if results.len() > 1 {
                    return None;
                }
            }
            continue;
        }
        for end in pi + 1..=p.len().min(pi + 9) {
            steps += 1;
            if steps > MAX_STEPS {
                return None;
            }
            let syllable: String = p[pi..end].iter().collect();
            let Some((key, tone)) = normalize(&syllable) else {
                continue;
            };
            let Some(canonical) = dachen(&key) else {
                continue;
            };
            let Some(symbols) = canonical
                .chars()
                .map(dachen_symbol)
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let marks = ['ˉ', 'ˊ', 'ˇ', 'ˋ', '˙'];
            let mut forms = Vec::new();
            let mut suffix = symbols.clone();
            suffix.push(marks[usize::from(tone - 1)]);
            forms.push(suffix);
            if tone == 1 {
                forms.push(symbols.clone());
            } else if tone == 5 {
                let mut prefix = vec!['˙'];
                prefix.extend(symbols);
                forms.push(prefix);
            }
            for form in forms {
                if z[zi..].starts_with(&form) {
                    let mut next = path.clone();
                    next.push(format!("{key}{tone}"));
                    stack.push((end, zi + form.len(), next));
                }
            }
        }
    }
    results.into_iter().next()
}

/// Raw source TSV: word, official Zhuyin, official Pinyin. Frequency TSV
/// is generated from the reviewed average-per-million column in milli-ppm
/// integer units. This is a provisional monotone ranking heuristic.
pub fn import(pronunciations: &str, frequencies: &str) -> io::Result<(String, Stats)> {
    if pronunciations.len() > words::MAX_SOURCE_BYTES {
        return Err(invalid());
    }
    let mut source_rows = 0;
    let mut unsupported = 0;
    let mut duplicate = 0;
    let mut rows = BTreeSet::new();
    for line in pronunciations.lines() {
        source_rows += 1;
        if source_rows > MAX_RECORDS {
            return Err(invalid());
        }
        let mut fields = line.split('\t');
        let word = fields.next().ok_or_else(invalid)?;
        let zhuyin = fields.next().ok_or_else(invalid)?;
        let pinyin = fields.next().ok_or_else(invalid)?;
        if fields.next().is_some() {
            return Err(invalid());
        }
        if let Some(reading) = reviewed_reading(word, zhuyin, pinyin) {
            if !rows.insert((word, reading)) {
                duplicate += 1;
            }
        } else {
            unsupported += 1;
        }
    }
    let mut normalized = String::new();
    for (word, reading) in rows {
        writeln!(&mut normalized, "{word}\t{reading}").expect("String write");
    }
    let (output, stats) = words::import(&normalized, frequencies)?;
    if source_rows != stats.pronunciations + unsupported + duplicate {
        return Err(invalid());
    }
    Ok((
        output,
        Stats {
            source_rows,
            unsupported,
            duplicate,
            words: stats,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::lexicon::{Lexicon, Mode};

    #[test]
    fn official_columns_must_agree_before_import() {
        let source = "銀行\tㄧㄣˊ ㄏㄤˊ\tyínháng\n行為\tㄒㄧㄥˊㄨㄟˊ\txíng wéi\n吧\t˙ㄅㄚ\tba\n今\tㄐㄧㄣ\tjīn\n銀行\tㄧㄣˊㄏㄤˊ\tyín háng\n銀行\tㄧㄣˊㄏㄤˊ\tyín xíng\n";
        let (text, stats) = import(source, "銀行\t128000\n行為\t64000\n").unwrap();
        assert_eq!(
            (
                stats.source_rows,
                stats.unsupported,
                stats.duplicate,
                stats.words.words
            ),
            (6, 1, 1, 4)
        );
        let lex = Lexicon::from_tsv(&text).unwrap();
        assert_eq!(lex.lookup(Mode::Pinyin, "yin2hang2", 1)[0].surface, "銀行");
        assert_eq!(lex.lookup(Mode::Pinyin, "ba5", 1)[0].surface, "吧");
        assert_eq!(lex.lookup(Mode::Zhuyin, "rup ", 1)[0].surface, "今");
        assert!(lex.lookup(Mode::Pinyin, "yin2xing2", 1).is_empty());
    }
}

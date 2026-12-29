//! Full Unicode kMandarin ingestion, without Big Five or BMP filtering.
//! Neutral weights are not word frequency; unsupported readings are counted.
use crate::invalid;
use moxu_core::phonetic::{dachen_symbol, parse_dachen, LAYOUT_KEYS};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
};

pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
// Source safety bounds, not a Unicode repertoire restriction.
const MAX_READINGS: usize = 200_000;
const MAX_SHARD_ROWS: usize = 80_000;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub readings: usize,
    pub pinyin_characters: usize,
    pub zhuyin_characters: usize,
    pub unsupported_reading: usize,
    pub unsupported_zhuyin: usize,
    pub regional: usize,
    pub supplementary_pinyin: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Shard {
    pub mode: &'static str,
    pub first_key: String,
    pub last_key: String,
    pub rows: usize,
    pub tsv: String,
}

fn properties(text: &str) -> io::Result<BTreeMap<char, &str>> {
    if text.len() > MAX_SOURCE_BYTES {
        return Err(invalid());
    }
    let mut rows = BTreeMap::new();
    for line in text
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        let mut fields = line.split('\t');
        let code = fields.next().ok_or_else(invalid)?;
        if fields.next() != Some("kMandarin") {
            continue;
        }
        let value = fields.next().ok_or_else(invalid)?;
        let ch = char::from_u32(
            u32::from_str_radix(code.strip_prefix("U+").ok_or_else(invalid)?, 16)
                .map_err(|_| invalid())?,
        )
        .ok_or_else(invalid)?;
        if value.is_empty()
            || fields.next().is_some()
            || rows.len() >= MAX_READINGS
            || rows.insert(ch, value).is_some()
        {
            return Err(invalid());
        }
    }
    Ok(rows)
}

pub(crate) fn normalize(reading: &str) -> Option<(String, u8)> {
    let mut key = String::new();
    let mut tone = 5;
    for ch in reading.chars() {
        if let Some((base, mark)) = [
            ('a', "āáǎà"),
            ('e', "ēéěè"),
            ('i', "īíǐì"),
            ('o', "ōóǒò"),
            ('u', "ūúǔù"),
            ('v', "ǖǘǚǜ"),
        ]
        .iter()
        .find_map(|(base, marks)| {
            marks
                .chars()
                .position(|c| c == ch)
                .map(|n| (*base, n as u8 + 1))
        }) {
            if tone != 5 {
                return None;
            }
            key.push(base);
            tone = mark;
        } else {
            match ch {
                'a'..='z' => key.push(ch),
                'ü' => key.push('v'),
                'ń' | 'ň' | 'ǹ' | 'ḿ' if tone == 5 => {
                    key.push(if ch == 'ḿ' { 'm' } else { 'n' });
                    tone = match ch {
                        'ń' | 'ḿ' => 2,
                        'ň' => 3,
                        _ => 4,
                    };
                }
                '\u{0304}' | '\u{0301}' | '\u{030c}' | '\u{0300}'
                    if tone == 5 && !key.is_empty() =>
                {
                    tone = match ch {
                        '\u{0304}' => 1,
                        '\u{0301}' => 2,
                        '\u{030c}' => 3,
                        _ => 4,
                    };
                }
                _ => return None,
            }
        }
    }
    if key.is_empty() || key.len() > 7 {
        return None;
    }
    Some((key, tone))
}

/// Convert ordinary Hanyu Pinyin orthography to canonical Dachen keys.
/// Unsupported interjections/syllabic consonants are reported, not guessed.
pub(crate) fn dachen(key: &str) -> Option<String> {
    let (onset, rest) = if let Some(rest) = key.strip_prefix("zh") {
        ("ㄓ", rest)
    } else if let Some(rest) = key.strip_prefix("ch") {
        ("ㄔ", rest)
    } else if let Some(rest) = key.strip_prefix("sh") {
        ("ㄕ", rest)
    } else if let Some((_, onset)) = [
        ('b', "ㄅ"),
        ('p', "ㄆ"),
        ('m', "ㄇ"),
        ('f', "ㄈ"),
        ('d', "ㄉ"),
        ('t', "ㄊ"),
        ('n', "ㄋ"),
        ('l', "ㄌ"),
        ('g', "ㄍ"),
        ('k', "ㄎ"),
        ('h', "ㄏ"),
        ('j', "ㄐ"),
        ('q', "ㄑ"),
        ('x', "ㄒ"),
        ('r', "ㄖ"),
        ('z', "ㄗ"),
        ('c', "ㄘ"),
        ('s', "ㄙ"),
    ]
    .into_iter()
    .find(|(first, _)| key.starts_with(*first))
    {
        (onset, &key[1..])
    } else {
        ("", key)
    };
    let final_key = match (onset, rest) {
        ("", "yi") => "i",
        ("", "ya") => "ia",
        ("", "yo") => "io",
        ("", "ye") => "ie",
        ("", "yao") => "iao",
        ("", "you") => "iu",
        ("", "yan") => "ian",
        ("", "yin") => "in",
        ("", "yang") => "iang",
        ("", "ying") => "ing",
        ("", "yong") => "iong",
        ("", "yu") => "v",
        ("", "yue") => "ve",
        ("", "yuan") => "van",
        ("", "yun") => "vn",
        ("", "wu") => "u",
        ("", "wa") => "ua",
        ("", "wo") => "uo",
        ("", "wai") => "uai",
        ("", "wei") => "ui",
        ("", "wan") => "uan",
        ("", "wen") => "un",
        ("", "wang") => "uang",
        ("", "weng") => "ueng",
        ("ㄐ" | "ㄑ" | "ㄒ", "u") => "v",
        ("ㄐ" | "ㄑ" | "ㄒ", "ue") => "ve",
        ("ㄐ" | "ㄑ" | "ㄒ", "uan") => "van",
        ("ㄐ" | "ㄑ" | "ㄒ", "un") => "vn",
        ("ㄓ" | "ㄔ" | "ㄕ" | "ㄖ" | "ㄗ" | "ㄘ" | "ㄙ", "i") => "",
        _ => rest,
    };
    let rime = match final_key {
        "" if !onset.is_empty() && rest == "i" => "",
        "a" => "ㄚ",
        "o" => "ㄛ",
        "e" => "ㄜ",
        "ai" => "ㄞ",
        "ei" => "ㄟ",
        "ao" => "ㄠ",
        "ou" => "ㄡ",
        "an" => "ㄢ",
        "en" => "ㄣ",
        "ang" => "ㄤ",
        "eng" => "ㄥ",
        "er" if onset.is_empty() => "ㄦ",
        "i" => "ㄧ",
        "ia" => "ㄧㄚ",
        "io" => "ㄧㄛ",
        "ie" => "ㄧㄝ",
        "iao" => "ㄧㄠ",
        "iu" | "iou" => "ㄧㄡ",
        "ian" => "ㄧㄢ",
        "in" => "ㄧㄣ",
        "iang" => "ㄧㄤ",
        "ing" => "ㄧㄥ",
        "u" => "ㄨ",
        "ua" => "ㄨㄚ",
        "uo" => "ㄨㄛ",
        "uai" => "ㄨㄞ",
        "ui" | "uei" => "ㄨㄟ",
        "uan" => "ㄨㄢ",
        "un" | "uen" => "ㄨㄣ",
        "uang" => "ㄨㄤ",
        "ong" | "ueng" => "ㄨㄥ",
        "v" => "ㄩ",
        "ve" => "ㄩㄝ",
        "van" => "ㄩㄢ",
        "vn" => "ㄩㄣ",
        "iong" => "ㄩㄥ",
        _ => return None,
    };
    let result: Option<String> = onset
        .chars()
        .chain(rime.chars())
        .map(|symbol| {
            LAYOUT_KEYS
                .chars()
                .find(|&key| dachen_symbol(key) == Some(symbol))
        })
        .collect();
    let result = result?;
    parse_dachen(&result)?;
    Some(result)
}

/// Partition sorted complete key groups, never splitting one pronunciation's
/// candidate list. Each shard is independently compilable as MXD1/MXF1.
fn partition(
    mode: &'static str,
    groups: BTreeMap<String, BTreeSet<char>>,
    limit: usize,
) -> io::Result<Vec<Shard>> {
    let mut out = Vec::new();
    let mut shard = Shard {
        mode,
        first_key: String::new(),
        last_key: String::new(),
        rows: 0,
        tsv: String::new(),
    };
    for (key, chars) in groups {
        if chars.len() > limit {
            return Err(invalid());
        }
        if shard.rows != 0 && shard.rows + chars.len() > limit {
            out.push(shard);
            shard = Shard {
                mode,
                first_key: String::new(),
                last_key: String::new(),
                rows: 0,
                tsv: String::new(),
            };
        }
        if shard.rows == 0 {
            shard.first_key = key.clone();
        }
        shard.last_key = key.clone();
        shard.rows += chars.len();
        for ch in chars {
            writeln!(&mut shard.tsv, "{mode}\t{key}\t{ch}\t0").expect("String write");
        }
    }
    if shard.rows != 0 {
        out.push(shard);
    }
    Ok(out)
}

/// Import every kMandarin record, prefer Taiwan regional readings, and
/// retain Pinyin even if no supported standard Dachen representation exists.
pub fn import(readings: &str) -> io::Result<(Vec<Shard>, Stats)> {
    let readings = properties(readings)?;
    if readings.is_empty() {
        return Err(invalid());
    }
    let mut stats = Stats {
        readings: readings.len(),
        ..Stats::default()
    };
    let mut pinyin_groups = BTreeMap::<String, BTreeSet<char>>::new();
    let mut zhuyin_groups = BTreeMap::<String, BTreeSet<char>>::new();
    for (ch, reading) in readings {
        let mut regional = reading.split_whitespace();
        let first = regional.next().ok_or_else(invalid)?;
        let second = regional.next();
        if regional.next().is_some() {
            return Err(invalid());
        }
        stats.regional += usize::from(second.is_some());
        let Some((pinyin, tone)) = normalize(second.unwrap_or(first)) else {
            stats.unsupported_reading += 1;
            continue;
        };
        pinyin_groups
            .entry(format!("{pinyin}{tone}"))
            .or_default()
            .insert(ch);
        pinyin_groups.entry(pinyin.clone()).or_default().insert(ch);
        stats.pinyin_characters += 1;
        stats.supplementary_pinyin += usize::from(u32::from(ch) > 0xffff);
        let Some(zhuyin) = dachen(&pinyin) else {
            stats.unsupported_zhuyin += 1;
            continue;
        };
        let tone_key = [' ', '6', '3', '4', '7'][usize::from(tone - 1)];
        zhuyin_groups
            .entry(format!("{zhuyin}{tone_key}"))
            .or_default()
            .insert(ch);
        zhuyin_groups.entry(zhuyin).or_default().insert(ch);
        stats.zhuyin_characters += 1;
    }
    if stats.pinyin_characters == 0 {
        return Err(invalid());
    }
    let mut shards = partition("pinyin", pinyin_groups, MAX_SHARD_ROWS)?;
    shards.extend(partition("zhuyin", zhuyin_groups, MAX_SHARD_ROWS)?);
    let count: usize = shards.iter().map(|shard| shard.rows).sum();
    if count != 2 * (stats.pinyin_characters + stats.zhuyin_characters)
        || stats.readings != stats.pinyin_characters + stats.unsupported_reading
        || stats.pinyin_characters != stats.zhuyin_characters + stats.unsupported_zhuyin
    {
        return Err(invalid());
    }
    Ok((shards, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::lexicon::{Lexicon, Mode};

    #[test]
    fn unicode_repertoire_and_complete_key_shards() {
        // Original synthetic fixture: readings are not claims of corpus accuracy.
        let readings = "U+547D\tkMandarin\tmǐng mìng\nU+4ECA\tkMandarin\tjīn\nU+5973\tkMandarin\tnǚ\nU+7EFF\tkMandarin\tlǜ\nU+4E2D\tkMandarin\tzhōng\nU+20000\tkMandarin\the1\nU+20001\tkMandarin\tmíng\nU+20002\tkMandarin\tń\n";
        let (shards, stats) = import(readings).unwrap();
        assert_eq!(stats.readings, 8);
        assert_eq!(stats.regional, 1);
        assert_eq!(stats.pinyin_characters, 7);
        assert_eq!(stats.zhuyin_characters, 6);
        assert_eq!(stats.supplementary_pinyin, 2);
        assert_eq!(stats.unsupported_reading, 1);
        assert_eq!(stats.unsupported_zhuyin, 1);
        let reversed = readings.lines().rev().collect::<Vec<_>>().join("\n");
        assert_eq!(import(&reversed).unwrap(), (shards, stats));
        let (shards, _) = import(readings).unwrap();
        let lexicons: Vec<_> = shards
            .iter()
            .map(|shard| {
                let lex = Lexicon::from_tsv(&shard.tsv).unwrap();
                Lexicon::from_indexed_binary(&lex.to_binary(), &lex.index_binary()).unwrap()
            })
            .collect();
        for (mode, key, surface) in [
            (Mode::Pinyin, "ming4", "命"),
            (Mode::Zhuyin, "au/4", "命"),
            (Mode::Zhuyin, "rup ", "今"),
            (Mode::Pinyin, "nv3", "女"),
            (Mode::Zhuyin, "sm3", "女"),
            (Mode::Zhuyin, "5j/ ", "中"),
            (Mode::Pinyin, "lv4", "绿"),
            (Mode::Pinyin, "ming2", "\u{20001}"),
            (Mode::Zhuyin, "au/6", "\u{20001}"),
            (Mode::Pinyin, "n2", "\u{20002}"),
        ] {
            assert!(lexicons.iter().any(|lex| lex
                .lookup(mode, key, 64)
                .iter()
                .any(|row| row.surface == surface)));
        }
        for (key, canonical) in [
            ("zhi", "5"),
            ("yue", "m,"),
            ("xiong", "vm/"),
            ("gui", "ejo"),
            ("liu", "xu."),
            ("er", "-"),
        ] {
            assert_eq!(dachen(key).as_deref(), Some(canonical));
        }
        let groups = BTreeMap::from([
            ("a".to_owned(), BTreeSet::from(['甲', '乙'])),
            ("b".to_owned(), BTreeSet::from(['丙', '丁'])),
            ("c".to_owned(), BTreeSet::from(['戊'])),
        ]);
        let split = partition("pinyin", groups.clone(), 3).unwrap();
        assert_eq!(split.len(), 2);
        assert_eq!((split[0].rows, split[1].rows), (2, 3));
        assert_eq!(split[0].last_key, "a");
        assert_eq!(split[1].first_key, "b");
        assert!(partition("pinyin", groups, 1).is_err());
        assert!(import(&format!("{readings}{readings}")).is_err());
    }
}

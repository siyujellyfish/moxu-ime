//! Prepare a bounded Big Five character-reading module from reviewed Unihan
//! input. This is not a frequency dictionary or a complete Mandarin syllabary.
use crate::invalid;
use moxu_core::phonetic::{dachen_symbol, parse_dachen, LAYOUT_KEYS};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
};

pub const MAX_SOURCE_BYTES: usize = 64 * 1024 * 1024;
const MAX_CHARACTERS: usize = 24_000;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub repertoire: usize,
    pub imported: usize,
    pub missing_reading: usize,
    pub unsupported_reading: usize,
    pub regional: usize,
}

fn properties<'a>(
    text: &'a str,
    name: &str,
) -> io::Result<BTreeMap<char, &'a str>> {
    if text.len() > MAX_SOURCE_BYTES {
        return Err(invalid());
    }
    let mut rows = BTreeMap::new();
    for line in text.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let mut fields = line.split('\t');
        let code = fields.next().ok_or_else(invalid)?;
        if fields.next() != Some(name) {
            continue;
        }
        let value = fields.next().ok_or_else(invalid)?;
        let ch = char::from_u32(
            u32::from_str_radix(code.strip_prefix("U+").ok_or_else(invalid)?, 16)
                .map_err(|_| invalid())?,
        )
        .ok_or_else(invalid)?;
        if value.is_empty() || fields.next().is_some() || rows.insert(ch, value).is_some() {
            return Err(invalid());
        }
    }
    Ok(rows)
}

fn normalize(reading: &str) -> Option<(String, u8)> {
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
            marks.chars().position(|c| c == ch).map(|n| (*base, n as u8 + 1))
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
                _ => return None,
            }
        }
    }
    if key.is_empty() || key.len() > 8 {
        return None;
    }
    Some((key, tone))
}

/// Convert ordinary Hanyu Pinyin orthography to canonical Dachen keys.
/// Unsupported interjections/syllabic consonants are reported, not guessed.
fn dachen(key: &str) -> Option<String> {
    let (onset, rest) = if let Some(rest) = key.strip_prefix("zh") {
        ("ㄓ", rest)
    } else if let Some(rest) = key.strip_prefix("ch") {
        ("ㄔ", rest)
    } else if let Some(rest) = key.strip_prefix("sh") {
        ("ㄕ", rest)
    } else if let Some((_, onset)) = [
        ('b', "ㄅ"), ('p', "ㄆ"), ('m', "ㄇ"), ('f', "ㄈ"),
        ('d', "ㄉ"), ('t', "ㄊ"), ('n', "ㄋ"), ('l', "ㄌ"),
        ('g', "ㄍ"), ('k', "ㄎ"), ('h', "ㄏ"), ('j', "ㄐ"),
        ('q', "ㄑ"), ('x', "ㄒ"), ('r', "ㄖ"), ('z', "ㄗ"),
        ('c', "ㄘ"), ('s', "ㄙ"),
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
        "a" => "ㄚ", "o" => "ㄛ", "e" => "ㄜ",
        "ai" => "ㄞ", "ei" => "ㄟ", "ao" => "ㄠ", "ou" => "ㄡ",
        "an" => "ㄢ", "en" => "ㄣ", "ang" => "ㄤ", "eng" => "ㄥ",
        "er" if onset.is_empty() => "ㄦ",
        "i" => "ㄧ", "ia" => "ㄧㄚ", "io" => "ㄧㄛ", "ie" => "ㄧㄝ",
        "iao" => "ㄧㄠ", "iu" | "iou" => "ㄧㄡ",
        "ian" => "ㄧㄢ", "in" => "ㄧㄣ", "iang" => "ㄧㄤ", "ing" => "ㄧㄥ",
        "u" => "ㄨ", "ua" => "ㄨㄚ", "uo" => "ㄨㄛ", "uai" => "ㄨㄞ",
        "ui" | "uei" => "ㄨㄟ", "uan" => "ㄨㄢ", "un" | "uen" => "ㄨㄣ",
        "uang" => "ㄨㄤ", "ong" | "ueng" => "ㄨㄥ",
        "v" => "ㄩ", "ve" => "ㄩㄝ", "van" => "ㄩㄢ", "vn" => "ㄩㄣ",
        "iong" => "ㄩㄥ",
        _ => return None,
    };
    let result: Option<String> = onset.chars().chain(rime.chars()).map(|symbol| {
        LAYOUT_KEYS.chars().find(|&key| dachen_symbol(key) == Some(symbol))
    }).collect();
    let result = result?;
    parse_dachen(&result)?;
    Some(result)
}

/// Intersect kBigFive with kMandarin, prefer the Taiwan reading where
/// two regional readings exist, and emit neutral-weight rows. Four rows
/// per supported character leave space in the current 100k-row format.
pub fn import(readings: &str, mappings: &str) -> io::Result<(String, Stats)> {
    let repertoire = properties(mappings, "kBigFive")?;
    let readings = properties(readings, "kMandarin")?;
    if repertoire.is_empty() || repertoire.len() > MAX_CHARACTERS {
        return Err(invalid());
    }
    let mut stats = Stats { repertoire: repertoire.len(), ..Stats::default() };
    let mut rows = BTreeSet::new();
    for (ch, mapping) in repertoire {
        let code = mapping.strip_suffix('\'').unwrap_or(mapping);
        if code.len() != 4 || !code.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        let Some(reading) = readings.get(&ch) else {
            stats.missing_reading += 1;
            continue;
        };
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
        let Some(zhuyin) = dachen(&pinyin) else {
            stats.unsupported_reading += 1;
            continue;
        };
        let tone_key = [' ', '6', '3', '4', '7'][usize::from(tone - 1)];
        rows.insert(("pinyin", format!("{pinyin}{tone}"), ch));
        rows.insert(("pinyin", pinyin, ch));
        rows.insert(("zhuyin", format!("{zhuyin}{tone_key}"), ch));
        rows.insert(("zhuyin", zhuyin, ch));
        stats.imported += 1;
    }
    if stats.imported == 0 || rows.len() != stats.imported * 4 {
        return Err(invalid());
    }
    let mut output = String::new();
    for (mode, key, ch) in rows {
        writeln!(&mut output, "{mode}\t{key}\t{ch}\t0").expect("String write");
    }
    Ok((output, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::lexicon::{Lexicon, Mode};

    #[test]
    fn taiwan_reading_and_bigfive_intersection() {
        let readings = "U+547D\tkMandarin\tmǐng mìng\nU+4ECA\tkMandarin\tjīn\nU+5973\tkMandarin\tnǚ\nU+7EFF\tkMandarin\tlǜ\nU+4E2D\tkMandarin\tzhōng\n";
        let mappings = "U+547D\tkBigFive\tA952\nU+4ECA\tkBigFive\tA4B5\nU+5973\tkBigFive\tA46B\nU+4E2D\tkBigFive\tA4A4\nU+661F\tkBigFive\tAC50\n";
        let (tsv, stats) = import(readings, mappings).unwrap();
        assert_eq!(stats.imported, 4);
        assert_eq!(stats.regional, 1);
        assert_eq!(stats.missing_reading, 1);
        let lex = Lexicon::from_tsv(&tsv).unwrap();
        assert_eq!(lex.entries().count(), 16);
        for (mode, key, surface) in [
            (Mode::Pinyin, "ming4", "命"),
            (Mode::Zhuyin, "au/4", "命"),
            (Mode::Zhuyin, "rup ", "今"),
            (Mode::Pinyin, "nv3", "女"),
            (Mode::Zhuyin, "sm3", "女"),
            (Mode::Zhuyin, "5j/ ", "中"),
        ] {
            assert_eq!(lex.lookup(mode, key, 1)[0].surface, surface);
        }
        assert!(lex.lookup(Mode::Pinyin, "ming3", 1).is_empty());
        assert!(lex.lookup(Mode::Pinyin, "lv4", 1).is_empty());
        for (key, canonical) in [
            ("zhi", "5"), ("yue", "m,"), ("xiong", "vm/"),
            ("gui", "ejo"), ("liu", "xu."), ("er", "-"),
        ] {
            assert_eq!(dachen(key).as_deref(), Some(canonical));
        }
        assert!(import(readings, &format!("{mappings}{mappings}")).is_err());
    }
}

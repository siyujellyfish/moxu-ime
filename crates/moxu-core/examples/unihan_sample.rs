//! Read-only W04/W06 sample probe. No third-party data is shipped.
use moxu_core::lexicon::{Lexicon, Mode};
use std::{collections::BTreeMap, fs::File, io::Read};

const SAMPLE: &str = "命名明今金天雨路滑測試星讚臺灣體國語輸入";

fn normalize(reading: &str) -> Option<(String, u8)> {
    let mut key = String::new();
    let mut tone = 5;
    for ch in reading.chars() {
        let mut mapped = false;
        for (base, tones) in [
            ('a', "āáǎà"),
            ('e', "ēéěè"),
            ('i', "īíǐì"),
            ('o', "ōóǒò"),
            ('u', "ūúǔù"),
            ('v', "ǖǘǚǜ"),
        ] {
            if let Some(pos) = tones.chars().position(|c| c == ch) {
                if tone != 5 {
                    return None;
                }
                tone = pos as u8 + 1;
                key.push(base);
                mapped = true;
                break;
            }
        }
        if !mapped {
            match ch {
                'a'..='z' => key.push(ch),
                'ü' => key.push('v'),
                _ => return None,
            }
        }
    }
    if key.is_empty() {
        return None;
    }
    Some((key, tone))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("expected Unihan_Readings.txt")?;
    let mut content = String::new();
    File::open(path)?
        .take(64 * 1024 * 1024 + 1)
        .read_to_string(&mut content)?;
    if content.len() > 64 * 1024 * 1024 {
        return Err("oversized data".into());
    }
    let mut selected = BTreeMap::new();
    let mut count = 0usize;
    let mut regional = 0usize;
    for line in content.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let Some(code) = fields.next() else { continue };
        if fields.next() != Some("kMandarin") {
            continue;
        }
        let value = fields.next().ok_or("missing reading")?;
        let mut readings = value.split_whitespace();
        let first = readings.next().ok_or("empty reading")?;
        let second = readings.next();
        if readings.next().is_some() {
            return Err("unexpected number of kMandarin values".into());
        }
        count += 1;
        regional += usize::from(second.is_some());
        let cp = u32::from_str_radix(code.strip_prefix("U+").ok_or("missing U+")?, 16)?;
        let ch = char::from_u32(cp).ok_or("invalid codepoint")?;
        if SAMPLE.contains(ch) {
            let reading = normalize(second.unwrap_or(first)).ok_or("unsupported sample reading")?;
            if selected.insert(ch, reading).is_some() {
                return Err("duplicate sample".into());
            }
        }
    }
    if selected.len() != SAMPLE.chars().count() {
        return Err("missing sample character".into());
    }
    let mut tsv = String::new();
    for (&ch, (key, tone)) in &selected {
        tsv.push_str(&format!(
            "pinyin\t{key}\t{ch}\t0\npinyin\t{key}{tone}\t{ch}\t0\n"
        ));
    }
    let lex = Lexicon::from_tsv(&tsv)?;
    let binary = lex.to_binary();
    let lex = Lexicon::from_binary(&binary)?;
    for (&ch, (key, tone)) in &selected {
        let surface = ch.to_string();
        if !lex
            .lookup(Mode::Pinyin, &format!("{key}{tone}"), 64)
            .iter()
            .any(|entry| entry.surface == surface)
        {
            return Err("sample lookup missing".into());
        }
    }
    println!("kMandarin total={count}, regional pairs={regional}, selected sample={}/{}, binary bytes={}", selected.len(), SAMPLE.chars().count(), binary.len());
    Ok(())
}

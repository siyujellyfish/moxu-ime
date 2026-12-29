//! Offline symbol resource preparation. No network, XML parser, locale fallback,
//! or automatic source approval. Keep exact Unicode sequences, not glyphs.
use super::invalid;
use moxu_core::lexicon::MAX_RESOURCE_BYTES;
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io,
};

pub const MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;
const MAX_ROWS: usize = 20_000;
const MAX_SCALARS: usize = 32;

fn sequence(text: &str) -> io::Result<String> {
    let mut result = String::new();
    for (index, token) in text.split_ascii_whitespace().enumerate() {
        if index >= MAX_SCALARS
            || token.len() > 6
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let cp = u32::from_str_radix(token, 16).map_err(|_| invalid())?;
        let ch = char::from_u32(cp).ok_or_else(invalid)?;
        if ch.is_control()
            || ch.is_whitespace()
            || matches!(cp, 0x200e..=0x200f | 0x202a..=0x202e | 0x2066..=0x2069 | 0xfeff | 0xfdd0..=0xfdef)
            || cp & 0xfffe == 0xfffe
        {
            return Err(invalid());
        }
        result.push(ch);
    }
    if result.is_empty() {
        return Err(invalid());
    }
    Ok(result)
}

fn data_lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
}

/// Unicode emoji-test.txt data rows. Retain only fully-qualified sequences;
/// do not offer bare components or partial qualification as separate candidates.
fn emoji_catalog(text: &str) -> io::Result<BTreeSet<String>> {
    let mut catalog = BTreeSet::new();
    for (index, line) in data_lines(text).enumerate() {
        if index >= MAX_ROWS {
            return Err(invalid());
        }
        let (codepoints, status) = line.split_once(';').ok_or_else(invalid)?;
        let value = sequence(codepoints)?;
        match status.trim() {
            "fully-qualified" => {
                if !catalog.insert(value) {
                    return Err(invalid());
                }
            }
            "minimally-qualified" | "unqualified" | "component" => {}
            _ => return Err(invalid()),
        }
    }
    Ok(catalog)
}

/// Additional explicitly reviewed Unicode symbol sequences, one hex sequence
/// per line. This is not a parser for all UnicodeData.txt properties.
fn symbol_catalog(text: &str) -> io::Result<BTreeSet<String>> {
    let mut catalog = BTreeSet::new();
    for (index, line) in data_lines(text).enumerate() {
        if index >= MAX_ROWS || !catalog.insert(sequence(line)?) {
            return Err(invalid());
        }
    }
    Ok(catalog)
}

/// Convert a reviewed localized alias table into deterministic MXD1 source rows.
/// Alias fields: keyword TAB emoji|symbol TAB hex sequence TAB integer score.
/// Unknown/partial sequences, duplicate (keyword, surface) rows, malformed
/// scalars and control characters fail closed. No score is inferred from CLDR.
pub fn import(emoji_test: &str, symbols: &str, aliases: &str) -> io::Result<String> {
    if [emoji_test, symbols, aliases]
        .iter()
        .any(|source| source.len() > MAX_SOURCE_BYTES)
    {
        return Err(invalid());
    }
    let emoji = emoji_catalog(emoji_test)?;
    let symbols = symbol_catalog(symbols)?;
    let mut rows = BTreeMap::new();
    for (index, line) in aliases
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .enumerate()
    {
        if index >= MAX_ROWS {
            return Err(invalid());
        }
        let mut fields = line.split('\t');
        let keyword = fields.next().ok_or_else(invalid)?;
        let kind = fields.next().ok_or_else(invalid)?;
        let surface = sequence(fields.next().ok_or_else(invalid)?)?;
        let score: u32 = fields
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        if keyword.is_empty()
            || keyword.len() > 256
            || keyword.trim() != keyword
            || keyword.chars().any(char::is_control)
            || score > 1_000_000
            || fields.next().is_some()
        {
            return Err(invalid());
        }
        let valid = match kind {
            "emoji" => emoji.contains(&surface),
            "symbol" => symbols.contains(&surface),
            _ => false,
        };
        if !valid || rows.insert((keyword.to_owned(), surface), score).is_some() {
            return Err(invalid());
        }
    }
    let mut output = String::new();
    for ((keyword, surface), score) in rows {
        writeln!(&mut output, "symbol\t{keyword}\t{surface}\t{score}")
            .expect("writing to String cannot fail");
        if output.len() > MAX_RESOURCE_BYTES {
            return Err(invalid());
        }
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use moxu_core::lexicon::{Lexicon, Mode};

    #[test]
    fn deterministic_alias_rows_preserve_sequences_and_reject_invalid_sources() {
        let emoji = "1F469 200D 1F4BB ; fully-qualified # fixture\n2764 FE0F ; fully-qualified\n2764 ; unqualified\n1F3FB ; component\n";
        let symbols = "2605 # fixture\n2606\n";
        let aliases = "星星\tsymbol\t2605\t10\n愛心\temoji\t2764 FE0F\t20\n工程師\temoji\t1F469 200D 1F4BB\t30\n";
        let output = import(emoji, symbols, aliases).unwrap();
        let reversed = aliases.lines().rev().collect::<Vec<_>>().join("\n");
        assert_eq!(output, import(emoji, symbols, &reversed).unwrap());
        let lexicon = Lexicon::from_tsv(&output).unwrap();
        for (key, expected) in [("星星", "★"), ("愛心", "❤️"), ("工程師", "👩‍💻")] {
            assert_eq!(lexicon.lookup(Mode::Symbol, key, 1)[0].surface, expected);
        }
        for bad in [
            "愛心\temoji\t2764\t1",
            "膚色\temoji\t1F3FB\t1",
            "符號\tsymbol\t2604\t1",
            "錯\tsymbol\tD800\t1",
            "錯\tsymbol\t202E\t1",
            "錯\tsymbol\t000A\t1",
            "錯\tsymbol\t2605\t1000001",
            "星星\tsymbol\t2605\t1\n星星\tsymbol\t2605\t2",
        ] {
            assert!(import(emoji, symbols, bad).is_err(), "{bad}");
        }
    }
}

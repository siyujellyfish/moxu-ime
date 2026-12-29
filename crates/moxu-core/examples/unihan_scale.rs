//! Temporary full kMandarin feasibility probe; no Unicode data is distributed.
use moxu_core::lexicon::{Lexicon, Mode, MAX_RESOURCE_BYTES};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    hint::black_box,
    io::{Read, Write},
    time::Instant,
};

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

fn compile(source: &str, output: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut content = String::new();
    File::open(source)?
        .take(64 * 1024 * 1024 + 1)
        .read_to_string(&mut content)?;
    if content.len() > 64 * 1024 * 1024 {
        return Err("oversized data".into());
    }
    let mut seen = BTreeSet::new();
    let mut rows = BTreeMap::new();
    let mut total = 0usize;
    let mut regional = 0usize;
    let mut skipped = 0usize;
    for line in content.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let mut fields = line.split('\t');
        let Some(code) = fields.next() else { continue };
        if fields.next() != Some("kMandarin") {
            continue;
        }
        let mut readings = fields.next().ok_or("missing reading")?.split_whitespace();
        let first = readings.next().ok_or("empty reading")?;
        let second = readings.next();
        if readings.next().is_some() {
            return Err("unexpected readings".into());
        }
        let ch = char::from_u32(u32::from_str_radix(
            code.strip_prefix("U+").ok_or("missing U+")?,
            16,
        )?)
        .ok_or("invalid codepoint")?;
        if !seen.insert(ch) {
            return Err("duplicate codepoint".into());
        }
        total += 1;
        regional += usize::from(second.is_some());
        let Some((key, tone)) = normalize(second.unwrap_or(first)) else {
            skipped += 1;
            continue;
        };
        rows.insert((key.clone(), ch), ());
        rows.insert((format!("{key}{tone}"), ch), ());
    }
    if total != 44348 || regional != 101 || rows.len() != (total - skipped) * 2 {
        return Err("unexpected pinned corpus counts".into());
    }
    let mut tsv = String::new();
    for (key, ch) in rows.keys() {
        tsv.push_str(&format!("pinyin\t{key}\t{ch}\t0\n"));
    }
    let start = Instant::now();
    let lex = Lexicon::from_tsv(&tsv)?;
    let binary = lex.to_binary();
    let decoded = Lexicon::from_binary(&binary)?;
    if !lex.entries().eq(decoded.entries()) || decoded.entries().count() != rows.len() {
        return Err("roundtrip mismatch".into());
    }
    for e in decoded.entries() {
        let mut chars = e.surface.chars();
        let ch = chars.next().ok_or("empty surface")?;
        if chars.next().is_some()
            || !rows.contains_key(&(e.key.clone(), ch))
            || e.mode != Mode::Pinyin
            || e.score != 0
        {
            return Err("entry mismatch".into());
        }
    }
    File::create(output)?.write_all(&binary)?;
    let index = lex.index_binary();
    let indexed = Lexicon::from_indexed_binary(&binary, &index)?;
    if !lex.entries().eq(indexed.entries()) || lex.index_stats() != indexed.index_stats() {
        return Err("precompiled index mismatch".into());
    }
    File::create(format!("{output}.mxf"))?.write_all(&index)?;
    println!("precompiled_index_bytes={}", index.len());
    println!("source_records={total} regional_pairs={regional} unsupported={skipped} normalized={} rows={} binary_bytes={} compile_verify_ms={}",total-skipped,rows.len(),binary.len(),start.elapsed().as_millis());
    Ok(())
}

fn measure<F: FnMut(usize) -> usize>(name: &str, count: usize, mut f: F) {
    for i in 0..1000 {
        black_box(f(i));
    }
    let mut ns = Vec::with_capacity(count);
    let mut checksum = 0usize;
    for i in 0..count {
        let start = Instant::now();
        checksum = checksum.wrapping_add(black_box(f(i)));
        ns.push(start.elapsed().as_nanos());
    }
    ns.sort_unstable();
    println!(
        "{name} n={count} p50_ns={} p95_ns={} p99_ns={} max_ns={} checksum={checksum}",
        ns[count * 50 / 100 - 1],
        ns[count * 95 / 100 - 1],
        ns[count * 99 / 100 - 1],
        ns[count - 1]
    );
}

fn benchmark(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let start = Instant::now();
    let mut binary = Vec::new();
    File::open(path)?
        .take(MAX_RESOURCE_BYTES as u64 + 1)
        .read_to_end(&mut binary)?;
    let mut index = Vec::new();
    File::open(format!("{path}.mxf"))?
        .take(moxu_core::lexicon::MAX_INDEX_BYTES as u64 + 1)
        .read_to_end(&mut index)?;
    let lex = Lexicon::from_indexed_binary(&binary, &index)?;
    drop(index);
    drop(binary);
    println!("load_us={}", start.elapsed().as_micros());
    println!("fst_index={:?}", lex.index_stats());
    let mut groups = BTreeMap::<String, usize>::new();
    for e in lex.entries() {
        *groups.entry(e.key.clone()).or_default() += 1;
    }
    let keys: Vec<_> = groups.keys().cloned().collect();
    let prefixes: Vec<_> = keys
        .iter()
        .map(|key| &key[..1])
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if keys.is_empty() || prefixes.is_empty() {
        return Err("empty index".into());
    }
    let max_group = groups.values().copied().max().unwrap_or(0);
    let capped_groups = groups.values().filter(|&&n| n > 64).count();
    let capped_rows: usize = groups.values().map(|&n| n.saturating_sub(64)).sum();
    for key in &keys {
        let hits = lex.lookup(Mode::Pinyin, key, 64);
        if hits.len() != groups[key].min(64) || hits.iter().any(|e| e.key != *key) {
            return Err("lookup mismatch".into());
        }
    }
    println!("unique_keys={} max_group={max_group} capped_groups={capped_groups} omitted_rows_at_64={capped_rows}",keys.len());
    measure("exact", 20000, |i| {
        lex.lookup(Mode::Pinyin, black_box(&keys[i % keys.len()]), 16)
            .len()
    });
    measure("single_letter_prefix", 10000, |i| {
        lex.prefix(Mode::Pinyin, black_box(prefixes[i % prefixes.len()]), 16)
            .len()
    });
    measure("dag_two_keys", 10000, |i| {
        let raw = format!("{}{}", keys[i % keys.len()], keys[(i + 1) % keys.len()]);
        lex.best_path(Mode::Pinyin, black_box(&raw))
            .map_or(0, |p| p.text.len())
    });
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    match args.as_slice() {
        [_, cmd, source, output] if cmd == "compile" => compile(source, output),
        [_, cmd, path] if cmd == "benchmark" => benchmark(path),
        _ => Err("usage: unihan_scale compile SOURCE OUTPUT | benchmark BINARY".into()),
    }
}

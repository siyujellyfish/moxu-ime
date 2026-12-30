//! Explicit resource milestone only: verify actual compiled shards and
//! measure the production-facing worker, not the historical single trie.
use moxu_core::{
    input::{Eligibility, InputMode},
    lexicon::Mode,
    phonetic::ZhuyinLayout,
    snapshot::CandidateSet,
};
use moxu_resources::{
    parse_digest,
    unihan_catalog::{Catalog, ShardWorker},
    Registry, VerifiedResource,
};
use std::{num::NonZeroU64, path::Path, time::Instant};

fn contains(set: &CandidateSet, expected: &str) -> bool {
    let mut offset = 0;
    loop {
        let Some(page) = set.page(set.stamp(), offset, 64) else {
            return false;
        };
        if page
            .items
            .iter()
            .any(|item| item.candidate().surface == expected && item.dictionary_id().is_some())
        {
            return true;
        }
        offset += page.items.len();
        if offset >= page.total || page.items.is_empty() {
            return false;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err("usage: unihan_catalog_scale ROOT CATALOG_SHA SOURCE_SHA NEW_REGISTRY".into());
    }
    let root = Path::new(&args[0]);
    let approved = parse_digest(args[1].to_str().ok_or("catalog digest")?)?;
    let source = parse_digest(args[2].to_str().ok_or("source digest")?)?;
    let catalog = Catalog::load(root, approved)?;
    if catalog.source_hash() != source {
        return Err("source identity mismatch".into());
    }
    let mut rows = 0;
    let mut bytes = 0;
    let mut supplementary = None;
    for shard in catalog.descriptors() {
        let start = Instant::now();
        let resource = catalog
            .load_for_key(root, shard.mode, &shard.first_key)?
            .ok_or("first key not routed")?;
        drop(resource);
        let dir = root.join(&shard.id);
        let size = std::fs::metadata(dir.join("lexicon.mxd"))?.len()
            + std::fs::metadata(dir.join("lexicon.mxf"))?.len();
        bytes += size;
        rows += shard.rows;
        println!(
            "verified_shard={} rows={} binary_bytes={} validation_us={}",
            shard.id,
            shard.rows,
            size,
            start.elapsed().as_micros()
        );
        if supplementary.is_none() && shard.mode == Mode::Pinyin {
            let tsv = std::fs::read_to_string(dir.join("source.tsv"))?;
            for line in tsv.lines() {
                let mut fields = line.split('\t');
                let _ = fields.next();
                let key = fields.next().ok_or("key")?;
                let surface = fields.next().ok_or("surface")?;
                if surface.chars().any(|ch| u32::from(ch) > 0xffff) {
                    supplementary = Some((key.to_owned(), surface.to_owned()));
                    break;
                }
            }
        }
    }
    println!(
        "verified_shards={} verified_rows={rows} binary_bytes={bytes}",
        catalog.descriptors().len()
    );
    let registry = Registry::provision(Path::new(&args[3]))?;
    let mut worker = ShardWorker::open(root, approved, registry)?;
    let layout = ZhuyinLayout::default();
    let mut revision = 0u64;
    let mut query = |key: &str, mode| {
        revision += 1;
        worker.query(
            NonZeroU64::new(revision).expect("positive revision"),
            key,
            mode,
            &layout,
            Eligibility::Allowed,
        )
    };
    let cases = [
        ("ming4", InputMode::Pinyin, "命"),
        ("au/4", InputMode::Zhuyin, "命"),
        ("jin1", InputMode::Pinyin, "今"),
        ("rup ", InputMode::Zhuyin, "今"),
        ("nv3", InputMode::Pinyin, "女"),
        ("sm3", InputMode::Zhuyin, "女"),
    ];
    let start = Instant::now();
    let first = query(cases[0].0, cases[0].1)?;
    let cold_us = start.elapsed().as_micros();
    if !contains(&first, cases[0].2) {
        return Err("first lookup mismatch".into());
    }
    for (key, mode, expected) in cases {
        if !contains(&query(key, mode)?, expected) {
            return Err(format!("missing character {expected} for {key:?}").into());
        }
    }
    let (key, surface) = supplementary.ok_or("no supplementary-plane row")?;
    if !contains(&query(&key, InputMode::Pinyin)?, &surface) || surface.encode_utf16().count() != 2
    {
        return Err("supplementary lookup mismatch".into());
    }
    let mut durations = Vec::with_capacity(600);
    for _ in 0..100 {
        for (key, mode, expected) in cases {
            let start = Instant::now();
            let set = query(key, mode)?;
            durations.push(start.elapsed().as_nanos());
            if !contains(&set, expected) {
                return Err("repeated lookup mismatch".into());
            }
        }
    }
    durations.sort_unstable();
    println!(
        "first_query_us={cold_us} repeated_queries={} p50_ns={} p95_ns={} p99_ns={} supplementary_lookup=PASS",
        durations.len(),
        durations[299],
        durations[569],
        durations[593]
    );
    // Reopen cold parsed cache with the same durable generation ledger.
    drop(worker);
    let registry = Registry::open(Path::new(&args[3]))?;
    let mut worker = ShardWorker::open(root, approved, registry)?;
    let start = Instant::now();
    let loaded = worker.preload(InputMode::Auto)?;
    let preload_us = start.elapsed().as_micros();
    if !loaded || worker.cached_shards() != catalog.descriptors().len() {
        return Err("pinned catalog no longer fits preload capacity".into());
    }
    let start = Instant::now();
    let warmed = worker.query(
        NonZeroU64::new(1).expect("positive revision"),
        cases[0].0,
        cases[0].1,
        &layout,
        Eligibility::Allowed,
    )?;
    let preloaded_query_us = start.elapsed().as_micros();
    if !contains(&warmed, cases[0].2) || warmed.stamp().generation != first.stamp().generation {
        return Err("preloaded result or generation mismatch".into());
    }
    println!(
        "preload_us={preload_us} preloaded_shards={} preloaded_first_query_us={preloaded_query_us}",
        worker.cached_shards()
    );
    drop(worker);
    // Paired warm-cache staging measurements, not cold disk I/O or
    // zero-copy measurements. Alternate order on every repetition.
    let mut normal = Vec::new();
    let mut mapped = Vec::new();
    for shard in catalog.descriptors() {
        let dir = root.join(&shard.id);
        for round in 0..8 {
            for use_mapping in [round % 2 == 0, round % 2 != 0] {
                let start = Instant::now();
                let resource = if use_mapping {
                    VerifiedResource::load_dir_mapped(&dir, shard.manifest_hash)?
                } else {
                    VerifiedResource::load_dir(&dir, shard.manifest_hash)?
                };
                let elapsed = start.elapsed().as_micros();
                // Both paths verify the same approved manifest, hashes and
                // FST structure; drop between loads, outside measured time.
                drop(resource);
                if use_mapping {
                    mapped.push(elapsed);
                } else {
                    normal.push(elapsed);
                }
            }
        }
    }
    for (label, mut durations) in [("read", normal), ("mapped-copy", mapped)] {
        durations.sort_unstable();
        let n = durations.len();
        if n == 0 {
            return Err("empty staging measurement".into());
        }
        println!(
            "STAGING_LOAD policy={label} samples={n} p50_us={} p95_us={}",
            durations[n.div_ceil(2) - 1],
            durations[(95 * n).div_ceil(100) - 1]
        );
    }
    println!("Formal Unicode shard worker scale regression: PASS");
    Ok(())
}

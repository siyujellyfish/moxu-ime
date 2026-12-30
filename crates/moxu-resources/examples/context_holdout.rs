//! Development-only paired evaluation on the corpus holdout, not a
//! product accuracy test. Only uniquely romanized word tokens are eligible.
use moxu_core::{
    input::{Eligibility, InputMode},
    language::{Context, ContextModel},
    lexicon::{Lexicon, Mode, MAX_RESOURCE_BYTES},
    phonetic::ZhuyinLayout,
    snapshot::CandidateSet,
};
use moxu_resources::{
    context::{VerifiedContext, MAX_SOURCE_BYTES},
    parse_digest, sha256,
    unihan_catalog::{ShardWorker, WorkerRefinement},
    Manifest, Registry,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    num::NonZeroU64,
    path::Path,
    time::Instant,
};

const MAX_CASES: usize = 256;

fn bounded(path: &Path, cap: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(cap as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > cap {
        return Err("input exceeds bound".into());
    }
    Ok(bytes)
}

#[derive(Default)]
struct Metrics {
    top1: usize,
    top9: usize,
    found: usize,
    incomplete: usize,
    reciprocal_ppm: u64,
    durations: Vec<u128>,
}

fn evaluate(
    worker: &mut ShardWorker,
    cases: &[(String, String)],
    revision: &mut u64,
) -> Result<Metrics, Box<dyn std::error::Error>> {
    let layout = ZhuyinLayout::default();
    let model = ContextModel::default();
    let context = Context::default();
    let english = BTreeSet::new();
    let mut metrics = Metrics::default();
    for (key, expected) in cases {
        *revision += 1;
        let start = Instant::now();
        let refined = worker.query_refined(
            NonZeroU64::new(*revision).ok_or("revision")?,
            key,
            InputMode::Pinyin,
            &layout,
            Eligibility::Allowed,
            WorkerRefinement {
                english: &english,
                model: &model,
                context: &context,
            },
        )?;
        metrics.durations.push(start.elapsed().as_nanos());
        metrics.incomplete += usize::from(!refined.refinement_complete);
        if let Some(rank) = rank(&refined.candidates, expected) {
            metrics.found += 1;
            metrics.top1 += usize::from(rank == 1);
            metrics.top9 += usize::from(rank <= 9);
            metrics.reciprocal_ppm += 1_000_000 / rank as u64;
        }
    }
    Ok(metrics)
}

fn rank(set: &CandidateSet, expected: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(page) = set.page(set.stamp(), offset, 64) {
        if let Some(index) = page
            .items
            .iter()
            .position(|item| item.candidate().surface == expected)
        {
            return Some(offset + index + 1);
        }
        offset += page.items.len();
        if offset >= page.total || page.items.is_empty() {
            break;
        }
    }
    None
}

// The original regression cases are not a random holdout. Report them
// separately, with the actual bound model, without inflating its metrics.
fn original_probes(
    policy: &str,
    worker: &mut ShardWorker,
    revision: &mut u64,
) -> Result<(), Box<dyn std::error::Error>> {
    let layout = ZhuyinLayout::default();
    let model = ContextModel::default();
    let context = Context::default();
    let english = BTreeSet::new();
    for (key, mode, expected) in [
        ("ripu", InputMode::Zhuyin, "今"),
        ("tianyuluhua", InputMode::Pinyin, "天雨路滑"),
    ] {
        *revision += 1;
        let refined = worker.query_refined(
            NonZeroU64::new(*revision).ok_or("revision")?,
            key,
            mode,
            &layout,
            Eligibility::Allowed,
            WorkerRefinement {
                english: &english,
                model: &model,
                context: &context,
            },
        )?;
        let set = &refined.candidates;
        let page = set.page(set.stamp(), 0, 1).ok_or("probe page")?;
        let first = page.items.first().ok_or("probe literal fallback")?;
        let found = rank(set, expected);
        println!(
            "CONTEXT_PROBE policy={policy} key={key} expected={expected} rank={found:?} top1={} complete={}",
            first.candidate().surface,
            refined.refinement_complete
        );
    }
    Ok(())
}

fn report(label: &str, mut metrics: Metrics) {
    let n = metrics.durations.len();
    metrics.durations.sort_unstable();
    println!(
        "CONTEXT_EVAL policy={label} cases={n} top1={} top9={} found={} incomplete={} mrr_ppm={} p95_ns={}",
        metrics.top1, metrics.top9, metrics.found, metrics.incomplete,
        metrics.reciprocal_ppm / n as u64,
        metrics.durations[(95 * n).div_ceil(100) - 1]
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 10 {
        return Err("usage: context_holdout CATALOG CATALOG_SHA WORD_PACK WORD_SHA WORD_TSV HOLDOUT HOLDOUT_SHA MODEL MODEL_SHA NEW_REGISTRY".into());
    }
    let catalog = parse_digest(args[1].to_str().ok_or("catalog digest")?)?;
    let words = parse_digest(args[3].to_str().ok_or("word digest")?)?;
    let word_tsv = bounded(Path::new(&args[4]), MAX_RESOURCE_BYTES)?;
    let manifest = bounded(
        &Path::new(&args[2]).join("manifest.mxr"),
        moxu_resources::MAX_MANIFEST_BYTES,
    )?;
    if sha256(&manifest)? != words
        || Manifest::parse(&manifest)?.source_hash() != sha256(&word_tsv)?
    {
        return Err("word source identity mismatch".into());
    }
    let lexicon = Lexicon::from_tsv(std::str::from_utf8(&word_tsv)?)?;
    let mut keys = BTreeMap::<&str, BTreeSet<&str>>::new();
    for row in lexicon
        .entries()
        .filter(|row| row.mode == Mode::Pinyin && row.key.bytes().all(|b| b.is_ascii_lowercase()))
    {
        keys.entry(&row.surface).or_default().insert(&row.key);
    }
    let holdout = bounded(Path::new(&args[5]), MAX_SOURCE_BYTES)?;
    if sha256(&holdout)? != parse_digest(args[6].to_str().ok_or("holdout digest")?)? {
        return Err("holdout identity mismatch".into());
    }
    let mut eligible = Vec::new();
    let mut total = 0;
    let mut excluded = 0;
    for line in std::str::from_utf8(&holdout)?.lines() {
        total += 1;
        let mut key = String::new();
        let mut expected = String::new();
        let mut valid = true;
        for token in line.split('\t') {
            let Some(readings) = keys.get(token) else {
                valid = false;
                break;
            };
            if readings.len() != 1 {
                valid = false;
                break;
            }
            key.push_str(readings.first().ok_or("reading")?);
            expected.push_str(token);
        }
        if valid && (1..=64).contains(&key.len()) {
            eligible.push((key, expected));
        } else {
            excluded += 1;
        }
    }
    // Hash ordering avoids just choosing the earliest source IDs. Keep
    // exactly the same cases for both policies.
    let mut ordered = Vec::with_capacity(eligible.len());
    for case in eligible {
        ordered.push((sha256(case.1.as_bytes())?, case));
    }
    ordered.sort_unstable();
    let eligible_count = ordered.len();
    let cases: Vec<_> = ordered
        .into_iter()
        .take(MAX_CASES)
        .map(|(_, case)| case)
        .collect();
    if cases.is_empty() {
        return Err("no eligible holdout cases".into());
    }
    println!(
        "CONTEXT_HOLDOUT rows={total} excluded={excluded} eligible={eligible_count} evaluated={}",
        cases.len()
    );
    let model_hash = parse_digest(args[8].to_str().ok_or("model digest")?)?;
    let model = VerifiedContext::load(Path::new(&args[7]), model_hash)?;
    let registry = Registry::provision(Path::new(&args[9]))?;
    let mut worker = ShardWorker::open(Path::new(&args[0]), catalog, registry)?
        .with_words_and_cost(Path::new(&args[2]), words, 1028)?;
    if !worker.preload(InputMode::Auto)? {
        return Err("preload capacity".into());
    }
    let mut revision = 0;
    report("unigram", evaluate(&mut worker, &cases, &mut revision)?);
    original_probes("unigram", &mut worker, &mut revision)?;
    let mut worker = worker.with_context(model)?;
    report("context", evaluate(&mut worker, &cases, &mut revision)?);
    original_probes("context", &mut worker, &mut revision)?;
    Ok(())
}

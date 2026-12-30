//! Explicit combined real-corpus milestone. Measure candidate presence/rank
//! without confusing a few representative queries with language accuracy.
use moxu_core::{
    input::{Eligibility, InputMode, Origin},
    language::{Context, ContextModel},
    phonetic::ZhuyinLayout,
    snapshot::CandidateSet,
};
use moxu_resources::{
    parse_digest,
    unihan_catalog::{ShardWorker, WorkerRefinement},
    Registry,
};
use std::{collections::BTreeSet, num::NonZeroU64, path::Path, time::Instant};

fn rank(set: &CandidateSet, expected: &str, dictionary: bool) -> Option<usize> {
    let mut offset = 0;
    loop {
        let page = set.page(set.stamp(), offset, 64)?;
        if let Some(position) = page.items.iter().position(|item| {
            item.candidate().surface == expected && (!dictionary || item.dictionary_id().is_some())
        }) {
            return Some(offset + position + 1);
        }
        offset += page.items.len();
        if offset >= page.total || page.items.is_empty() {
            return None;
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 5 {
        return Err(
            "usage: combined_pack_smoke CATALOG_ROOT CATALOG_SHA WORD_ROOT WORD_SHA NEW_REGISTRY"
                .into(),
        );
    }
    let catalog = parse_digest(args[1].to_str().ok_or("catalog digest")?)?;
    let words = parse_digest(args[3].to_str().ok_or("word digest")?)?;
    let start = Instant::now();
    let registry = Registry::provision(Path::new(&args[4]))?;
    let mut worker = ShardWorker::open(Path::new(&args[0]), catalog, registry)?
        .with_words_and_cost(Path::new(&args[2]), words, 1028)?;
    if !worker.preload(InputMode::Auto)? {
        return Err("combined catalog no longer fits preload".into());
    }
    println!(
        "COMBINED_READY startup_us={} shards={}",
        start.elapsed().as_micros(),
        worker.cached_shards()
    );

    let layout = ZhuyinLayout::default();
    let model = ContextModel::default();
    let context = Context::default();
    let english = BTreeSet::from(["hello".to_owned()]);
    let options = || WorkerRefinement {
        english: &english,
        model: &model,
        context: &context,
    };
    let mut sequence = 0u64;
    let mut revision = || {
        sequence += 1;
        NonZeroU64::new(sequence).expect("bounded revision")
    };
    let exact_cases = [
        ("au/", InputMode::Zhuyin, "命"),
        ("ming", InputMode::Pinyin, "命"),
        ("yin2hang2", InputMode::Pinyin, "銀行"),
        ("up6c;6", InputMode::Zhuyin, "銀行"),
    ];
    let mut timings = Vec::with_capacity(400);
    for round in 0..100 {
        for (key, mode, expected) in exact_cases {
            let start = Instant::now();
            let set = worker.query(revision(), key, mode, &layout, Eligibility::Allowed)?;
            timings.push(start.elapsed().as_nanos());
            let found = rank(&set, expected, true)
                .ok_or_else(|| format!("missing exact candidate {expected} for {key:?}"))?;
            if round == 0 {
                let page = set.page(set.stamp(), 0, 1).ok_or("page")?;
                println!(
                    "COMBINED_EXACT key={key:?} expected={expected} rank={found} top1={} total={}",
                    page.items[0].candidate().surface,
                    page.total
                );
            }
        }
    }
    timings.sort_unstable();
    println!(
        "COMBINED_EXACT_TIMING queries={} p50_ns={} p95_ns={} p99_ns={}",
        timings.len(),
        timings[199],
        timings[379],
        timings[395]
    );
    // Report actual rank and completion for the original scenarios; absence
    // is a recorded linguistic gap, not a successful expected-text assertion.
    for (key, mode, expected) in [
        ("ripu", InputMode::Zhuyin, "今"),
        ("ripu", InputMode::Zhuyin, "今"),
        ("tianyuluhua", InputMode::Pinyin, "天雨路滑"),
        ("Hello", InputMode::Auto, "Hello"),
    ] {
        let start = Instant::now();
        let refined = worker.query_refined(
            revision(),
            key,
            mode,
            &layout,
            Eligibility::Allowed,
            options(),
        )?;
        let elapsed = start.elapsed().as_micros();
        let set = &refined.candidates;
        let page = set.page(set.stamp(), 0, 1).ok_or("page")?;
        let top = page.items.first().ok_or("missing literal fallback")?;
        let found = rank(set, expected, false);
        println!("COMBINED_REFINED key={key:?} expected={expected} rank={found:?} top1={} origin={:?} complete={} query_us={elapsed}", top.candidate().surface, top.candidate().origin, refined.refinement_complete);
        if key == "Hello"
            && (top.candidate().surface != expected || top.candidate().origin != Origin::Literal)
        {
            return Err("known English literal priority regression".into());
        }
    }
    let denied = worker.query_personalized(
        revision(),
        "ming",
        InputMode::Pinyin,
        &layout,
        Eligibility::Sensitive,
        &mut |_| panic!("sensitive query consulted learning"),
    )?;
    if denied
        .page(denied.stamp(), 0, 1)
        .ok_or("denied page")?
        .total
        != 0
    {
        return Err("sensitive query produced candidates".into());
    }
    println!("Combined pinned resource worker exact/English/privacy: PASS; refined linguistic ranks reported separately");
    Ok(())
}

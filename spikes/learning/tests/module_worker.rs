//! Real SQLite -> verified shard worker -> unified candidate snapshots.
#![cfg(windows)]
use moxu_core::{
    input::{Eligibility, InputMode, Origin},
    language::{Context as LanguageContext, ContextModel},
    phonetic::ZhuyinLayout,
};
use moxu_learning_spike::{
    ranking::{CommitOutcome, CommitPolicy},
    Context, Learning,
};
use moxu_resources::{
    compile_indexed, hex, sha256,
    unihan_catalog::{ShardWorker, WorkerRefinement},
    Digest, Registry,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    num::NonZeroU64,
    path::Path,
};

fn stage(path: &Path, text: &str) -> Digest {
    let pack = compile_indexed(text.as_bytes(), "1", "original-fixture", "MIT").unwrap();
    std::fs::create_dir(path).unwrap();
    let manifest = pack.manifest.encode();
    std::fs::write(path.join("manifest.mxr"), &manifest).unwrap();
    std::fs::write(path.join("lexicon.mxd"), &pack.rows).unwrap();
    std::fs::write(path.join("lexicon.mxf"), &pack.index).unwrap();
    sha256(manifest.as_bytes()).unwrap()
}

#[test]
fn confirmed_module_rows_promote_and_symbols_keep_identity() {
    let root = std::env::temp_dir().join(format!("moxu-module-learning-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let pinyin = stage(&root.join("pinyin-0000"), "pinyin\ti\t一\t20\n");
    let zhuyin = stage(&root.join("zhuyin-0001"), "zhuyin\ti\t喔\t19\n");
    let symbols = stage(&root.join("symbols"), "symbol\t喔\t👩‍💻\t10\n");
    let text = format!(
        "MXU1\nsource_sha256={}\nshards=2\npinyin-0000\tpinyin\ti\ti\t1\t{}\nzhuyin-0001\tzhuyin\ti\ti\t1\t{}\n",
        hex(&[8; 32]), hex(&pinyin), hex(&zhuyin)
    );
    std::fs::write(root.join("catalog.mxu"), &text).unwrap();
    let catalog = sha256(text.as_bytes()).unwrap();
    let path = root.join("registry");
    let registry = Registry::provision(&path).unwrap();
    let plain = ShardWorker::open(&root, catalog, registry).unwrap();
    let plain_generation = plain.generation();
    drop(plain);
    let mut worker = ShardWorker::open_with_symbols(
        &root,
        catalog,
        Registry::open(&path).unwrap(),
        &root.join("symbols"),
        symbols,
    )
    .unwrap();
    assert_ne!(worker.generation(), plain_generation);
    let layout = ZhuyinLayout::default();
    let model = ContextModel::default();
    let context = LanguageContext::default();
    let english = BTreeSet::new();
    let options = || WorkerRefinement {
        english: &english,
        model: &model,
        context: &context,
    };
    let revision = |n| NonZeroU64::new(n).unwrap();
    let mut db = Learning::open(&root.join("learn.sqlite")).unwrap();
    let mut target = None;
    for rev in 1..=2 {
        let set = worker
            .query_refined(
                revision(rev),
                "i",
                InputMode::Auto,
                &layout,
                Eligibility::Allowed,
                options(),
            )
            .unwrap()
            .candidates;
        let stamp = set.stamp();
        let page = set.page(stamp, 0, 9).unwrap();
        assert_eq!(page.items[0].candidate().surface, "一");
        let index = page
            .items
            .iter()
            .position(|item| item.candidate().surface == "喔")
            .unwrap();
        target = page.items[index].dictionary_id();
        let symbol = page
            .items
            .iter()
            .find(|item| item.candidate().origin == Origin::Symbol)
            .unwrap();
        assert_eq!(symbol.candidate().surface, "👩‍💻");
        assert_ne!(
            symbol.dictionary_id().unwrap().generation,
            target.unwrap().generation
        );
        let policy = CommitPolicy {
            stamp,
            enabled: true,
            eligibility: Eligibility::Allowed,
            day: 100,
        };
        assert!(db
            .confirm_reservation(
                set.reserve(stamp, index).unwrap(),
                policy,
                policy,
                CommitOutcome::Applied
            )
            .unwrap());
    }
    let mut clock = 100;
    let mut calls = BTreeMap::new();
    let mut provider = |generation: std::num::NonZeroU32| {
        *calls.entry(generation).or_insert(0) += 1;
        let scores = db
            .scores(true, Context::Allowed, generation.get(), 100, &mut clock)
            .map_err(|_| io::Error::other("scores"))?;
        scores
            .map(|scores| {
                scores
                    .personalization(generation, clock)
                    .map_err(|_| io::Error::other("weights"))
            })
            .transpose()
    };
    let set = worker
        .query_refined_personalized(
            revision(3),
            "i",
            InputMode::Auto,
            &layout,
            Eligibility::Allowed,
            (options(), &mut provider),
        )
        .unwrap()
        .candidates;
    let page = set.page(set.stamp(), 0, 9).unwrap();
    assert_eq!(page.items[0].dictionary_id(), target);
    assert_eq!(page.items[0].candidate().surface, "喔");
    assert_eq!(page.items[0].candidate().score, 21);
    assert_eq!(page.items[1].candidate().score, 20);
    assert_eq!(calls.len(), 3);
    assert!(calls.values().all(|&n| n == 1));
    let denied = worker
        .query_personalized(
            revision(4),
            "i",
            InputMode::Auto,
            &layout,
            Eligibility::Sensitive,
            &mut |_| panic!("denied query read scores"),
        )
        .unwrap();
    assert_eq!(denied.page(denied.stamp(), 0, 9).unwrap().total, 0);
    let mut wrong = |_| {
        Ok(Some(
            moxu_core::snapshot::Personalization::new(plain_generation, []).unwrap(),
        ))
    };
    assert!(worker
        .query_personalized(
            revision(5),
            "i",
            InputMode::Auto,
            &layout,
            Eligibility::Allowed,
            &mut wrong
        )
        .is_err());
    drop(worker);
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

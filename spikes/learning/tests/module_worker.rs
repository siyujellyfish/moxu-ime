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

// Separate resource residency checkpoint: actual verified loader and SQLite
// with original tiny fixture packs, not the full production resource corpus.
// Ordinary tests never load or download a translation model.
#[test]
#[ignore = "requires the isolated native research profile and same-host reference"]
fn resident_modules_and_isolated_nmt() {
    use moxu_core::{
        nmt::{Context as NmtContext, Outcome, Sensitivity},
        translation::Direction,
    };
    use moxu_ipc_spike::{
        nmt_service::{Installation, NmtService},
        nmt_supervisor::State,
    };
    use moxu_resources::{
        nmt::RuntimePin,
        parse_digest,
        unihan_catalog::{PinnedResource, WorkerBundle},
    };
    use std::{
        env, thread,
        time::{Duration, Instant},
    };

    let required = |name: &str| env::var(name).expect("missing native fixture setting");
    assert_eq!(required("CI"), "true");
    assert_eq!(required("RUNNER_OS"), "Windows");
    assert_eq!(required("RUNNER_ARCH"), "X64");
    let root = env::temp_dir().join(format!("moxu-native-resident-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    // Only remove our newly created fixture directory after locals drop.
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let pinned = match env::var("MOXU_NATIVE_RESIDENT_ROOT") {
        Ok(path) => {
            let path = std::path::PathBuf::from(path);
            assert!(path.is_absolute() && path.is_dir());
            Some(path)
        }
        Err(env::VarError::NotPresent) => None,
        Err(_) => panic!("invalid resident bundle path"),
    };
    let scope = if pinned.is_some() {
        "pinned_modules"
    } else {
        "fixture_modules"
    };
    let (catalog_path, catalog, words, symbols, context_digest) =
        if let Some(path) = &pinned {
            (
                path.join("catalog"),
                parse_digest("eebfdeabaaf2d6020a2045cd74038ab1e08b0cb5e8a1a79cbeea43b0764255ff")
                    .unwrap(),
                parse_digest("58a73369bcd86c5144c94c655e30da2ea45bcfee3c415c977ba36acccde4e6eb")
                    .unwrap(),
                parse_digest("d9ad79806737142a032c084450019f0e6432a00a3820e23451ca87f5b99cb539")
                    .unwrap(),
                parse_digest("726d15e9bc1bab5db39d1c1b8b609fb73346a0c95d407761f3ac6d795af0cd10")
                    .unwrap(),
            )
        } else {
            let pinyin = stage(&root.join("pinyin-0000"), "pinyin\ti\t一\t20\n");
            let zhuyin = stage(&root.join("zhuyin-0001"), "zhuyin\ti\t喔\t19\n");
            let symbols = stage(&root.join("symbols"), "symbol\t喔\t★\t10\n");
            let (word_rows, _) = moxu_resources::words::import("安安\tan1 an1\n", "安安\t128\n").unwrap();
            let words = stage(&root.join("words"), &word_rows);
            let text = format!(
                "MXU1\nsource_sha256={}\nshards=2\npinyin-0000\tpinyin\ti\ti\t1\t{}\nzhuyin-0001\tzhuyin\ti\ti\t1\t{}\n",
                hex(&[8; 32]),
                hex(&pinyin),
                hex(&zhuyin)
            );
            std::fs::write(root.join("catalog.mxu"), &text).unwrap();
            let catalog = sha256(text.as_bytes()).unwrap();
            let (table, _) = moxu_resources::context::compile("一\t喔\n一\t喔\n").unwrap();
            let context_path = root.join("context.tsv");
            std::fs::write(&context_path, &table).unwrap();
            let context_digest = sha256(table.as_bytes()).unwrap();
            (root.clone(), catalog, words, symbols, context_digest)
        };
    let resource_root = pinned.as_ref().unwrap_or(&root);
    let words_path = resource_root.join("words");
    let symbols_path = resource_root.join("symbols");
    let context_path = resource_root.join("context.tsv");
    let (key, mode, wanted, shards, word_cost) = if pinned.is_some() {
        ("ming4", InputMode::Pinyin, "命", 4, 1028)
    } else {
        ("i", InputMode::Auto, "喔", 2, 0)
    };
    let mut worker = ShardWorker::open_bundle(
        WorkerBundle {
            catalog: PinnedResource {
                path: &catalog_path,
                digest: catalog,
            },
            words: PinnedResource {
                path: &words_path,
                digest: words,
            },
            symbols: PinnedResource {
                path: &symbols_path,
                digest: symbols,
            },
            context: PinnedResource {
                path: &context_path,
                digest: context_digest,
            },
            word_cost,
            preload: Some(InputMode::Auto),
        },
        Registry::provision(&root.join("registry")).unwrap(),
    )
    .unwrap();
    assert_eq!(worker.cached_shards(), shards);
    let layout = ZhuyinLayout::default();
    let mut db = Learning::open(&root.join("learn.sqlite")).unwrap();
    let revision = |value| NonZeroU64::new(value).unwrap();
    let candidates = worker
        .query(
            revision(1),
            key,
            mode,
            &layout,
            Eligibility::Allowed,
        )
        .unwrap();
    let stamp = candidates.stamp();
    // Locate the known candidate across bounded pages, not just the top 9.
    let mut offset = 0;
    let (index, row) = loop {
        let page = candidates.page(stamp, offset, 64).unwrap();
        if let Some((index, row)) = page.items.iter().enumerate().find_map(|(index, item)| {
            (item.candidate().surface == wanted)
                .then(|| item.dictionary_id().map(|row| (offset + index, row)))
                .flatten()
        }) {
            break (index, row);
        }
        offset += page.items.len();
        assert!(offset < page.total && !page.items.is_empty());
    };
    let policy = CommitPolicy {
        stamp,
        enabled: true,
        eligibility: Eligibility::Allowed,
        day: 100,
    };
    assert!(db
        .confirm_reservation(
            candidates.reserve(stamp, index).unwrap(),
            policy,
            policy,
            CommitOutcome::Applied,
        )
        .unwrap());
    let learned = moxu_learning_spike::CandidateId {
        generation: row.generation.get(),
        id: row.row.get(),
    };
    let score = db.score(true, Context::Allowed, learned, 100).unwrap();
    assert_eq!(score, 1);
    let direction_name = required("MOXU_NATIVE_DIRECTION");
    let direction = match direction_name.as_str() {
        "zh-Hant-en" => Direction::ZhEn,
        "en-zh-Hant" => Direction::EnZh,
        _ => panic!("unexpected native direction"),
    };
    let exe = required("MOXU_NATIVE_EXE");
    let mut service = NmtService::new(Installation {
        runtime: Path::new(&exe).parent().unwrap().to_owned(),
        models: required("MOXU_NATIVE_MODELS").into(),
        executable: RuntimePin {
            bytes: required("MOXU_NATIVE_EXE_BYTES").parse().unwrap(),
            hash: parse_digest(&required("MOXU_NATIVE_EXE_SHA256")).unwrap(),
        },
        library: RuntimePin {
            bytes: required("MOXU_NATIVE_DLL_BYTES").parse().unwrap(),
            hash: parse_digest(&required("MOXU_NATIVE_DLL_SHA256")).unwrap(),
        },
        appcontainer_sid: required("MOXU_NATIVE_APPCONTAINER_SID"),
    });
    let reference = std::fs::read_to_string(required("MOXU_NATIVE_REFERENCE")).unwrap();
    let mut expected = reference
        .lines()
        .filter(|line| line.starts_with("OUTPUT\t"));
    let host = NmtContext {
        session: 1,
        revision: 2,
        generation: 3,
        enabled: true,
        focused: true,
        sensitivity: Sensitivity::Normal,
    };
    let mut samples = 0_u64;
    let mut max_ws = 0_u64;
    let mut max_private = 0_u64;
    let mut peak = (0_u64, 0_u64);
    let mut query_revision = 1_u64;
    let mut clock = 100;
    for (index, line) in include_str!("../../nmt-benchmark/corpus.tsv")
        .lines()
        .take(2)
        .enumerate()
    {
        let (zh, en) = line.split_once('\t').unwrap();
        let source = match direction {
            Direction::ZhEn => zh,
            Direction::EnZh => en,
        };
        let fields: Vec<_> = expected.next().unwrap().split('\t').collect();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[1].parse::<usize>().unwrap(), index);
        let deadline = Instant::now() + Duration::from_secs(3);
        let id = service
            .request(|| host, direction, source, deadline)
            .unwrap();
        loop {
            // Exercise the same resident verified dictionary and learning DB
            // while the real translation worker is alive. No NMT learning.
            query_revision += 1;
            let mut provider = |generation: std::num::NonZeroU32| {
                db.scores(true, Context::Allowed, generation.get(), 100, &mut clock)
                    .map_err(|_| io::Error::other("scores"))?
                    .map(|scores| {
                        scores
                            .personalization(generation, clock)
                            .map_err(|_| io::Error::other("weights"))
                    })
                    .transpose()
            };
            let set = worker
                .query_personalized(
                    revision(query_revision),
                    key,
                    mode,
                    &layout,
                    Eligibility::Allowed,
                    &mut provider,
                )
                .unwrap();
            let mut offset = 0;
            loop {
                let page = set.page(set.stamp(), offset, 64).unwrap();
                if page.items.iter().any(|item| item.dictionary_id() == Some(row)) {
                    break;
                }
                offset += page.items.len();
                assert!(offset < page.total && !page.items.is_empty());
            }
            let sample = service.memory_sample().unwrap().unwrap();
            samples += 1;
            let ws = sample.parent_ws + sample.worker_ws;
            if ws > max_ws {
                max_ws = ws;
                peak = (sample.parent_ws, sample.worker_ws);
            }
            max_private = max_private.max(sample.parent_private + sample.worker_private);
            if let Some(response) = service.poll(|| host).unwrap() {
                assert_eq!(response.identity().id, id);
                assert_eq!(response.outcome(), Outcome::Translated);
                assert!(
                    response.text() == fields[3],
                    "resident model parity mismatch"
                );
                break;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(2));
        }
    }
    assert!(samples >= 2 && peak.0 > 0 && peak.1 > 0);
    assert_eq!(
        db.score(true, Context::Allowed, learned, 100).unwrap(),
        score
    );
    service.cancel().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !service.try_reap().unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(service.state(), State::Empty);
    println!(
        "NATIVE_RESIDENT_MEMORY {direction_name} samples={samples} paired_ws_bytes={max_ws} paired_private_bytes={max_private} service_at_ws_peak={} worker_at_ws_peak={} scope={scope}",
        peak.0, peak.1
    );
    println!(
        "NATIVE_RESIDENT_PASS {direction_name} requests=2 modules=4 learning_unchanged=true reaped=true scope={scope}"
    );
    // A two-process excess already fails the engineering screen. A pass
    // cannot establish the full three-process product gate.
    if pinned.is_some() {
        assert!(max_ws <= 400_000_000, "resident pair exceeds product WS budget");
    }
}

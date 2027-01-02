//! Real SQLite -> verified shard worker -> unified candidate snapshots.
#![cfg(windows)]
use moxu_core::{
    input::{Eligibility, InputMode, Origin},
    language::{Context as LanguageContext, ContextModel},
    phonetic::ZhuyinLayout,
};
use moxu_ipc_spike::{
    query::{
        snapshot_page::{Request, Scope},
        snapshot_service::{Begin, Choice, Session},
    },
    selection::{Ack, Outcome, Receipt},
};
use moxu_learning_spike::{
    ranking::{CommitOutcome, CommitPolicy},
    Context, Learning,
};
use moxu_resources::{
    compile_indexed, hex, sha256,
    unihan_catalog::{PinnedResource, ShardWorker, WorkerBundle, WorkerRefinement},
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
    let mut service = Session::new(1, worker.generation()).unwrap();
    for rev in 1..=2 {
        let stamp = moxu_core::snapshot::Stamp {
            generation: worker.generation(),
            revision: revision(rev),
        };
        let scope = Scope {
            session: 1,
            stamp,
            presentation: rev,
        };
        let begin = Begin {
            scope,
            mode: InputMode::Auto,
            raw: "i".into(),
        };
        let id = (rev - 1) * 4 + 1;
        let response = service
            .dispatch(&begin.encode(id).unwrap(), Eligibility::Allowed, |query| {
                Ok(worker
                    .query_refined(
                        query.scope.stamp.revision,
                        &query.raw,
                        query.mode,
                        &layout,
                        Eligibility::Allowed,
                        options(),
                    )?
                    .candidates)
            })
            .unwrap();
        let meta = begin.accept(&response, id).unwrap();
        let request = Request {
            scope,
            offset: 0,
            limit: 9,
        };
        let response = service
            .dispatch(
                &request.encode(id + 1).unwrap(),
                Eligibility::Allowed,
                |_| panic!("paging must not query worker"),
            )
            .unwrap();
        let page =
            moxu_ipc_spike::query::snapshot_page::accept(&response, id + 1, request).unwrap();
        assert_eq!(meta.total, page.total);
        assert_eq!(page.rows[0].candidate.surface, "一");
        let index = page
            .rows
            .iter()
            .position(|item| item.candidate.surface == "喔")
            .unwrap();
        target = page.rows[index].dictionary_id;
        let symbol = page
            .rows
            .iter()
            .find(|item| item.candidate.origin == Origin::Symbol)
            .unwrap();
        assert_eq!(symbol.candidate.surface, "👩‍💻");
        assert_ne!(
            symbol.dictionary_id.unwrap().generation,
            target.unwrap().generation
        );
        let choice = Choice {
            scope,
            index: index as u32,
        };
        let (response, event) = service
            .control(&choice.encode(id + 2).unwrap(), Eligibility::Allowed)
            .unwrap();
        assert_eq!(
            Receipt::accept(&response, id + 2, id + 2).unwrap(),
            Receipt::Reserved
        );
        assert!(event.is_none());
        let policy = CommitPolicy {
            stamp,
            enabled: true,
            eligibility: Eligibility::Allowed,
            day: 100,
        };
        // Synthetic Applied report: actual TSF edit still belongs to M6.
        let ack = Ack {
            selection_id: id + 2,
            outcome: Outcome::Applied,
        };
        let (response, event) = service
            .control(&ack.encode(id + 3).unwrap(), Eligibility::Allowed)
            .unwrap();
        assert_eq!(
            Receipt::accept(&response, id + 3, id + 2).unwrap(),
            Receipt::Recorded
        );
        let confirmed = event.unwrap();
        assert_eq!(confirmed.outcome, Outcome::Applied);
        assert_eq!(confirmed.reservation.item().dictionary_id(), target);
        assert!(db
            .confirm_reservation(
                confirmed.reservation,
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

    // Extend the existing module fixture to exercise complete bundle startup,
    // persistent worker ownership across leases and service-owned learning.
    use moxu_learning_spike::service::{Lease, Runtime};
    let words = stage(&root.join("words"), "pinyin\tii\t一一\t30\n");
    let table = "一\t喔\t20\n";
    let context_path = root.join("context.tsv");
    std::fs::write(&context_path, table).unwrap();
    let words_path = root.join("words");
    let symbols_path = root.join("symbols");
    let bundle = WorkerBundle {
        catalog: PinnedResource {
            path: &root,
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
            digest: sha256(table.as_bytes()).unwrap(),
        },
        word_cost: 0,
        preload: Some(InputMode::Auto),
    };
    let database = root.join("learn.sqlite");
    let mut runtime =
        Runtime::open(bundle, Registry::open(&path).unwrap(), Some(&database)).unwrap();
    let generation = runtime.generation();
    use moxu_ipc_spike::query::settings_binding::{Binding, Store};
    let settings = std::sync::Arc::new(Store::default());
    let initial = b"schema = 1\nmode = 'auto'\norientation = 'horizontal'\npage_size = 9\nfont_size = 18\nlearning = true\ntranslation = false\n";
    assert!(settings.reload_bytes(initial).unwrap());
    let binding = Binding::capture(settings.clone()).unwrap();
    let lease = Lease::from_settings(&binding, 4, Eligibility::Allowed, true).unwrap();
    assert!(lease.learning);
    assert!(
        !Lease::from_settings(&binding, 4, Eligibility::Allowed, false)
            .unwrap()
            .learning
    );
    let scope = Scope {
        session: lease.session,
        stamp: moxu_core::snapshot::Stamp {
            generation,
            revision: revision(1),
        },
        presentation: 1,
    };
    let begin = Begin {
        scope,
        mode: lease.mode,
        raw: "i".into(),
    };
    {
        let mut conn = runtime.connect_bound(lease, &binding, &layout).unwrap();
        let reply = conn
            .dispatch(&begin.encode(1).unwrap(), lease, 100)
            .unwrap();
        let meta = begin.accept(&reply, 1).unwrap();
        assert!(meta.total > 1);
        // Existing aggregate counts survive reopening the verified bundle.
        assert_eq!(meta.rows[0].dictionary_id, target);
        let page = Request {
            scope,
            offset: 0,
            limit: 9,
        };
        conn.dispatch(&page.encode(2).unwrap(), lease, 100).unwrap();
        conn.dispatch(&Choice { scope, index: 0 }.encode(3).unwrap(), lease, 100)
            .unwrap();
        assert!(conn.pending_deadline().is_some());
        let ack = Ack {
            selection_id: 3,
            outcome: Outcome::Applied,
        };
        let changed = std::str::from_utf8(initial)
            .unwrap()
            .replace("learning = true", "learning = false");
        assert!(settings.reload_bytes(changed.as_bytes()).unwrap());
        assert!(conn.dispatch(&ack.encode(4).unwrap(), lease, 100).is_err());
        assert!(conn.pending_deadline().is_none());
        assert!(conn.dispatch(&ack.encode(5).unwrap(), lease, 100).is_err());
    }
    assert!(runtime.connect(lease, &layout).is_err());
    let denied = Lease {
        session: 5,
        eligibility: Eligibility::Sensitive,
        ..lease
    };
    assert!(runtime.connect(denied, &layout).is_err());
    let disabled_binding = Binding::capture(settings.clone()).unwrap();
    assert!(
        !Lease::from_settings(&disabled_binding, 5, Eligibility::Allowed, true)
            .unwrap()
            .learning
    );
    assert!(settings.reload_bytes(initial).unwrap());
    assert!(binding.current().is_err());
    assert!(disabled_binding.current().is_err());
    let binding = Binding::capture(settings.clone()).unwrap();
    let lease = Lease::from_settings(&binding, 5, Eligibility::Allowed, true).unwrap();
    let scope = Scope {
        session: 5,
        ..scope
    };
    {
        let mut conn = runtime.connect_bound(lease, &binding, &layout).unwrap();
        let begin = Begin { scope, ..begin };
        conn.dispatch(&begin.encode(1).unwrap(), lease, 100)
            .unwrap();
        let page = Request {
            scope,
            offset: 0,
            limit: 9,
        };
        conn.dispatch(&page.encode(2).unwrap(), lease, 100).unwrap();
        let receipt = conn
            .dispatch(&Choice { scope, index: 0 }.encode(3).unwrap(), lease, 100)
            .unwrap();
        assert_eq!(Receipt::accept(&receipt, 3, 3).unwrap(), Receipt::Reserved);
        let ack = Ack {
            selection_id: 3,
            outcome: Outcome::Applied,
        };
        let receipt = conn.dispatch(&ack.encode(4).unwrap(), lease, 100).unwrap();
        assert_eq!(Receipt::accept(&receipt, 4, 3).unwrap(), Receipt::Recorded);
        assert!(conn.dispatch(&ack.encode(5).unwrap(), lease, 100).is_err());
    }
    assert!(runtime.connect(lease, &layout).is_err());
    // A disabled lease must not read or increment the learned count.
    let disabled = Lease {
        session: 6,
        learning: false,
        ..lease
    };
    let scope = Scope {
        session: 6,
        ..scope
    };
    {
        let mut conn = runtime.connect(disabled, &layout).unwrap();
        let begin = Begin {
            scope,
            mode: disabled.mode,
            raw: "i".into(),
        };
        let response = conn
            .dispatch(&begin.encode(1).unwrap(), disabled, 100)
            .unwrap();
        assert_eq!(
            begin.accept(&response, 1).unwrap().rows[0]
                .candidate
                .surface,
            "一"
        );
        let page = Request {
            scope,
            offset: 0,
            limit: 9,
        };
        let response = conn
            .dispatch(&page.encode(2).unwrap(), disabled, 100)
            .unwrap();
        let page = moxu_ipc_spike::query::snapshot_page::accept(&response, 2, page).unwrap();
        let index = page
            .rows
            .iter()
            .position(|row| row.dictionary_id == target)
            .unwrap() as u32;
        conn.dispatch(&Choice { scope, index }.encode(3).unwrap(), disabled, 100)
            .unwrap();
        let ack = Ack {
            selection_id: 3,
            outcome: Outcome::Applied,
        };
        conn.dispatch(&ack.encode(4).unwrap(), disabled, 100)
            .unwrap();
    }
    drop(runtime);
    // Missing or unapproved module: no partial Runtime or new database.
    let absent = root.join("must-not-exist.sqlite");
    assert!(Runtime::open(
        WorkerBundle {
            context: PinnedResource {
                digest: [0; 32],
                ..bundle.context
            },
            ..bundle
        },
        Registry::open(&path).unwrap(),
        Some(&absent),
    )
    .is_err());
    assert!(!absent.exists());
    let mut no_learning = Runtime::open(bundle, Registry::open(&path).unwrap(), None).unwrap();
    assert!(no_learning.connect(lease, &layout).is_err());
    assert!(!absent.exists());
    drop(no_learning);

    // The same child-process fixture now consumes the reusable supervisor,
    // rather than duplicating launch, readiness, cancellation and reaping.
    use moxu_ipc_spike::{
        supervisor::{Recovery, RecoveryState, RuntimeHandle, RuntimeState, Supervisor},
        worker::Stamp as WorkerStamp,
        Frame,
    };
    use std::{
        process::Command,
        time::{Duration, Instant},
    };
    let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}", std::process::id());
    // Exercise the actual EXE with a saved non-default preference.
    // Its independent settings worker binds the validated snapshot;
    // learning remains independently denied and no database is opened.
    let fixture_settings = std::str::from_utf8(initial)
        .unwrap()
        .replace("mode = 'auto'", "mode = 'zhuyin'");
    std::fs::write(root.join("settings.toml"), fixture_settings).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_moxu-service"));
    command
        .arg("--disposable-fixture-pipe")
        .arg(&root)
        .args([
            hex(&catalog),
            hex(&words),
            hex(&symbols),
            hex(&bundle.context.digest),
        ])
        .arg(&endpoint)
        .arg(std::process::id().to_string())
        .arg("1");
    let mut supervisor =
        Supervisor::start(&mut command, endpoint, 1, Duration::from_secs(5)).unwrap();
    assert!(supervisor.worker_mut().is_err());
    while !supervisor.poll_ready().unwrap() {
        std::thread::sleep(Duration::from_millis(10));
    }
    let scope = Scope {
        session: 1,
        ..scope
    };
    let stamp = WorkerStamp {
        connection: 1,
        revision: 1,
        generation: u64::from(generation.get()),
    };
    let mut exchange = |frame: Frame| {
        let worker = supervisor.worker_mut().unwrap();
        worker
            .submit(stamp, frame, Instant::now() + Duration::from_secs(2))
            .unwrap();
        loop {
            if let Some(frame) = worker.poll(stamp).unwrap() {
                break frame;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let begin = Begin {
        scope,
        mode: InputMode::Zhuyin,
        raw: "i".into(),
    };
    let response = exchange(begin.encode(1).unwrap());
    let meta = begin.accept(&response, 1).unwrap();
    assert_eq!(meta.rows[0].candidate.surface, "喔");
    let page = Request {
        scope,
        offset: 0,
        limit: 9,
    };
    let response = exchange(page.encode(2).unwrap());
    let page = moxu_ipc_spike::query::snapshot_page::accept(&response, 2, page).unwrap();
    assert_eq!(page.total, meta.total);
    let index = page
        .rows
        .iter()
        .position(|row| row.dictionary_id == target)
        .unwrap() as u32;
    let response = exchange(Choice { scope, index }.encode(3).unwrap());
    assert_eq!(Receipt::accept(&response, 3, 3).unwrap(), Receipt::Reserved);
    let response = exchange(
        Ack {
            selection_id: 3,
            outcome: Outcome::NotApplied,
        }
        .encode(4)
        .unwrap(),
    );
    assert_eq!(Receipt::accept(&response, 4, 3).unwrap(), Receipt::Recorded);

    // Save through the actual settings writer in the parent process.
    // Each probe is a fresh synthetic query, never a replay of a commit.
    // Allow the independent polling worker to observe the atomic replacement,
    // but require a specific revocation exit rather than accepting a timeout.
    let previous = moxu_settings_spike::persistence::load(&root)
        .unwrap()
        .unwrap();
    let next = moxu_settings_spike::Settings {
        mode: moxu_settings_spike::Mode::English,
        learning: false,
        ..previous.clone()
    };
    moxu_settings_spike::persistence::save(&root, Some(&previous), &next).unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    let mut request_id = 5;
    'revoked: loop {
        assert!(Instant::now() < end, "settings revocation deadline");
        let scope = Scope {
            stamp: moxu_core::snapshot::Stamp {
                revision: revision(request_id),
                ..scope.stamp
            },
            presentation: request_id,
            ..scope
        };
        let begin = Begin {
            scope,
            mode: InputMode::Zhuyin,
            raw: "i".into(),
        };
        let stamp = WorkerStamp {
            revision: request_id,
            ..stamp
        };
        let worker = supervisor.worker_mut().unwrap();
        if let Err(error) = worker.submit(stamp, begin.encode(request_id).unwrap(), end) {
            assert_eq!(error.kind(), io::ErrorKind::BrokenPipe);
            break 'revoked;
        }
        loop {
            match worker.poll(stamp) {
                Ok(Some(frame)) => {
                    assert_eq!(
                        begin.accept(&frame, request_id).unwrap().rows[0]
                            .candidate
                            .surface,
                        "喔"
                    );
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(1)),
                Err(error) => {
                    assert_ne!(error.kind(), io::ErrorKind::TimedOut);
                    break 'revoked;
                }
            }
        }
        request_id += 1;
        std::thread::sleep(Duration::from_millis(10));
    }
    supervisor.begin_shutdown(Duration::from_secs(5)).unwrap();
    assert!(supervisor.worker_mut().is_err());
    assert!(supervisor.poll_ready().is_err());
    let status = loop {
        if let Some(status) = supervisor.poll_shutdown().unwrap() {
            break status;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(
        status.code(),
        Some(2),
        "service did not observe settings revocation"
    );
    assert!(supervisor.poll_shutdown().is_err());
    // Keep the retired supervisor as the high-water identity owner.
    // Registry lock released by the independent process.
    drop(Registry::open(&path).unwrap());

    // Restore the previous valid preference through the real settings
    // writer. Only after the old child and worker have retired may the
    // fixture start a separate process on a fresh endpoint.
    let disabled = moxu_settings_spike::persistence::load(&root)
        .unwrap()
        .unwrap();
    moxu_settings_spike::persistence::save(&root, Some(&disabled), &previous).unwrap();
    let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}-2", std::process::id());
    let mut command = Command::new(env!("CARGO_BIN_EXE_moxu-service"));
    command
        .arg("--disposable-fixture-pipe")
        .arg(&root)
        .args([
            hex(&catalog),
            hex(&words),
            hex(&symbols),
            hex(&bundle.context.digest),
        ])
        .arg(&endpoint)
        .arg(std::process::id().to_string())
        .arg("2");
    let old_endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}", std::process::id());
    assert!(supervisor
        .restart(&mut command, endpoint.clone(), 1, Duration::from_secs(5))
        .is_err());
    assert!(supervisor
        .restart(&mut command, old_endpoint, 2, Duration::from_secs(5))
        .is_err());
    supervisor
        .restart(&mut command, endpoint, 2, Duration::from_secs(5))
        .unwrap();
    let mut restarted = supervisor;
    assert!(restarted.worker_mut().is_err());
    let mut unused = Command::new("must-not-launch");
    assert!(restarted
        .restart(
            &mut unused,
            format!(r"\\.\pipe\MoXu-spike-runtime-{}-3", std::process::id()),
            3,
            Duration::from_secs(5),
        )
        .is_err());
    while !restarted.poll_ready().unwrap() {
        std::thread::sleep(Duration::from_millis(10));
    }
    // Both wire session and host worker identity now change together.
    let fresh_scope = Scope {
        session: 2,
        stamp: moxu_core::snapshot::Stamp {
            revision: revision(1),
            ..scope.stamp
        },
        presentation: 1,
    };
    let fresh_stamp = WorkerStamp {
        connection: 2,
        revision: 1,
        generation: u64::from(generation.get()),
    };
    let begin = Begin {
        scope: fresh_scope,
        mode: InputMode::Zhuyin,
        raw: "i".into(),
    };
    {
        let worker = restarted.worker_mut().unwrap();
        let error = worker
            .submit(
                stamp,
                begin.encode(1).unwrap(),
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
    let mut exchange = |frame: Frame| {
        let worker = restarted.worker_mut().unwrap();
        let end = Instant::now() + Duration::from_secs(2);
        worker.submit(fresh_stamp, frame, end).unwrap();
        loop {
            if let Some(frame) = worker.poll(fresh_stamp).unwrap() {
                break frame;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let response = exchange(begin.encode(1).unwrap());
    let meta = begin.accept(&response, 1).unwrap();
    assert_eq!(meta.rows[0].candidate.surface, "喔");
    let page = Request {
        scope: fresh_scope,
        offset: 0,
        limit: 9,
    };
    let response = exchange(page.encode(2).unwrap());
    let page = moxu_ipc_spike::query::snapshot_page::accept(&response, 2, page).unwrap();
    let index = page
        .rows
        .iter()
        .position(|row| row.dictionary_id == target)
        .unwrap() as u32;
    let response = exchange(
        Choice {
            scope: fresh_scope,
            index,
        }
        .encode(3)
        .unwrap(),
    );
    assert_eq!(Receipt::accept(&response, 3, 3).unwrap(), Receipt::Reserved);
    // Let the real service reservation expire without A1. Recovery owns
    // the old process and transport, and must wait for both to retire.
    let old_health = restarted.worker_mut().unwrap().health();
    let mut recovery = Recovery::new(restarted);
    let mut launches = 0;
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let state = recovery
            .poll(
                |id| matches!(id, 2 | 3),
                |id| {
                    assert_eq!(id, 3);
                    launches += 1;
                    let endpoint =
                        format!(r"\\.\pipe\MoXu-spike-runtime-{}-{id}", std::process::id());
                    let mut command = Command::new(env!("CARGO_BIN_EXE_moxu-service"));
                    command
                        .arg("--disposable-fixture-pipe")
                        .arg(&root)
                        .args([
                            hex(&catalog),
                            hex(&words),
                            hex(&symbols),
                            hex(&bundle.context.digest),
                        ])
                        .arg(&endpoint)
                        .arg(std::process::id().to_string())
                        .arg(id.to_string());
                    Ok((command, endpoint))
                },
            )
            .unwrap();
        assert_ne!(state, RecoveryState::Stopped);
        if state == RecoveryState::Ready && recovery.connection() == 3 {
            break;
        }
        assert!(Instant::now() < end, "service recovery deadline");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(launches, 1);
    assert!(!old_health.current());
    let scope = Scope {
        session: 3,
        ..fresh_scope
    };
    let begin = Begin {
        scope,
        mode: InputMode::Zhuyin,
        raw: "i".into(),
    };
    let stamp = WorkerStamp {
        connection: 3,
        ..fresh_stamp
    };
    let end = Instant::now() + Duration::from_secs(2);
    // Move the pristine request endpoint to the host side; Recovery
    // retains cancellation and join ownership even while it is held.
    let mut host_worker = recovery.take_worker().unwrap();
    assert!(recovery.take_worker().is_err());
    assert!(recovery.worker_mut().is_err());
    {
        let worker = &mut host_worker;
        assert_eq!(
            worker
                .submit(fresh_stamp, begin.encode(1).unwrap(), end)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData
        );
        worker.submit(stamp, begin.encode(1).unwrap(), end).unwrap();
        loop {
            if let Some(frame) = worker.poll(stamp).unwrap() {
                assert_eq!(
                    begin.accept(&frame, 1).unwrap().rows[0].candidate.surface,
                    "喔"
                );
                break;
            }
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    // Deny independent authority while the replacement is live. No
    // launch factory call, no revival and both process/worker reaped.
    let health = host_worker.health();
    let end = Instant::now() + Duration::from_secs(7);
    loop {
        let state = recovery
            .poll(|_| false, |_| panic!("denied launch"))
            .unwrap();
        assert!(!health.current());
        assert!(recovery.worker_mut().is_err());
        assert!(host_worker.poll(stamp).is_err());
        if state == RecoveryState::Stopped {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        recovery
            .poll(|_| true, |_| panic!("revived owner"))
            .unwrap(),
        RecoveryState::Stopped
    );
    assert!(host_worker.reap());
    drop(host_worker);
    drop(recovery);
    drop(Registry::open(&path).unwrap());
    println!(
        "Service EXE recovery: expired reservation, fresh wire session, authorization stop: PASS"
    );
    // Run a new service with its process owner on a distinct supervisor
    // thread. Move only the bounded request endpoint to this test host.
    use moxu_ipc_spike::query::settings_binding::LaunchAuthority;
    use moxu_resources::executable::VerifiedExecutable;
    use std::sync::Arc;

    // Only this disposable test approves its own built image. Production
    // approval must originate from a trusted installer/release manifest.
    let image = Path::new(env!("CARGO_BIN_EXE_moxu-service"));
    let image_digest = sha256(&std::fs::read(image).unwrap()).unwrap();
    assert!(VerifiedExecutable::open(image, [0; 32]).is_err());
    let executable = VerifiedExecutable::open(image, image_digest).unwrap();
    let store = Arc::new(Store::default());
    store.reload_file(&root.join("settings.toml")).unwrap();
    let binding = Binding::capture(store).unwrap();
    let authority = LaunchAuthority::issue(binding, 4, 4, true).unwrap();
    let permit = authority.permit();
    let fixture_root = root.clone();
    let pins = [
        hex(&catalog),
        hex(&words),
        hex(&symbols),
        hex(&bundle.context.digest),
    ];
    let mut runtime = RuntimeHandle::spawn(
        4,
        move |id| permit.current(id),
        move |id| {
            let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}-{id}", std::process::id());
            let mut command = executable.command()?;
            command
                .arg("--disposable-fixture-pipe")
                .arg(&fixture_root)
                .args(&pins)
                .arg(&endpoint)
                .arg(std::process::id().to_string())
                .arg(id.to_string());
            Ok((command, endpoint))
        },
    )
    .unwrap();
    let end = Instant::now() + Duration::from_secs(7);
    let mut worker = loop {
        if let Some(worker) = runtime.try_take_worker().unwrap() {
            break worker;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(worker.connection(), 4);
    let stop = runtime.stop_handle().unwrap();
    assert_eq!(stop.connection(), 4);
    assert!(stop.current());
    let stamp = WorkerStamp {
        connection: 4,
        ..stamp
    };
    let begin = Begin {
        scope: Scope {
            session: 4,
            ..scope
        },
        ..begin
    };
    let end = Instant::now() + Duration::from_secs(2);
    worker.submit(stamp, begin.encode(1).unwrap(), end).unwrap();
    loop {
        if let Some(frame) = worker.poll(stamp).unwrap() {
            assert_eq!(
                begin.accept(&frame, 1).unwrap().rows[0].candidate.surface,
                "喔"
            );
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(1));
    }
    let health = worker.health();
    // Independent consent withdrawal, not an explicit runtime stop,
    // must retire the handed-off transport and prevent another launch.
    authority.revoke();
    let end = Instant::now() + Duration::from_secs(7);
    while !runtime.reap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(runtime.state(), RuntimeState::Stopped);
    assert!(!stop.current());
    assert!(!health.current());
    assert!(runtime.stop_handle().is_none());
    assert!(runtime.try_take_worker().is_err());
    assert!(worker.poll(stamp).is_err());
    assert!(worker.reap());
    drop(runtime);
    drop(worker);
    drop(Registry::open(&path).unwrap());

    // A malformed application frame closes the real authenticated
    // service. Even if the host observes only BrokenPipe, exit code 1
    // must veto automatic restart with otherwise continuing authority.
    let endpoint = format!(r"\\.\pipe\MoXu-spike-runtime-{}-5", std::process::id());
    let mut command = Command::new(image);
    command
        .arg("--disposable-fixture-pipe")
        .arg(&root)
        .args([
            hex(&catalog),
            hex(&words),
            hex(&symbols),
            hex(&bundle.context.digest),
        ])
        .arg(&endpoint)
        .arg(std::process::id().to_string())
        .arg("5");
    let mut malformed =
        Supervisor::start(&mut command, endpoint, 5, Duration::from_secs(5)).unwrap();
    let end = Instant::now() + Duration::from_secs(7);
    while !malformed.poll_ready().unwrap() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    let stamp = WorkerStamp {
        connection: 5,
        ..stamp
    };
    let worker = malformed.worker_mut().unwrap();
    let health = worker.health();
    worker
        .submit(
            stamp,
            Frame {
                kind: 1,
                request_id: 1,
                payload: b"invalid fixture request".to_vec(),
            },
            Instant::now() + Duration::from_secs(2),
        )
        .unwrap();
    let mut recovery = Recovery::new(malformed);
    let end = Instant::now() + Duration::from_secs(7);
    loop {
        let state = recovery
            .poll(|_| true, |_| panic!("protocol failure must not restart"))
            .unwrap();
        if state == RecoveryState::Stopped {
            break;
        }
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!health.current());
    assert_eq!(
        recovery
            .poll(|_| true, |_| panic!("terminal recovery must not revive"))
            .unwrap(),
        RecoveryState::Stopped
    );
    drop(recovery);
    drop(Registry::open(&path).unwrap());
    println!("Service EXE malformed protocol exit vetoes recovery: PASS");
    let db = Learning::open(&database).unwrap();
    let id = target.unwrap();
    assert_eq!(
        db.score(
            true,
            Context::Allowed,
            moxu_learning_spike::CandidateId {
                generation: id.generation.get(),
                id: id.row.get(),
            },
            100
        )
        .unwrap(),
        3
    );
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

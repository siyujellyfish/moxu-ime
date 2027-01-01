//! Existing real synthetic-host bridge with service-owned SQLite confirmation.
//! Never registers TSF or opens the user's database.
#[cfg(windows)]
fn main() -> moxu_ipc_spike::server::AnyResult<()> {
    use moxu_core::input::Eligibility;
    use moxu_ipc_spike::{bridge_fixture, selection::Outcome};
    use moxu_learning_spike::{
        ranking::{CommitOutcome, CommitPolicy},
        CandidateId, Context, Learning,
    };
    use std::path::PathBuf;

    struct TempRoot(PathBuf);
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let mut args = std::env::args_os().skip(1);
    let executable = PathBuf::from(args.next().ok_or("expected TSF fixture path")?);
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    let root =
        std::env::temp_dir().join(format!("moxu-actual-host-learning-{}", std::process::id()));
    std::fs::create_dir(&root)?;
    let root = TempRoot(root);
    for retained in [false, true] {
        let path = root.0.join(if retained {
            "retained.sqlite"
        } else {
            "learn.sqlite"
        });
        let mut db = Learning::open(&path).map_err(|_| "fixture database")?;
        let mut learned = None;
        let confirm = |event: moxu_ipc_spike::query::snapshot_service::Confirmed| -> moxu_ipc_spike::server::AnyResult<()> {
            assert_eq!(event.outcome, Outcome::Applied);
            let id = event
                .reservation
                .item()
                .dictionary_id()
                .ok_or("missing dictionary identity")?;
            let id = CandidateId {
                generation: id.generation.get(),
                id: id.row.get(),
            };
            // These are trusted, constant fixture policies for a disposable
            // host and database. No production opt-in or privacy inference.
            let policy = CommitPolicy {
                stamp: event.reservation.stamp(),
                enabled: true,
                eligibility: Eligibility::Allowed,
                day: 100,
            };
            assert_eq!(
                db.score(true, Context::Allowed, id, 100)
                    .map_err(|_| "fixture score")?,
                0
            );
            assert!(db
                .confirm_reservation(event.reservation, policy, policy, CommitOutcome::Applied)
                .map_err(|_| "fixture learning")?);
            learned = Some(id);
            Ok(())
        };
        if retained {
            bridge_fixture::run_retained(&executable, confirm)?;
        } else {
            bridge_fixture::run(&executable, confirm)?;
        }
        drop(db);
        let db = Learning::open(&path).map_err(|_| "fixture reopen")?;
        assert_eq!(
            db.score(
                true,
                Context::Allowed,
                learned.ok_or("no confirmation")?,
                100
            )
            .map_err(|_| "fixture reopened score")?,
            1
        );
        if retained {
            println!("Retained COM/HWND -> authenticated snapshot receipt -> reopened SQLite stable row count 1: PASS");
        } else {
            println!("Actual synthetic TSF edit -> authenticated snapshot receipt -> reopened SQLite stable row count 1: PASS");
        }
    }
    runtime_bridge(&executable, &root.0.join("runtime"))?;
    Ok(())
}

#[cfg(windows)]
fn runtime_bridge(
    executable: &std::path::Path,
    root: &std::path::Path,
) -> moxu_ipc_spike::server::AnyResult<()> {
    use moxu_core::{
        input::{Eligibility, InputMode},
        phonetic::ZhuyinLayout,
        snapshot::Stamp,
    };
    use moxu_ipc_spike::{
        bridge_fixture::RUNTIME_SETTINGS,
        query::{
            settings_binding::{Binding, Store},
            snapshot_page::Scope,
            snapshot_service::Begin,
        },
        server::{current_sid, ChildGuard, Pipe},
    };
    use moxu_learning_spike::{
        service::{Lease, Runtime},
        CandidateId, Context, Learning,
    };
    use moxu_resources::{
        compile_indexed, hex, sha256,
        unihan_catalog::{PinnedResource, WorkerBundle},
        Digest, Registry,
    };
    use std::{io, num::NonZeroU64, path::Path, process::Command, sync::Arc};

    fn stage(path: &Path, text: &str) -> moxu_ipc_spike::server::AnyResult<Digest> {
        let pack = compile_indexed(text.as_bytes(), "1", "original-fixture", "MIT")?;
        std::fs::create_dir(path)?;
        let manifest = pack.manifest.encode();
        std::fs::write(path.join("manifest.mxr"), &manifest)?;
        std::fs::write(path.join("lexicon.mxd"), &pack.rows)?;
        std::fs::write(path.join("lexicon.mxf"), &pack.index)?;
        Ok(sha256(manifest.as_bytes())?)
    }

    std::fs::create_dir(root)?;
    let pinyin = stage(&root.join("pinyin-0000"), "pinyin\tming\t命\t100\n")?;
    let zhuyin = stage(&root.join("zhuyin-0001"), "zhuyin\ti\t喔\t19\n")?;
    let catalog = format!(
        "MXU1\nsource_sha256={}\nshards=2\npinyin-0000\tpinyin\tming\tming\t1\t{}\nzhuyin-0001\tzhuyin\ti\ti\t1\t{}\n",
        hex(&[8; 32]),
        hex(&pinyin),
        hex(&zhuyin)
    );
    std::fs::write(root.join("catalog.mxu"), &catalog)?;
    let catalog_digest = sha256(catalog.as_bytes())?;
    let words_path = root.join("words");
    let words = stage(&words_path, "pinyin\tmingming\t明明\t30\n")?;
    let symbols_path = root.join("symbols");
    let symbols = stage(&symbols_path, "symbol\t喔\t★\t10\n")?;
    let context_path = root.join("context.tsv");
    let table = "命\t名\t20\n";
    std::fs::write(&context_path, table)?;
    let database = root.join("learn.sqlite");
    assert!(!database.exists());
    let registry = Registry::provision(&root.join("registry"))?;
    let mut runtime = Runtime::open(
        WorkerBundle {
            catalog: PinnedResource {
                path: root,
                digest: catalog_digest,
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
                digest: sha256(table.as_bytes())?,
            },
            word_cost: 0,
            preload: Some(InputMode::Auto),
        },
        registry,
        Some(&database),
    )?;
    let generation = runtime.generation();
    let settings = Arc::new(Store::default());
    settings
        .reload_bytes(RUNTIME_SETTINGS)
        .map_err(|_| "runtime fixture settings")?;
    let binding = Binding::capture(settings)?;
    let layout = ZhuyinLayout::default();
    // Discover the expected stable dictionary ID through the real verified
    // worker before the child starts. This lease cannot learn.
    let probe = Lease::from_settings(&binding, 1, Eligibility::Allowed, false)?;
    let target = {
        let mut conn = runtime.connect_bound(probe, &binding, &layout)?;
        let begin = Begin {
            scope: Scope {
                session: probe.session,
                stamp: Stamp {
                    generation,
                    revision: NonZeroU64::new(1).unwrap(),
                },
                presentation: 1,
            },
            raw: "ming".into(),
            mode: probe.mode,
        };
        let reply = conn.dispatch(&begin.encode(1)?, probe, 100)?;
        let page = begin.accept(&reply, 1)?;
        let id = page
            .rows
            .iter()
            .find(|row| row.candidate.surface == "命")
            .and_then(|row| row.dictionary_id)
            .ok_or("missing verified runtime candidate")?;
        CandidateId {
            generation: id.generation.get(),
            id: id.row.get(),
        }
    };
    assert!(runtime.connect_bound(probe, &binding, &layout).is_err());
    let lease = Lease::from_settings(&binding, 2, Eligibility::Allowed, true)?;
    assert!(lease.learning);
    let endpoint = format!(
        r"\\.\pipe\MoXu-spike-runtime-retained-{}",
        std::process::id()
    );
    let pipe = Pipe::create(&endpoint, &current_sid()?)?;
    let mut child = ChildGuard(
        Command::new(executable)
            .arg("retained-runtime")
            .arg(&endpoint)
            .arg(std::process::id().to_string())
            .arg(generation.get().to_string())
            .spawn()?,
    );
    // Real Runtime owns the verified bundle, session, reservation and
    // SQLite. Constant policy here is exclusively for this synthetic store.
    let result = runtime.serve_pipe_bound(
        pipe,
        child.0.id(),
        lease,
        &binding,
        &layout,
        || Ok((lease, 100)),
    );
    let error = result.expect_err("fixture must close its connection");
    assert!(error.downcast_ref::<io::Error>().is_some_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
        )
    }));
    assert!(child.0.wait()?.success());
    assert!(runtime.connect_bound(lease, &binding, &layout).is_err());
    drop(runtime);
    let db = Learning::open(&database).map_err(|_| "runtime fixture reopen")?;
    assert_eq!(
        db.score(true, Context::Allowed, target, 100)
            .map_err(|_| "runtime fixture score")?,
        1
    );
    println!("Retained COM/HWND -> verified Runtime -> service-owned SQLite stable row count 1: PASS");
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows fixture required");
    std::process::exit(1);
}

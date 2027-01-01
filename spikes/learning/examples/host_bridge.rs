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
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows fixture required");
    std::process::exit(1);
}

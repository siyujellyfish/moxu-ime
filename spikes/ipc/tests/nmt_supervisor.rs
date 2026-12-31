#![cfg(windows)]

use moxu_core::{
    nmt::{Context, Error, Sensitivity},
    translation::Direction,
};
use moxu_ipc_spike::{
    nmt_process::ProcessError,
    nmt_supervisor::{State, Supervisor},
};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn host() -> Context {
    Context {
        session: 1,
        revision: 2,
        generation: 3,
        enabled: true,
        focused: true,
        sensitivity: Sensitivity::Normal,
    }
}

fn fixture() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_nmt-fixture"))
}

fn reap(owner: &mut Supervisor) {
    let until = Instant::now() + Duration::from_secs(5);
    while !owner.try_reap().unwrap() {
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(owner.state(), State::Empty);
}

fn submit(owner: &mut Supervisor, direction: Direction) -> Result<u64, ProcessError> {
    let now = Instant::now();
    owner.submit(
        host(),
        direction,
        "synthetic",
        now,
        now + Duration::from_secs(3),
    )
}

fn ready(owner: &mut Supervisor) {
    let until = Instant::now() + Duration::from_secs(3);
    while owner.state() != State::Ready {
        owner.tick(host(), Instant::now()).unwrap();
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn one_owner_blocks_replacement_until_reap_and_uses_fresh_generation() {
    let mut owner = Supervisor::default();
    owner
        .start_fixture(fixture(), "echo", Direction::ZhEn, host())
        .unwrap();
    assert_eq!(submit(&mut owner, Direction::ZhEn).unwrap(), 1);
    ready(&mut owner);
    assert!(matches!(
        submit(&mut owner, Direction::ZhEn),
        Err(ProcessError::Protocol(Error::Busy))
    ));
    let first = owner.take_ready(host(), Instant::now()).unwrap().unwrap();
    assert_eq!(first.text(), "synthetic");
    assert!(owner.take_ready(host(), Instant::now()).unwrap().is_none());
    assert!(!owner.try_reap().unwrap());
    assert!(matches!(
        owner.start_fixture(fixture(), "echo", Direction::EnZh, host()),
        Err(ProcessError::Protocol(Error::Busy))
    ));
    assert!(matches!(
        submit(&mut owner, Direction::EnZh),
        Err(ProcessError::Protocol(Error::Stale))
    ));
    assert_eq!(owner.state(), State::Retiring);
    assert!(matches!(
        owner.start_fixture(fixture(), "echo", Direction::EnZh, host()),
        Err(ProcessError::Protocol(Error::Busy))
    ));
    reap(&mut owner);
    owner
        .start_fixture(fixture(), "echo", Direction::EnZh, host())
        .unwrap();
    assert_eq!(submit(&mut owner, Direction::EnZh).unwrap(), 1);
    ready(&mut owner);
    let second = owner.take_ready(host(), Instant::now()).unwrap().unwrap();
    assert!(second.identity().generation > first.identity().generation);
    assert_eq!(second.identity().direction, Direction::EnZh);
    owner.cancel().unwrap();
    reap(&mut owner);
}

#[test]
fn ready_result_revoked_before_publication_and_never_replayed() {
    for changed in [
        Context {
            sensitivity: Sensitivity::Unknown,
            ..host()
        },
        Context {
            revision: 4,
            ..host()
        },
        Context {
            generation: 4,
            ..host()
        },
    ] {
        let mut owner = Supervisor::default();
        owner
            .start_fixture(fixture(), "echo", Direction::ZhEn, host())
            .unwrap();
        submit(&mut owner, Direction::ZhEn).unwrap();
        ready(&mut owner);
        assert!(matches!(
            owner.take_ready(changed, Instant::now()),
            Err(ProcessError::Protocol(Error::Stale))
        ));
        assert_eq!(owner.state(), State::Retiring);
        assert!(owner.take_ready(host(), Instant::now()).is_err());
        reap(&mut owner);
        assert!(owner.take_ready(host(), Instant::now()).unwrap().is_none());
    }
}

#[test]
fn denied_launch_and_cancel_stalled_request() {
    let mut owner = Supervisor::default();
    let denied = Context {
        enabled: false,
        ..host()
    };
    assert!(matches!(
        owner.start_fixture(fixture(), "echo", Direction::ZhEn, denied),
        Err(ProcessError::Protocol(Error::Denied))
    ));
    assert_eq!(owner.state(), State::Empty);
    owner
        .start_fixture(fixture(), "stall", Direction::ZhEn, host())
        .unwrap();
    submit(&mut owner, Direction::ZhEn).unwrap();
    owner.cancel().unwrap();
    assert_eq!(owner.state(), State::Retiring);
    assert!(owner.take_ready(host(), Instant::now()).is_err());
    reap(&mut owner);
}

#[test]
fn ready_result_expires_and_direction_change_retires() {
    for expire in [false, true] {
        let mut owner = Supervisor::default();
        owner
            .start_fixture(fixture(), "echo", Direction::ZhEn, host())
            .unwrap();
        let now = Instant::now();
        let deadline = now + Duration::from_secs(3);
        owner
            .submit(host(), Direction::ZhEn, "synthetic", now, deadline)
            .unwrap();
        ready(&mut owner);
        if expire {
            assert!(matches!(
                owner.take_ready(host(), deadline),
                Err(ProcessError::Protocol(Error::Expired))
            ));
        } else {
            assert!(matches!(
                submit(&mut owner, Direction::EnZh),
                Err(ProcessError::Protocol(Error::Stale))
            ));
        }
        assert_eq!(owner.state(), State::Retiring);
        assert!(owner.take_ready(host(), Instant::now()).is_err());
        reap(&mut owner);
    }
}

#[test]
fn failed_launch_poison_prevents_replacement() {
    let mut owner = Supervisor::default();
    let missing = fixture().with_file_name("not-an-approved-fixture.exe");
    assert!(owner
        .start_fixture(&missing, "echo", Direction::ZhEn, host())
        .is_err());
    assert_eq!(owner.state(), State::Poisoned);
    assert!(owner.try_reap().is_err());
    assert!(owner.take_ready(host(), Instant::now()).is_err());
    assert!(matches!(
        owner.start_fixture(fixture(), "echo", Direction::ZhEn, host()),
        Err(ProcessError::Protocol(Error::Retired))
    ));
}

#![cfg(windows)]

use moxu_core::{
    nmt::{Context, Error, Sensitivity},
    translation::Direction,
};
use moxu_ipc_spike::nmt_process::{read_packet, write_packet, Process, ProcessError};
use std::{
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn context() -> Context {
    Context {
        session: 1,
        revision: 2,
        generation: 3,
        enabled: true,
        focused: true,
        sensitivity: Sensitivity::Normal,
    }
}

fn spawn(mode: &str, direction: Direction) -> Process {
    Process::spawn_fixture(
        Path::new(env!("CARGO_BIN_EXE_nmt-fixture")),
        &[mode],
        direction,
        context(),
    )
    .unwrap()
}

fn submit(process: &mut Process, direction: Direction) {
    let now = Instant::now();
    process
        .submit(
            context(),
            direction,
            1,
            "測試 A-017",
            now,
            now + Duration::from_secs(2),
        )
        .unwrap();
}

fn reap(process: &mut Process) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if process.try_reap().unwrap() {
            break;
        }
        assert!(Instant::now() < until, "child and transport did not reap");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn packet_bounds_before_allocation() {
    for size in [0_u32, 43, 2093, u32::MAX] {
        assert!(read_packet(size.to_le_bytes().as_slice()).is_err());
    }
    let mut packet = Vec::new();
    write_packet(&mut packet, &[0; 44]).unwrap();
    assert_eq!(read_packet(packet.as_slice()).unwrap().len(), 44);
    assert!(read_packet(&packet[..packet.len() - 1]).is_err());
}

#[test]
fn real_child_reply_and_direction_switch_after_reap() {
    let mut process = spawn("echo", Direction::ZhEn);
    submit(&mut process, Direction::ZhEn);
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(response) = process.poll(context(), Instant::now()).unwrap() {
            assert_eq!(response.text(), "測試 A-017");
            break;
        }
        assert!(Instant::now() < until);
        thread::sleep(Duration::from_millis(5));
    }
    let now = Instant::now();
    let changed = process.submit(
        context(),
        Direction::EnZh,
        2,
        "test",
        now,
        now + Duration::from_secs(2),
    );
    assert!(matches!(changed, Err(ProcessError::Protocol(Error::Stale))));
    reap(&mut process);
    let mut replacement = spawn("echo", Direction::EnZh);
    submit(&mut replacement, Direction::EnZh);
    replacement.retire().unwrap();
    reap(&mut replacement);
}

#[test]
fn expired_and_sensitive_context_kill_stalled_child() {
    for timeout in [false, true] {
        let mut process = spawn("stall", Direction::ZhEn);
        submit(&mut process, Direction::ZhEn);
        let current = if timeout {
            context()
        } else {
            Context {
                sensitivity: Sensitivity::Unknown,
                ..context()
            }
        };
        let now = Instant::now()
            + if timeout {
                Duration::from_secs(3)
            } else {
                Duration::ZERO
            };
        let result = process.poll(current, now);
        assert!(result.is_err());
        assert!(process.is_retired());
        reap(&mut process);
    }
}

#[test]
fn malformed_reply_wrong_identity_and_crash_retire() {
    for mode in ["truncated", "wrong-id", "exit"] {
        let mut process = spawn(mode, Direction::ZhEn);
        submit(&mut process, Direction::ZhEn);
        let until = Instant::now() + Duration::from_secs(2);
        loop {
            match process.poll(context(), Instant::now()) {
                Err(_) => break,
                Ok(None) => {}
                Ok(Some(_)) => panic!("invalid result accepted"),
            }
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(process.is_retired());
        reap(&mut process);
    }
}

#[test]
fn atomic_job_denies_descendants_and_idle_retires() {
    let mut process = spawn("descendant", Direction::ZhEn);
    submit(&mut process, Direction::ZhEn);
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if let Some(response) = process.poll(context(), Instant::now()).unwrap() {
            assert_eq!(response.text(), "descendant blocked");
            break;
        }
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    let now = Instant::now() + Duration::from_secs(16);
    let result = process.poll(context(), now);
    assert!(matches!(
        result,
        Err(ProcessError::Protocol(Error::Expired))
    ));
    assert!(process.is_retired());
    reap(&mut process);
}

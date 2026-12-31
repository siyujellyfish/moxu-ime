#![cfg(windows)]

//! Explicit native milestone only; ordinary regression must not fetch or load
//! models. Reference outputs are captured from the same runner and build.

use moxu_core::{
    nmt::{Context, Outcome, Sensitivity},
    translation::Direction,
};
use moxu_ipc_spike::{
    nmt_process::ProcessError,
    nmt_service::{Installation, NmtService},
    nmt_supervisor::{State, Supervisor},
};
use moxu_resources::{
    nmt::{RuntimePin, VerifiedNmt},
    parse_digest,
};
use std::{
    env, fs,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn required(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("missing {name}"))
}

#[test]
#[ignore = "requires verified local native build and models"]
fn native_worker_same_host_parity_and_reap() {
    let exe = required("MOXU_NATIVE_EXE");
    let models = required("MOXU_NATIVE_MODELS");
    let direction_name = required("MOXU_NATIVE_DIRECTION");
    let direction = match direction_name.as_str() {
        "zh-Hant-en" => Direction::ZhEn,
        "en-zh-Hant" => Direction::EnZh,
        _ => panic!("unexpected direction"),
    };
    let reference = fs::read_to_string(required("MOXU_NATIVE_REFERENCE")).unwrap();
    let mut expected = Vec::new();
    for line in reference
        .lines()
        .filter(|line| line.starts_with("OUTPUT\t"))
    {
        let fields: Vec<_> = line.split('\t').collect();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[1].parse::<usize>().unwrap(), expected.len());
        expected.push(fields[3]);
    }
    assert_eq!(expected.len(), 20);
    let corpus = include_str!("../../nmt-benchmark/corpus.tsv");
    let inputs: Vec<_> = corpus
        .lines()
        .map(|line| {
            let (zh, en) = line.split_once('\t').unwrap();
            match direction {
                Direction::ZhEn => zh,
                Direction::EnZh => en,
            }
        })
        .collect();
    assert_eq!(inputs.len(), expected.len());
    let context = Context {
        session: 1,
        revision: 2,
        generation: 3,
        enabled: true,
        focused: true,
        sensitivity: Sensitivity::Normal,
    };
    let runtime = Path::new(&exe).parent().unwrap();
    let exe_pin = RuntimePin {
        bytes: required("MOXU_NATIVE_EXE_BYTES").parse().unwrap(),
        hash: parse_digest(&required("MOXU_NATIVE_EXE_SHA256")).unwrap(),
    };
    let dll_pin = RuntimePin {
        bytes: required("MOXU_NATIVE_DLL_BYTES").parse().unwrap(),
        hash: parse_digest(&required("MOXU_NATIVE_DLL_SHA256")).unwrap(),
    };
    // Negative test: do not launch an altered runtime identity.
    let mut wrong = exe_pin;
    wrong.hash[0] ^= 1;
    assert!(VerifiedNmt::load(runtime, Path::new(&models), direction, wrong, dll_pin).is_err());
    let verified =
        VerifiedNmt::load(runtime, Path::new(&models), direction, exe_pin, dll_pin).unwrap();
    let mut owner = Supervisor::default();
    // Explicit research opt-in only; empty/malformed SID must fail rather
    // than silently fall back to the conventional worker.
    let sid = env::var("MOXU_NATIVE_APPCONTAINER_SID");
    let isolated = match sid {
        Ok(sid) => {
            owner
                .start_verified_appcontainer(verified, context, &sid)
                .unwrap();
            true
        }
        Err(env::VarError::NotPresent) => {
            owner.start_verified(verified, context).unwrap();
            false
        }
        Err(error) => panic!("invalid sandbox research setting: {error}"),
    };
    let mut id = 0;
    let mut samples = 0_u64;
    let mut sum_ws = 0_u64;
    let mut sum_private = 0_u64;
    let mut worker_peak_ws = 0_u64;
    let mut worker_peak_commit = 0_u64;
    let mut parent_ws = 0_u64;
    let mut parent_private = 0_u64;
    for _ in 0..2 {
        for (source, target) in inputs.iter().zip(&expected) {
            id += 1;
            let now = Instant::now();
            let deadline = now + Duration::from_secs(3);
            assert_eq!(
                owner
                    .submit(context, direction, source, now, deadline)
                    .unwrap(),
                id
            );
            loop {
                let sample = owner.memory_sample().unwrap().unwrap();
                samples += 1;
                sum_ws = sum_ws.max(sample.parent_ws + sample.worker_ws);
                sum_private = sum_private.max(sample.parent_private + sample.worker_private);
                parent_ws = parent_ws.max(sample.parent_ws);
                parent_private = parent_private.max(sample.parent_private);
                worker_peak_ws = worker_peak_ws.max(sample.worker_peak_ws);
                worker_peak_commit = worker_peak_commit.max(sample.worker_peak_commit);
                if let Some(response) = owner.take_ready(context, Instant::now()).unwrap() {
                    assert_eq!(response.identity().id, id);
                    assert_eq!(response.identity().direction, direction);
                    assert_eq!(response.outcome(), Outcome::Translated);
                    // Avoid exposing text through a failed assertion or log.
                    assert!(
                        response.text() == *target,
                        "native parity mismatch at ID {id}"
                    );
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
    assert!(samples >= 40 && worker_peak_ws > 0 && worker_peak_commit > 0);
    println!(
        "NATIVE_MEMORY {direction_name} samples={samples} paired_ws_bytes={sum_ws} paired_private_bytes={sum_private} parent_sampled_ws_bytes={parent_ws} parent_sampled_private_bytes={parent_private} worker_peak_ws_bytes={worker_peak_ws} worker_peak_commit_bytes={worker_peak_commit}"
    );
    owner.cancel().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !owner.try_reap().unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(owner.state(), State::Empty);
    println!(
        "NATIVE_WORKER_PASS {direction_name} requests={id} reaped=true verified=true job=true"
    );
    println!("NATIVE_SUPERVISOR_PASS {direction_name} isolated={isolated}");
    if isolated {
        // Sequential, after the original owner has fully reaped. Keep the
        // same profile, runtime pins, and frozen same-host reference.
        let mut service = NmtService::new(Installation {
            runtime: runtime.to_owned(),
            models: Path::new(&models).to_owned(),
            executable: exe_pin,
            library: dll_pin,
            appcontainer_sid: required("MOXU_NATIVE_APPCONTAINER_SID"),
        });
        let revoked = Context {
            sensitivity: Sensitivity::Sensitive,
            ..context
        };
        let mut checks = 0;
        let deadline = Instant::now() + Duration::from_secs(3);
        // Revoke after resource verification, before creating a child.
        let denied = service.request(
            || {
                checks += 1;
                if checks == 1 {
                    context
                } else {
                    revoked
                }
            },
            direction,
            inputs[0],
            deadline,
        );
        assert!(matches!(
            denied,
            Err(ProcessError::Protocol(moxu_core::nmt::Error::Stale))
        ));
        assert_eq!(checks, 2);
        assert_eq!(service.state(), State::Empty);
        for (index, source) in inputs.iter().take(2).enumerate() {
            let start = Instant::now();
            let deadline = start + Duration::from_secs(3);
            let id = service
                .request(|| context, direction, source, deadline)
                .unwrap();
            assert_eq!(id, (index + 1) as u64);
            loop {
                if let Some(response) = service.poll(|| context).unwrap() {
                    assert_eq!(response.identity().id, id);
                    assert_eq!(response.outcome(), Outcome::Translated);
                    assert!(
                        response.text() == expected[index],
                        "service parity mismatch"
                    );
                    assert!(Instant::now() < deadline);
                    println!(
                        "NATIVE_SERVICE_LATENCY {direction_name} request={id} total_us={}",
                        start.elapsed().as_micros()
                    );
                    break;
                }
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
            }
        }
        // Revoke specifically between the warm request's initial snapshot
        // and its send boundary; a valid existing worker must be retired.
        let mut checks = 0;
        let denied = service.request(
            || {
                checks += 1;
                if checks == 1 {
                    context
                } else {
                    revoked
                }
            },
            direction,
            inputs[0],
            Instant::now() + Duration::from_secs(3),
        );
        assert!(matches!(
            denied,
            Err(ProcessError::Protocol(moxu_core::nmt::Error::Stale))
        ));
        assert_eq!(checks, 2);
        assert!(service.poll(|| revoked).is_err());
        assert_eq!(service.state(), State::Retiring);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !service.try_reap().unwrap() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(service.state(), State::Empty);
        println!(
            "NATIVE_SERVICE_PASS {direction_name} requests=2 cold=true revoked=true reaped=true"
        );
    }
}

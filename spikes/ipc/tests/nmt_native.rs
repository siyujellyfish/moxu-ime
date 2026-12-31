#![cfg(windows)]

//! Explicit native milestone only; ordinary regression must not fetch or load
//! models. Reference outputs are captured from the same runner and build.

use moxu_core::{
    nmt::{Context, Outcome, Sensitivity},
    translation::Direction,
};
use moxu_ipc_spike::nmt_process::Process;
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
    let mut process = Process::spawn_verified(verified, context).unwrap();
    let mut id = 0;
    for _ in 0..2 {
        for (source, target) in inputs.iter().zip(&expected) {
            id += 1;
            let now = Instant::now();
            let deadline = now + Duration::from_secs(3);
            process
                .submit(context, direction, id, source, now, deadline)
                .unwrap();
            loop {
                if let Some(response) = process.poll(context, Instant::now()).unwrap() {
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
    process.retire().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !process.try_reap().unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    println!(
        "NATIVE_WORKER_PASS {direction_name} requests={id} reaped=true verified=true job=true"
    );
}

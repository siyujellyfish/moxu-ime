#![cfg(windows)]

//! Explicit ephemeral profile and staged executable required; never contacts
//! an external address or uses actual translation text.

use moxu_core::{
    nmt::{Context, Sensitivity},
    translation::Direction,
};
use moxu_ipc_spike::nmt_process::Process;
use std::{
    env,
    io::ErrorKind,
    net::TcpListener,
    path::Path,
    thread,
    time::{Duration, Instant},
};

fn probe(exe: &Path, sid: Option<&str>, mode: &str, input: &str) -> String {
    let context = Context {
        session: 1,
        revision: 2,
        generation: 3,
        enabled: true,
        focused: true,
        sensitivity: Sensitivity::Normal,
    };
    let args = [mode];
    let mut process = match sid {
        Some(sid) => Process::spawn_fixture_appcontainer(exe, &args, Direction::ZhEn, context, sid),
        None => Process::spawn_fixture(exe, &args, Direction::ZhEn, context),
    }
    .unwrap_or_else(|error| panic!("probe launch {mode}, isolated={}: {error:?}", sid.is_some()));
    let now = Instant::now();
    let deadline = now + Duration::from_secs(3);
    process
        .submit(context, Direction::ZhEn, 1, input, now, deadline)
        .unwrap();
    let result = loop {
        if let Some(response) = process.poll(context, Instant::now()).unwrap() {
            break response.text().to_owned();
        }
        assert!(Instant::now() < deadline, "missing probe reply");
        thread::sleep(Duration::from_millis(5));
    };
    process.retire().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !process.try_reap().unwrap() {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    result
}

#[test]
#[ignore = "requires disposable CI AppContainer profile and scoped ACL"]
fn appcontainer_loopback_positive_negative() {
    let exe = env::var("MOXU_PROBE_EXE").unwrap();
    let sid = env::var("MOXU_PROBE_SID").unwrap();
    // Environment is an independent prerequisite, not a network verdict.
    let expected = env::var("MOXU_PROBE_LOCALAPPDATA").unwrap();
    assert!(env::var_os("MOXU_PROBE_SENTINEL").is_some());
    assert_eq!(
        probe(Path::new(&exe), Some(&sid), "environment-probe", &expected),
        "environment isolated"
    );
    println!("APPCONTAINER_ENV_PASS token_sid=true capabilities=0 reaped=true");
    let mut unexpected = false;
    for (mode, address, family) in [
        ("loopback-probe", "127.0.0.1:0", "v4"),
        ("loopback6-probe", "[::1]:0", "v6"),
    ] {
        let listener = TcpListener::bind(address).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port().to_string();
        assert_eq!(probe(Path::new(&exe), None, mode, &port), "connected");
        drop(listener.accept().unwrap());
        let observed = probe(Path::new(&exe), Some(&sid), mode, &port);
        match listener.accept() {
            Err(error) if error.kind() == ErrorKind::WouldBlock => {}
            _ => panic!("unexpected connection from isolated child"),
        }
        // Same listener, same port after the negative observation.
        assert_eq!(probe(Path::new(&exe), None, mode, &port), "connected");
        drop(listener.accept().unwrap());
        let outcome = match observed.as_str() {
            "access denied" => "denied",
            "timeout" => "timeout",
            _ => {
                println!("APPCONTAINER_UNEXPECTED {family} {observed}");
                unexpected = true;
                "unexpected"
            }
        };
        // This is only an observation. The outer CI script must correlate
        // timeout with an independent WFP AppContainer loopback drop.
        println!("APPCONTAINER_NETWORK_OBSERVED family={family} port={port} outcome={outcome} controls=2");
    }
    assert!(!unexpected, "unclassified socket result");
    println!("APPCONTAINER_OBSERVATIONS_COMPLETE");
}

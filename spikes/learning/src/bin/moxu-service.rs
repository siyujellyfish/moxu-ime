//! Independent service process entrypoint. Development verification is
//! read-only with respect to input and learning; registry ownership is explicit.
//! The fixture transport is not a production privacy authority.
#![forbid(unsafe_code)]
#[cfg(windows)]
mod windows_service {
    use moxu_core::{
        input::{Eligibility, InputMode},
        phonetic::ZhuyinLayout,
    };
    use moxu_ipc_spike::{
        query::settings_binding::{Binding, Store},
        server::{current_sid, AnyResult, Pipe},
        supervisor::{EXIT_SETTINGS_REVOKED, EXIT_TRANSPORT_RETIRED},
    };
    use moxu_learning_spike::service::{
        AuthenticatedTransportEnded, Lease, Runtime, SettingsRevoked,
    };
    use moxu_resources::{
        parse_digest,
        unihan_catalog::{PinnedResource, WorkerBundle},
        Digest, Registry,
    };
    use moxu_settings_spike::worker::ReloadWorker;
    use std::{
        ffi::OsString,
        io,
        path::{Path, PathBuf},
        sync::Arc,
        time::Duration,
    };

    const DEV_PINS: [&str; 4] = [
        "eebfdeabaaf2d6020a2045cd74038ab1e08b0cb5e8a1a79cbeea43b0764255ff",
        "58a73369bcd86c5144c94c655e30da2ea45bcfee3c415c977ba36acccde4e6eb",
        "d9ad79806737142a032c084450019f0e6432a00a3820e23451ca87f5b99cb539",
        "726d15e9bc1bab5db39d1c1b8b609fb73346a0c95d407761f3ac6d795af0cd10",
    ];

    fn pins(values: [&str; 4]) -> io::Result<[Digest; 4]> {
        Ok([
            parse_digest(values[0])?,
            parse_digest(values[1])?,
            parse_digest(values[2])?,
            parse_digest(values[3])?,
        ])
    }

    fn open(
        paths: [&Path; 4],
        approved: [Digest; 4],
        registry: &Path,
        word_cost: u32,
    ) -> AnyResult<Runtime> {
        let pin = |index: usize| PinnedResource {
            path: paths[index],
            digest: approved[index],
        };
        Ok(Runtime::open(
            WorkerBundle {
                catalog: pin(0),
                words: pin(1),
                symbols: pin(2),
                context: pin(3),
                word_cost,
                preload: Some(InputMode::Auto),
            },
            Registry::open(registry)?,
            None,
        )?)
    }

    pub fn run() -> AnyResult<i32> {
        let args: Vec<OsString> = std::env::args_os().skip(1).take(10).collect();
        match args.as_slice() {
            [mode, catalog, words, symbols, context, registry]
                if mode == "--verify-development" =>
            {
                let runtime = open(
                    [
                        Path::new(catalog),
                        Path::new(words),
                        Path::new(symbols),
                        Path::new(context),
                    ],
                    pins(DEV_PINS)?,
                    Path::new(registry),
                    1028,
                )?;
                // Development pins only; never imply permission to ship.
                println!(
                    "Development resources verified: generation={}",
                    runtime.generation()
                );
                Ok(0)
            }
            [mode, root, catalog, words, symbols, context, endpoint, peer, session]
                if mode == "--disposable-fixture-pipe" =>
            {
                let root = PathBuf::from(root);
                let approved = pins([
                    catalog.to_str().ok_or("invalid pin")?,
                    words.to_str().ok_or("invalid pin")?,
                    symbols.to_str().ok_or("invalid pin")?,
                    context.to_str().ok_or("invalid pin")?,
                ])?;
                let endpoint = endpoint.to_str().ok_or("invalid endpoint")?;
                let peer: u32 = peer.to_str().ok_or("invalid peer")?.parse()?;
                let session: u64 = session.to_str().ok_or("invalid session")?.parse()?;
                if peer == 0
                    || session == 0
                    || !endpoint.starts_with(r"\\.\pipe\MoXu-spike-runtime-")
                    || endpoint.len() > 128
                    || !endpoint
                        .strip_prefix(r"\\.\pipe\MoXu-spike-runtime-")
                        .is_some_and(|suffix| {
                            !suffix.is_empty()
                                && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                        })
                {
                    return Err("invalid fixture transport".into());
                }
                let mut runtime = open(
                    [
                        &root,
                        &root.join("words"),
                        &root.join("symbols"),
                        &root.join("context.tsv"),
                    ],
                    approved,
                    &root.join("registry"),
                    0,
                )?;
                // The disposable root is explicitly supplied by the fixture.
                // Read a complete validated snapshot before opening the pipe.
                // A file preference cannot grant learning or host permission.
                let path = root.join("settings.toml");
                let store = Arc::new(Store::default());
                store
                    .reload_file(&path)
                    .map_err(|_| "fixture settings startup")?;
                let binding = Binding::capture(store.clone())?;
                let lease = Lease::from_settings(&binding, session, Eligibility::Allowed, false)?;
                let reload = ReloadWorker::spawn_strict(store, path, Duration::from_millis(50))?;
                let pipe = Pipe::create(endpoint, &current_sid()?)?;
                let result = runtime.serve_pipe_bound(
                    pipe,
                    peer,
                    lease,
                    &binding,
                    &ZhuyinLayout::default(),
                    || Ok((lease, 100)),
                );
                // Capture before strict worker shutdown, which itself
                // withdraws the source. A stale binding vetoes recovery.
                let settings_current = binding.current().is_ok();
                reload
                    .shutdown()
                    .map_err(|_| "fixture settings worker shutdown")?;
                match result {
                    Err(error)
                        if error.downcast_ref::<io::Error>().is_some_and(|err| {
                            err.get_ref()
                                .is_some_and(|source| source.is::<SettingsRevoked>())
                        }) =>
                    {
                        // Dedicated disposable-fixture result: the transport
                        // rejected its lease. Not a successful edit.
                        Ok(EXIT_SETTINGS_REVOKED)
                    }
                    Err(error)
                        if error.downcast_ref::<io::Error>().is_some_and(|err| {
                            err.get_ref()
                                .is_some_and(|source| source.is::<AuthenticatedTransportEnded>())
                        }) =>
                    {
                        // Never resume or replay. Only a fresh independently
                        // authorized connection may follow a transport exit.
                        Ok(if settings_current {
                            EXIT_TRANSPORT_RETIRED
                        } else {
                            EXIT_SETTINGS_REVOKED
                        })
                    }
                    result => result.map(|()| 0),
                }
            }
            _ => {
                Err("expected explicit development verification or disposable fixture mode".into())
            }
        }
    }
}

#[cfg(windows)]
fn main() {
    match windows_service::run() {
        Ok(0) => {}
        Ok(code) => std::process::exit(code),
        Err(_) => {
            // No resource path, input, or payload in diagnostics.
            eprintln!("MoXu service refused startup or closed after an error");
            std::process::exit(1);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Windows service required");
    std::process::exit(1);
}

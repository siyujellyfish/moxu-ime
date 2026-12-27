//! Disposable settings helper. No raw input text or production path discovery.
use moxu_settings_spike::{persistence, worker::ReloadWorker, Settings, Store};
use std::{
    io::{self, Write},
    path::PathBuf,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

fn watch(root: PathBuf, expected: u8, next: u8) -> Result<(), ()> {
    if expected == next || !(1..=16).contains(&next) {
        return Err(());
    }
    let store = Arc::new(Store::default());
    store
        .reload_file(&root.join("settings.toml"))
        .map_err(|_| ())?;
    let initial = store.snapshot().map_err(|_| ())?;
    if initial.settings.page_size != expected {
        return Err(());
    }
    let worker = ReloadWorker::spawn(
        store.clone(),
        root.join("settings.toml"),
        Duration::from_millis(50),
    )
    .map_err(|_| ())?;
    println!("watch ready");
    io::stdout().flush().map_err(|_| ())?;
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        if let Ok(current) = store.snapshot() {
            if current.revision > initial.revision && current.settings.page_size == next {
                worker.shutdown().map_err(|_| ())?;
                println!("watch observed page_size={next}");
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            worker.shutdown().map_err(|_| ())?;
            return Err(());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn run() -> Result<(), ()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or(())?);
    let root = root.canonicalize().map_err(|_| ())?;
    if !root.is_dir() {
        return Err(());
    }
    let command = args.next().ok_or(())?;
    let number = |arg: Option<std::ffi::OsString>| -> Result<u8, ()> {
        arg.ok_or(())?.to_str().ok_or(())?.parse().map_err(|_| ())
    };
    if command == "watch-page" {
        let expected = number(args.next())?;
        let next = number(args.next())?;
        if args.next().is_some() {
            return Err(());
        }
        return watch(root, expected, next);
    }
    let current = persistence::load(&root).map_err(|_| ())?;
    if command == "read" {
        if args.next().is_some() {
            return Err(());
        }
        println!("{}", current.unwrap_or_default().page_size);
        return Ok(());
    }
    if command != "save-page" {
        return Err(());
    }
    let expected = number(args.next())?;
    let page = number(args.next())?;
    if args.next().is_some() || !(1..=16).contains(&page) {
        return Err(());
    }
    let old = current.clone().unwrap_or_default();
    if expected != old.page_size {
        return Err(());
    }
    let next = Settings {
        page_size: page,
        ..old
    };
    persistence::save(&root, current.as_ref(), &next).map_err(|_| ())?;
    if persistence::load(&root).map_err(|_| ())? != Some(next) {
        return Err(());
    }
    println!("{page}");
    Ok(())
}

fn main() {
    if run().is_err() {
        eprintln!("settings operation refused");
        std::process::exit(1);
    }
}

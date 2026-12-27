//! Disposable settings helper. No raw input text or production path discovery.
use moxu_settings_spike::{persistence, Settings};
use std::path::PathBuf;

fn run() -> Result<(), ()> {
    let mut args = std::env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or(())?);
    let root = root.canonicalize().map_err(|_| ())?;
    if !root.is_dir() {
        return Err(());
    }
    let command = args.next().ok_or(())?;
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
    let number = |arg: Option<std::ffi::OsString>| -> Result<u8, ()> {
        arg.ok_or(())?.to_str().ok_or(())?.parse().map_err(|_| ())
    };
    let expected = number(args.next())?;
    let page = number(args.next())?;
    if args.next().is_some() || !(1..=16).contains(&page) {
        return Err(());
    }
    let old = current.clone().unwrap_or_default();
    if expected != old.page_size {
        return Err(());
    }
    let next = Settings { page_size: page, ..old };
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

//! Offline, deterministic preprocessing of explicit localized aliases.
//! Source hashes are provenance evidence; independent approval is still required.
use moxu_resources::{hex, sha256, symbols};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

fn read(path: &std::ffi::OsStr) -> Result<String, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(symbols::MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > symbols::MAX_SOURCE_BYTES {
        return Err("source exceeds size limit".into());
    }
    Ok(String::from_utf8(bytes)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err(
            "usage: import_symbols emoji-test.txt symbols.txt aliases.tsv new-output.tsv".into(),
        );
    }
    let emoji = read(&args[0])?;
    let allowed = read(&args[1])?;
    let aliases = read(&args[2])?;
    let output = symbols::import(&emoji, &allowed, &aliases)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args[3])?;
    file.write_all(output.as_bytes())?;
    file.sync_all()?;
    for (label, data) in [
        ("emoji-test", emoji.as_bytes()),
        ("symbols", allowed.as_bytes()),
        ("aliases", aliases.as_bytes()),
        ("output", output.as_bytes()),
    ] {
        println!("{label}_sha256={}", hex(&sha256(data)?));
    }
    Ok(())
}

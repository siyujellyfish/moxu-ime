//! Offline preparation only; expected digests come from reviewed source records.
use moxu_resources::{hex, parse_digest, sha256, unihan};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

fn source(path: &std::ffi::OsStr, expected: &std::ffi::OsStr) -> Result<String, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(unihan::MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > unihan::MAX_SOURCE_BYTES
        || sha256(&bytes)? != parse_digest(expected.to_str().ok_or("invalid digest")?)?
    {
        return Err("source length or SHA-256 mismatch".into());
    }
    Ok(String::from_utf8(bytes)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 5 {
        return Err("usage: import_unihan READINGS READINGS_SHA256 MAPPINGS MAPPINGS_SHA256 NEW_TSV".into());
    }
    let readings = source(&args[0], &args[1])?;
    let mappings = source(&args[2], &args[3])?;
    let (output, stats) = unihan::import(&readings, &mappings)?;
    let mut file = OpenOptions::new().write(true).create_new(true).open(&args[4])?;
    file.write_all(output.as_bytes())?;
    file.sync_all()?;
    println!("repertoire={} imported={} missing_reading={} unsupported_reading={} regional={} rows={} output_sha256={}",
        stats.repertoire, stats.imported, stats.missing_reading, stats.unsupported_reading,
        stats.regional, stats.imported * 4, hex(&sha256(output.as_bytes())?));
    Ok(())
}

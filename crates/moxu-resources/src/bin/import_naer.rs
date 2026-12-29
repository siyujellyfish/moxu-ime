//! Offline preparation from reviewed normalized UTF-8 tables, not XLSX.
//! Exact source digests are required; output is a staging input for compile_resource.
use moxu_resources::{hex, naer, parse_digest, sha256, words};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

fn source(
    path: &std::ffi::OsStr,
    expected: &std::ffi::OsStr,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(words::MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > words::MAX_SOURCE_BYTES
        || sha256(&bytes)? != parse_digest(expected.to_str().ok_or("invalid digest")?)?
    {
        return Err("source length or SHA-256 mismatch".into());
    }
    Ok(String::from_utf8(bytes)?)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 5 {
        return Err(
            "usage: import_naer OFFICIAL_COLUMNS_TSV SHA256 FREQUENCIES_TSV SHA256 NEW_OUTPUT_TSV"
                .into(),
        );
    }
    let pronunciations = source(&args[0], &args[1])?;
    let frequencies = source(&args[2], &args[3])?;
    let (output, stats) = naer::import(&pronunciations, &frequencies)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args[4])?;
    file.write_all(output.as_bytes())?;
    file.sync_all()?;
    println!(
        "tbcl_rows={} unsupported={} duplicate={} pronunciations={} words={} words_with_frequency={} frequency_rows={} index_rows={} output_sha256={}",
        stats.source_rows, stats.unsupported, stats.duplicate, stats.words.pronunciations,
        stats.words.words, stats.words.words_with_frequency, stats.words.frequency_rows,
        stats.words.index_rows, hex(&sha256(output.as_bytes())?)
    );
    Ok(())
}

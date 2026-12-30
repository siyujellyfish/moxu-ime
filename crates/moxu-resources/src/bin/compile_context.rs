//! Explicit offline compilation of approved, already segmented UTF-8 text.
use moxu_resources::{context, hex, parse_digest, sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 3 {
        return Err("usage: compile_context SEGMENTED_TSV SHA256 NEW_MODEL_TSV".into());
    }
    let expected = parse_digest(args[1].to_str().ok_or("digest")?)?;
    let mut bytes = Vec::new();
    File::open(&args[0])?
        .take(context::MAX_SOURCE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > context::MAX_SOURCE_BYTES || sha256(&bytes)? != expected {
        return Err("source length or SHA-256 mismatch".into());
    }
    let (model, stats) = context::compile(std::str::from_utf8(&bytes)?)?;
    let digest = sha256(model.as_bytes())?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args[2])?;
    output.write_all(model.as_bytes())?;
    output.sync_all()?;
    println!("source_sha256={} model_sha256={} sentences={} tokens={} distinct={} singleton_excluded={} budget_excluded={} bigrams={} trigrams={}",
        hex(&expected), hex(&digest), stats.sentences, stats.tokens, stats.distinct,
        stats.singleton_excluded, stats.budget_excluded, stats.bigrams, stats.trigrams);
    Ok(())
}

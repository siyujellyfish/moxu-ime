//! Prepare an explicitly approved detailed Mandarin export for offline training.
use moxu_resources::{corpus, hex, parse_digest, sha256, VerifiedResource};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 5 {
        return Err(
            "usage: prepare_corpus DETAILED_TSV SHA256 WORD_PACK MANIFEST_SHA NEW_DIRECTORY".into(),
        );
    }
    let approved = parse_digest(args[1].to_str().ok_or("source digest")?)?;
    let word_hash = parse_digest(args[3].to_str().ok_or("word digest")?)?;
    let mut bytes = Vec::new();
    File::open(&args[0])?
        .take(corpus::MAX_EXPORT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > corpus::MAX_EXPORT_BYTES || sha256(&bytes)? != approved {
        return Err("source length or SHA-256 mismatch".into());
    }
    let pack = VerifiedResource::load_dir(Path::new(&args[2]), word_hash)?;
    let result = corpus::prepare(std::str::from_utf8(&bytes)?, &pack)?;
    let root = Path::new(&args[4]);
    fs::create_dir(root)?;
    for (name, content) in [
        ("train.tsv", &result.train),
        ("holdout.tsv", &result.holdout),
        ("attribution.tsv", &result.attribution),
    ] {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(name))?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        println!(
            "prepared_file={name} sha256={}",
            hex(&sha256(content.as_bytes())?)
        );
    }
    let stats = result.stats;
    println!("source_sha256={} word_manifest_sha256={} source_rows={} missing_attribution={} unsupported={} duplicate_text={} budget_excluded={} train={} holdout={}",
        hex(&approved), hex(&word_hash), stats.source_rows, stats.missing_attribution,
        stats.unsupported, stats.duplicate_text, stats.budget_excluded, stats.train, stats.holdout);
    Ok(())
}

//! Explicit NAER milestone: verify and activate the actual staged word pack.
use moxu_core::input::InputMode;
use moxu_resources::{parse_digest, sha256, Manifest, Registry, VerifiedResource};
use std::{num::NonZeroU64, path::Path, time::Instant};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 4 {
        return Err("usage: naer_pack_smoke PACK MANIFEST_SHA TSV NEW_REGISTRY".into());
    }
    let root = Path::new(&args[0]);
    let approved = parse_digest(args[1].to_str().ok_or("manifest digest")?)?;
    let tsv = std::fs::read(&args[2])?;
    let manifest = Manifest::parse(&std::fs::read(root.join("manifest.mxr"))?)?;
    if manifest.source_hash() != sha256(&tsv)? {
        return Err("compiled source identity mismatch".into());
    }
    let start = Instant::now();
    let resource = VerifiedResource::load_dir(root, approved)?;
    let load_us = start.elapsed().as_micros();
    let mut registry = Registry::provision(Path::new(&args[3]))?;
    let engine = resource.activate(&mut registry, &[])?;
    let cases = [
        ("ai4", InputMode::Pinyin, "愛"),
        ("94", InputMode::Zhuyin, "愛"),
        ("ba5", InputMode::Pinyin, "吧"),
        ("187", InputMode::Zhuyin, "吧"),
        ("yin2hang2", InputMode::Pinyin, "銀行"),
        ("up6c;6", InputMode::Zhuyin, "銀行"),
    ];
    for (index, (key, mode, expected)) in cases.into_iter().enumerate() {
        let revision = NonZeroU64::new(index as u64 + 1).ok_or("revision")?;
        let set = engine.query(revision, key, mode);
        let mut offset = 0;
        let mut found = false;
        while let Some(page) = set.page(set.stamp(), offset, 64) {
            found |= page
                .items
                .iter()
                .any(|item| item.candidate().surface == expected && item.dictionary_id().is_some());
            offset += page.items.len();
            if found || offset >= page.total || page.items.is_empty() {
                break;
            }
        }
        if !found {
            return Err(format!("missing word {expected} for {key:?}").into());
        }
    }
    let size = std::fs::metadata(root.join("lexicon.mxd"))?.len()
        + std::fs::metadata(root.join("lexicon.mxf"))?.len();
    println!("NAER_PACK_VERIFIED binary_bytes={size} load_us={load_us} lookups=6/6");
    Ok(())
}

//! Real symbol resource lookup, including exact Unicode sequence identity.
use moxu_core::lexicon::{Lexicon, Mode};
use moxu_resources::{parse_digest, VerifiedResource};
use std::{fs, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 2 {
        return Err("usage: symbol_pack_smoke PACK MANIFEST_SHA".into());
    }
    let approved = parse_digest(args[1].to_str().ok_or("manifest digest")?)?;
    let root = Path::new(&args[0]);
    // Only compiler-created temporary staging files are used by this probe.
    let manifest = fs::read(root.join("manifest.mxr"))?;
    let rows = fs::read(root.join("lexicon.mxd"))?;
    let index = fs::read(root.join("lexicon.mxf"))?;
    let _verified = VerifiedResource::verify_indexed(approved, &manifest, &rows, &index)?;
    let lexicon = Lexicon::from_indexed_binary(&rows, &index)?;
    for (key, expected) in [("星星", "★"), ("星星", "☆")] {
        let page = lexicon.lookup_page(Mode::Symbol, key, 0, 64);
        if !page.entries.iter().any(|row| row.surface == expected) {
            return Err(format!("missing symbol {expected}").into());
        }
    }
    for expected in ["👍", "❤️", "👩‍💻", "👍🏻"] {
        if !lexicon.entries().any(|row| row.surface == expected) {
            return Err(format!("missing fully-qualified emoji {expected}").into());
        }
    }
    println!(
        "SYMBOL_PACK_VERIFIED rows={} exact_symbols=2/2 sequence_presence=4/4",
        lexicon.entries().count()
    );
    Ok(())
}

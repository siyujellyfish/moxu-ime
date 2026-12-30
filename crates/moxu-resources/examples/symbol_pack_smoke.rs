//! Real symbol resource lookup, including exact Unicode sequence identity.
use moxu_core::{
    input::{Eligibility, InputMode, Origin},
    lexicon::{Lexicon, Mode},
    phonetic::ZhuyinLayout,
    snapshot::{expand_related_symbols, query_exact, ExactQuery, ExactSource, Stamp},
};
use moxu_resources::{parse_digest, VerifiedResource};
use std::{fs, num::NonZeroU32, num::NonZeroU64, path::Path};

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
    // The parent is an original phonetic fixture; the symbol module
    // below is the real CLDR resource. Check snapshot merge and identity
    // without requiring another Unicode/NAER download in this milestone.
    let parents = Lexicon::from_tsv("pinyin\txingxing\t星星\t300\n")?;
    let parent_generation = NonZeroU32::new(1).ok_or("parent generation")?;
    let symbol_generation = NonZeroU32::new(2).ok_or("symbol generation")?;
    let stamp = Stamp {
        generation: NonZeroU32::new(3).ok_or("scope generation")?,
        revision: NonZeroU64::new(1).ok_or("revision")?,
    };
    let layout = ZhuyinLayout::default();
    let sources = [ExactSource {
        generation: parent_generation,
        lexicon: &parents,
        personalization: None,
    }];
    let mut candidates = query_exact(ExactQuery {
        stamp,
        raw: "xingxing",
        mode: InputMode::Pinyin,
        layout: &layout,
        eligibility: Eligibility::Allowed,
        sources: &sources,
    })?;
    expand_related_symbols(
        &mut candidates,
        ExactSource {
            generation: symbol_generation,
            lexicon: &lexicon,
            personalization: None,
        },
    )?;
    let page = candidates.page(stamp, 0, 9).ok_or("candidate page")?;
    for expected in ["★", "☆"] {
        let item = page
            .items
            .iter()
            .find(|item| item.candidate().surface == expected)
            .ok_or("missing related symbol")?;
        let id = item.dictionary_id().ok_or("symbol dictionary identity")?;
        if item.candidate().origin != Origin::Symbol || id.generation != symbol_generation {
            return Err("wrong related symbol identity".into());
        }
        let row = lexicon
            .lookup(Mode::Symbol, "星星", 64)
            .into_iter()
            .find(|row| row.surface == expected)
            .ok_or("symbol row")?;
        if lexicon.entry_id(row) != Some(id.row.get()) {
            return Err("wrong related symbol row".into());
        }
    }
    println!(
        "SYMBOL_PACK_VERIFIED rows={} exact_symbols=2/2 sequence_presence=4/4 related_snapshot=2/2",
        lexicon.entries().count()
    );
    Ok(())
}

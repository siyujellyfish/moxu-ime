//! Test-only binary compiler. Refuses to overwrite an existing output.
use moxu_core::lexicon::{Lexicon, MAX_RESOURCE_BYTES};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let input = args.next().ok_or("expected source TSV path")?;
    let output = args.next().ok_or("expected output path")?;
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    let mut text = String::new();
    File::open(input)?
        .take(MAX_RESOURCE_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    let dictionary = Lexicon::from_tsv(&text)?;
    let binary = dictionary.to_binary();
    assert_eq!(Lexicon::from_binary(&binary)?.to_binary(), binary);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(output)?;
    file.write_all(&binary)?;
    file.sync_all()?;
    println!("compiled {} bytes; binary roundtrip verified", binary.len());
    Ok(())
}

//! Offline deterministic compiler; writes only into a new staging directory.
//! Output is not an approved resource until its manifest is independently reviewed.
use moxu_core::lexicon::MAX_RESOURCE_BYTES;
use moxu_resources::{compile_indexed, hex, sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

fn write_new(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(data)?;
    file.sync_all()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let source = args.next().ok_or("expected source TSV path")?;
    let staging = args.next().ok_or("expected new staging directory")?;
    let mut label = || -> Result<String, Box<dyn std::error::Error>> {
        args.next()
            .ok_or("expected version/source/license")?
            .into_string()
            .map_err(|_| "invalid metadata".into())
    };
    let version = label()?;
    let origin = label()?;
    let license = label()?;
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    let mut text = Vec::new();
    File::open(source)?
        .take(MAX_RESOURCE_BYTES as u64 + 1)
        .read_to_end(&mut text)?;
    let pack = compile_indexed(&text, &version, &origin, &license)?;
    let staging = Path::new(&staging);
    std::fs::create_dir(staging)?;
    write_new(&staging.join("lexicon.mxd"), &pack.rows)?;
    write_new(&staging.join("lexicon.mxf"), &pack.index)?;
    let encoded = pack.manifest.encode();
    write_new(&staging.join("manifest.mxr"), encoded.as_bytes())?;
    println!(
        "staged {} row bytes + {} index bytes; manifest SHA-256 {}",
        pack.rows.len(),
        pack.index.len(),
        hex(&sha256(encoded.as_bytes())?)
    );
    Ok(())
}

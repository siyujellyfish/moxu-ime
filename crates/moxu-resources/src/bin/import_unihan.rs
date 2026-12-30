//! Offline preparation only. No network or automatic source approval.
//! Write the catalog last; an interrupted staging directory is incomplete.
use moxu_resources::{compile_indexed, hex, parse_digest, sha256, unihan};
use std::{
    fmt::Write as _,
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

fn source(
    path: &std::ffi::OsStr,
    expected: &std::ffi::OsStr,
) -> Result<String, Box<dyn std::error::Error>> {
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

fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.len() != 5 {
        return Err(
            "usage: import_unihan READINGS SHA256 VERSION LICENSE_LABEL NEW_STAGING_DIR".into(),
        );
    }
    let readings = source(&args[0], &args[1])?;
    let version = args[2].to_str().ok_or("invalid version")?;
    let license = args[3].to_str().ok_or("invalid license label")?;
    let (shards, stats) = unihan::import(&readings)?;
    let staging = Path::new(&args[4]);
    std::fs::create_dir(staging)?;
    let mut catalog = format!(
        "MXU1\nsource_sha256={}\nshards={}\n",
        hex(&sha256(readings.as_bytes())?),
        shards.len()
    );
    for (number, shard) in shards.iter().enumerate() {
        let id = format!("{}-{number:04}", shard.mode);
        let pack = compile_indexed(shard.tsv.as_bytes(), version, "Unihan-kMandarin", license)?;
        let path = staging.join(&id);
        std::fs::create_dir(&path)?;
        write_new(&path.join("source.tsv"), shard.tsv.as_bytes())?;
        write_new(&path.join("lexicon.mxd"), &pack.rows)?;
        write_new(&path.join("lexicon.mxf"), &pack.index)?;
        let manifest = pack.manifest.encode();
        write_new(&path.join("manifest.mxr"), manifest.as_bytes())?;
        // Key boundaries are literal TSV fields; spaces (first tone) are significant.
        writeln!(
            &mut catalog,
            "{id}\t{}\t{}\t{}\t{}\t{}",
            shard.mode,
            shard.first_key,
            shard.last_key,
            shard.rows,
            hex(&sha256(manifest.as_bytes())?)
        )?;
    }
    write_new(&staging.join("catalog.mxu"), catalog.as_bytes())?;
    println!(
        "readings={} pinyin={} zhuyin={} unsupported_reading={} unsupported_zhuyin={} regional={} supplementary_pinyin={} shards={} catalog_sha256={}",
        stats.readings, stats.pinyin_characters, stats.zhuyin_characters,
        stats.unsupported_reading, stats.unsupported_zhuyin, stats.regional,
        stats.supplementary_pinyin, shards.len(), hex(&sha256(catalog.as_bytes())?)
    );
    Ok(())
}

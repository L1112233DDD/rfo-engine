//! Release signing tool.
//!   rfo-sign keygen <public-key-file>
//!   rfo-sign release <asset-dir> <version>   (writes manifest.json and manifest.sig)

#[allow(dead_code)]
#[path = "../manifest.rs"]
mod manifest;

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::{Signer, SigningKey};
use manifest::{FileEntry, Manifest};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const PUBLIC_KEY_HEX: &str = include_str!("../../update.pub");

fn private_key_path() -> Result<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .context("USERPROFILE is not set")?;
    Ok(PathBuf::from(home).join(".rfo-signing").join("ed25519.key"))
}

fn keygen(public_out: &Path) -> Result<()> {
    let path = private_key_path()?;
    ensure!(!path.exists(), "{} already exists; not overwriting", path.display());
    fs::create_dir_all(path.parent().context("key folder")?)?;
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| anyhow::anyhow!("system RNG: {e}"))?;
    let key = SigningKey::from_bytes(&seed);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?
        .write_all(manifest::encode_hex(&seed).as_bytes())?;
    fs::write(public_out, format!("{}\n", manifest::encode_hex(key.verifying_key().as_bytes())))?;
    println!("private key: {}", path.display());
    println!("public key : {}", public_out.display());
    Ok(())
}

fn release(dir: &Path, version: &str) -> Result<()> {
    let path = private_key_path()?;
    let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let seed = manifest::decode_hex32(text.trim()).context("private key file is malformed")?;
    let key = SigningKey::from_bytes(&seed);
    let public = manifest::parse_public_key(PUBLIC_KEY_HEX)?;
    ensure!(key.verifying_key() == public, "private key does not match launcher/update.pub");

    let mut files = Vec::new();
    for name in manifest::ASSETS {
        let data = fs::read(dir.join(name)).with_context(|| format!("read {name}"))?;
        files.push(FileEntry {
            name: name.into(),
            sha256: manifest::sha256_hex(&data),
            size: data.len() as u64,
        });
    }
    let bytes = serde_json::to_vec_pretty(&Manifest { version: version.into(), files })?;
    let sig = key.sign(&bytes).to_bytes();
    manifest::verify_manifest(&bytes, &sig, &public)?;
    fs::write(dir.join("manifest.json"), &bytes)?;
    fs::write(dir.join("manifest.sig"), sig)?;
    println!("signed {version} in {}", dir.display());
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["keygen", out] => keygen(Path::new(out)),
        ["release", dir, version] => release(Path::new(dir), version),
        _ => bail!("usage: rfo-sign keygen <public-key-file> | release <asset-dir> <version>"),
    }
}

//! Signed release manifest: parsing and verification. Pure, shared with `rfo-sign`.

use anyhow::{bail, ensure, Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const BRIDGE_ASSET: &str = "rfo_bridge.dll";
pub const LAUNCHER_ASSET: &str = "rfo-launcher.exe";
/// Install order: the launcher goes last so a failure never leaves it newer than the bridge.
pub const ASSETS: [&str; 2] = [BRIDGE_ASSET, LAUNCHER_ASSET];
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;
pub const MAX_SIG_BYTES: u64 = 64;
pub const MAX_ASSET_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub files: Vec<FileEntry>,
}

pub fn parse_public_key(hex: &str) -> Result<VerifyingKey> {
    let bytes = decode_hex32(hex.trim()).context("public key must be 64 hex digits")?;
    VerifyingKey::from_bytes(&bytes).context("invalid public key")
}

pub fn decode_hex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    encode_hex(&Sha256::digest(bytes))
}

/// Verifies the signature over the exact manifest bytes, then parses and checks the contents.
pub fn verify_manifest(bytes: &[u8], sig: &[u8], key: &VerifyingKey) -> Result<Manifest> {
    ensure!(bytes.len() as u64 <= MAX_MANIFEST_BYTES, "manifest too large");
    let sig = Signature::from_slice(sig).context("malformed signature")?;
    if key.verify_strict(bytes, &sig).is_err() {
        bail!("manifest signature does not match");
    }
    let manifest: Manifest = serde_json::from_slice(bytes).context("parse manifest")?;
    Version::parse(&manifest.version).context("manifest version")?;
    ensure!(manifest.files.len() == ASSETS.len(), "unexpected file list in manifest");
    for name in ASSETS {
        let entry = manifest.entry(name)?;
        ensure!(entry.size > 0 && entry.size <= MAX_ASSET_BYTES, "{name}: size out of range");
        ensure!(decode_hex32(&entry.sha256).is_some(), "{name}: malformed sha256");
    }
    Ok(manifest)
}

/// `true` for a newer release, `false` for the installed one; an older one is an error.
pub fn is_upgrade(current: &str, offered: &str) -> Result<bool> {
    let current = Version::parse(current).context("installed version")?;
    let offered = Version::parse(offered).context("offered version")?;
    ensure!(
        offered >= current,
        "refusing downgrade: release {offered} is older than installed {current}"
    );
    Ok(offered > current)
}

impl Manifest {
    pub fn entry(&self, name: &str) -> Result<&FileEntry> {
        self.files
            .iter()
            .find(|f| f.name == name)
            .with_context(|| format!("manifest has no {name}"))
    }

    pub fn verify_file(&self, name: &str, data: &[u8]) -> Result<()> {
        let entry = self.entry(name)?;
        ensure!(data.len() as u64 == entry.size, "{name}: size mismatch");
        ensure!(sha256_hex(data).eq_ignore_ascii_case(&entry.sha256), "{name}: sha256 mismatch");
        Ok(())
    }
}

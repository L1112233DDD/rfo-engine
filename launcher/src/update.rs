//! GitHub release check, download and install. Never reads or writes rfo.toml.

use crate::manifest::{self, Manifest, ASSETS, BRIDGE_ASSET, LAUNCHER_ASSET};
use anyhow::{bail, ensure, Context, Result};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RELEASES: &str = "https://github.com/L1112233DDD/rfo-engine/releases";
const PUBLIC_KEY_HEX: &str = include_str!("../update.pub");
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

fn https_get(url: &str, limit: u64, progress: &dyn Fn(u64)) -> Result<Vec<u8>> {
    let agent = ureq::AgentBuilder::new()
        .https_only(true)
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent("rfo-launcher")
        .build();
    let response = match agent.get(url).call() {
        Ok(response) => response,
        Err(ureq::Error::Status(404, _)) => bail!("no published release found"),
        Err(e) => return Err(e).with_context(|| format!("download {url}")),
    };
    let mut data = Vec::new();
    let mut reader = response.into_reader().take(limit + 1);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut chunk).with_context(|| format!("read {url}"))?;
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n]);
        progress(data.len() as u64);
    }
    ensure!(data.len() as u64 <= limit, "download exceeds size limit: {url}");
    Ok(data)
}

/// Returns the signed manifest of the latest release when it is newer than this build.
pub fn check() -> Result<Option<Manifest>> {
    let key = manifest::parse_public_key(PUBLIC_KEY_HEX)?;
    let bytes = https_get(&format!("{RELEASES}/latest/download/manifest.json"), manifest::MAX_MANIFEST_BYTES, &|_| ())?;
    let sig = https_get(&format!("{RELEASES}/latest/download/manifest.sig"), manifest::MAX_SIG_BYTES, &|_| ())?;
    let latest = manifest::verify_manifest(&bytes, &sig, &key)?;
    Ok(manifest::is_upgrade(CURRENT_VERSION, &latest.version)?.then_some(latest))
}

/// Downloads the assets of a verified manifest and installs them. Returns log lines.
/// `progress` gets the bytes received so far and the total.
pub fn download_and_install(
    release: &Manifest,
    self_exe: &Path,
    vodka_mods: Option<&Path>,
    progress: &dyn Fn(u64, u64),
) -> Result<Vec<String>> {
    ensure!(manifest::is_upgrade(CURRENT_VERSION, &release.version)?, "already up to date");
    let total = release.files.iter().map(|f| f.size).sum();
    let mut before = 0;
    let mut files = Vec::new();
    for name in ASSETS {
        let url = format!("{RELEASES}/download/v{}/{name}", release.version);
        let size = release.entry(name)?.size;
        files.push((name, https_get(&url, size, &|n| progress(before + n, total))?));
        before += size;
    }
    install(release, &files, self_exe, vodka_mods)
}

/// Checks every hash first, then replaces the files next to the launcher, then the VODKA copy.
pub fn install(
    release: &Manifest,
    files: &[(&str, Vec<u8>)],
    self_exe: &Path,
    vodka_mods: Option<&Path>,
) -> Result<Vec<String>> {
    let app_dir = self_exe.parent().context("launcher has no parent folder")?;
    let mut plan = Vec::new();
    let mut bridge: &[u8] = &[];
    for name in ASSETS {
        let (_, data) = files
            .iter()
            .find(|(n, _)| *n == name)
            .with_context(|| format!("{name} was not downloaded"))?;
        release.verify_file(name, data)?;
        if name == BRIDGE_ASSET {
            bridge = data;
        }
        let target = if name == LAUNCHER_ASSET { self_exe.to_path_buf() } else { app_dir.join(name) };
        plan.push((target, data));
    }

    let staged = plan
        .iter()
        .map(|(target, data)| stage(target, data))
        .collect::<Result<Vec<_>>>()?;
    let mut replaced: Vec<(&Path, bool)> = Vec::new();
    for ((target, _), new) in plan.iter().zip(&staged) {
        let existed = target.exists();
        if let Err(e) = swap_in(new, target) {
            for (done, had_original) in replaced.iter().rev() {
                // Best effort: the .bak stays on disk if restoring fails.
                let _ = if *had_original {
                    fs::rename(sibling(done, ".bak"), done)
                } else {
                    fs::remove_file(done)
                };
            }
            for leftover in &staged {
                let _ = fs::remove_file(leftover);
            }
            return Err(e);
        }
        replaced.push((target.as_path(), existed));
    }

    let mut log = vec![format!("[rfo] updated to {} in {}", release.version, app_dir.display())];
    // A mod that is switched off or absent stays so; the next join puts the new one in.
    if let Some(asi) = vodka_mods.map(|m| m.join("rfo_bridge.asi")).filter(|p| p.is_file()) {
        log.push(install_bridge_asi(bridge, &asi));
    }
    Ok(log)
}

/// The game's copy is only ever replaced in place; a held file is skipped, not moved aside.
fn install_bridge_asi(data: &[u8], target: &Path) -> String {
    let close_game = "close the game; the next join puts it in place";
    if let Err(e) = fs::OpenOptions::new().write(true).open(target) {
        return format!(
            "[rfo] VODKA bridge skipped: {} is in use or not writable ({e}); {close_game}",
            target.display()
        );
    }
    let result = stage(target, data).and_then(|new| {
        let replaced = backup(target).and_then(|_| fs::rename(&new, target).context("replace"));
        if replaced.is_err() {
            let _ = fs::remove_file(&new);
        }
        replaced
    });
    match result {
        Ok(()) => format!("[rfo] VODKA bridge updated: {}", target.display()),
        Err(e) => format!("[rfo] VODKA bridge skipped: {e:#}; {close_game}"),
    }
}

fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

pub(crate) fn stage(target: &Path, data: &[u8]) -> Result<PathBuf> {
    let new = sibling(target, ".new");
    let write = || -> std::io::Result<()> {
        let mut file = fs::File::create(&new)?;
        file.write_all(data)?;
        file.sync_all()
    };
    write().with_context(|| format!("write {}", new.display()))?;
    Ok(new)
}

/// A previous .bak can still be mapped by a process; it can be renamed but not deleted.
fn free_slot(path: &Path) -> Result<()> {
    if path.exists() && fs::remove_file(path).is_err() {
        let stamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
        fs::rename(path, sibling(path, &format!(".old-{stamp}")))
            .with_context(|| format!("move aside {}", path.display()))?;
    }
    Ok(())
}

fn backup(target: &Path) -> Result<()> {
    if target.exists() {
        let bak = sibling(target, ".bak");
        free_slot(&bak)?;
        fs::copy(target, &bak).with_context(|| format!("back up {}", target.display()))?;
    }
    Ok(())
}

/// Replaces `target` with `new`, keeping `target.bak`. Works on a running exe or loaded DLL.
fn swap_in(new: &Path, target: &Path) -> Result<()> {
    backup(target)?;
    if fs::rename(new, target).is_ok() {
        return Ok(());
    }
    let bak = sibling(target, ".bak");
    free_slot(&bak)?;
    fs::rename(target, &bak).with_context(|| format!("rename {}", target.display()))?;
    if let Err(e) = fs::rename(new, target) {
        fs::rename(&bak, target).with_context(|| format!("restore {}", target.display()))?;
        return Err(e).with_context(|| format!("replace {}", target.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{sha256_hex, verify_manifest, FileEntry};
    use ed25519_dalek::{Signer, SigningKey};

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn release(version: &str, bridge: &[u8], launcher: &[u8]) -> Manifest {
        let entry = |name: &str, data: &[u8]| FileEntry {
            name: name.into(),
            sha256: sha256_hex(data),
            size: data.len() as u64,
        };
        Manifest {
            version: version.into(),
            files: vec![entry(BRIDGE_ASSET, bridge), entry(LAUNCHER_ASSET, launcher)],
        }
    }

    fn signed(m: &Manifest, signer: &SigningKey) -> (Vec<u8>, Vec<u8>) {
        let bytes = serde_json::to_vec(m).unwrap();
        let sig = signer.sign(&bytes).to_bytes().to_vec();
        (bytes, sig)
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rfo-update-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("app")).unwrap();
            fs::create_dir_all(dir.join("mods")).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn signature_accepts_only_exact_bytes_and_key() {
        let m = release("0.3.0", b"bridge", b"launcher");
        let (bytes, sig) = signed(&m, &key(1));
        let public = key(1).verifying_key();
        assert_eq!(verify_manifest(&bytes, &sig, &public).unwrap(), m);
        assert!(verify_manifest(&bytes, &sig, &key(2).verifying_key()).is_err());
        let mut tampered = bytes.clone();
        tampered.push(b' ');
        assert!(verify_manifest(&tampered, &sig, &public).is_err());
        assert!(verify_manifest(&bytes, &sig[..63], &public).is_err());
    }

    #[test]
    fn a_switched_off_bridge_is_not_switched_on_by_an_update() {
        let t = TempDir::new("off");
        let (app, mods) = (t.0.join("app"), t.0.join("mods"));
        fs::write(mods.join("rfo_bridge.asi.disabled"), b"old asi").unwrap();
        let m = release("9.0.0", b"new dll", b"new exe");
        let files = [(BRIDGE_ASSET, b"new dll".to_vec()), (LAUNCHER_ASSET, b"new exe".to_vec())];
        install(&m, &files, &app.join(LAUNCHER_ASSET), Some(&mods)).unwrap();
        assert!(!mods.join("rfo_bridge.asi").exists());
    }

    #[test]
    fn signed_manifest_with_wrong_file_list_is_rejected() {
        let public = key(1).verifying_key();
        let mut traversal = release("0.3.0", b"a", b"b");
        traversal.files[0].name = "..\\rfo.toml".into();
        let mut extra = release("0.3.0", b"a", b"b");
        extra.files.push(extra.files[0].clone());
        let mut huge = release("0.3.0", b"a", b"b");
        huge.files[1].size = manifest::MAX_ASSET_BYTES + 1;
        for bad in [traversal, extra, huge] {
            let (bytes, sig) = signed(&bad, &key(1));
            assert!(verify_manifest(&bytes, &sig, &public).is_err());
        }
    }

    #[test]
    fn hash_and_size_must_match() {
        let m = release("0.3.0", b"bridge", b"launcher");
        assert!(m.verify_file(BRIDGE_ASSET, b"bridge").is_ok());
        assert!(m.verify_file(BRIDGE_ASSET, b"bridgE").is_err());
        assert!(m.verify_file(BRIDGE_ASSET, b"bridge!").is_err());
    }

    #[test]
    fn versions_never_go_backwards() {
        assert!(manifest::is_upgrade("0.2.0", "0.2.1").unwrap());
        assert!(manifest::is_upgrade("0.9.0", "0.10.0").unwrap());
        assert!(!manifest::is_upgrade("0.2.0", "0.2.0").unwrap());
        assert!(manifest::is_upgrade("0.2.0", "0.1.9").is_err());
        assert!(manifest::is_upgrade("0.2.0", "0.2.0-rc1").is_err());
        assert!(manifest::is_upgrade("0.2.0", "latest").is_err());
    }

    #[test]
    fn embedded_public_key_is_set() {
        let key = manifest::parse_public_key(PUBLIC_KEY_HEX).unwrap();
        assert!(!key.is_weak());
    }

    #[test]
    fn install_replaces_with_backups_and_leaves_config() {
        let t = TempDir::new("ok");
        let (app, mods) = (t.0.join("app"), t.0.join("mods"));
        let exe = app.join("renamed-launcher.exe");
        fs::write(&exe, b"old exe").unwrap();
        fs::write(app.join(BRIDGE_ASSET), b"old dll").unwrap();
        fs::write(mods.join("rfo_bridge.asi"), b"old asi").unwrap();
        fs::write(app.join("rfo.toml"), b"app cfg").unwrap();
        fs::write(mods.join("rfo.toml"), b"mods cfg").unwrap();
        let m = release("9.0.0", b"new dll", b"new exe");
        let files = [(BRIDGE_ASSET, b"new dll".to_vec()), (LAUNCHER_ASSET, b"new exe".to_vec())];
        install(&m, &files, &exe, Some(&mods)).unwrap();
        let read = |p: PathBuf| fs::read(p).unwrap();
        assert_eq!(read(exe.clone()), b"new exe");
        assert_eq!(read(sibling(&exe, ".bak")), b"old exe");
        assert_eq!(read(app.join(BRIDGE_ASSET)), b"new dll");
        assert_eq!(read(app.join("rfo_bridge.dll.bak")), b"old dll");
        assert_eq!(read(mods.join("rfo_bridge.asi")), b"new dll");
        assert_eq!(read(mods.join("rfo_bridge.asi.bak")), b"old asi");
        assert_eq!(read(app.join("rfo.toml")), b"app cfg");
        assert_eq!(read(mods.join("rfo.toml")), b"mods cfg");
    }

    #[test]
    fn one_bad_hash_replaces_nothing() {
        let t = TempDir::new("bad");
        let app = t.0.join("app");
        let exe = app.join(LAUNCHER_ASSET);
        fs::write(&exe, b"old exe").unwrap();
        fs::write(app.join(BRIDGE_ASSET), b"old dll").unwrap();
        let m = release("9.0.0", b"new dll", b"new exe");
        let files = [(BRIDGE_ASSET, b"new dll".to_vec()), (LAUNCHER_ASSET, b"evil".to_vec())];
        assert!(install(&m, &files, &exe, None).is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"old exe");
        assert_eq!(fs::read(app.join(BRIDGE_ASSET)).unwrap(), b"old dll");
    }

    /// A real running image: replaceable next to the launcher, skipped in VODKA\mods.
    #[cfg(windows)]
    #[test]
    fn running_image_is_swapped_for_self_and_skipped_for_vodka() {
        let t = TempDir::new("run");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let exe = t.0.join("app").join(LAUNCHER_ASSET);
        let asi = t.0.join("mods").join("rfo_bridge.asi");
        fs::copy(system.join("PING.EXE"), &exe).unwrap();
        fs::copy(system.join("PING.EXE"), &asi).unwrap();
        let spawn = |path: &Path| {
            std::process::Command::new(path)
                .args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut children = [spawn(&exe), spawn(&asi)];
        let original = fs::read(&asi).unwrap();
        let m = release("9.0.0", b"new dll", b"new exe");
        let files = [(BRIDGE_ASSET, b"new dll".to_vec()), (LAUNCHER_ASSET, b"new exe".to_vec())];
        let result = install(&m, &files, &exe, Some(&t.0.join("mods")));
        let after = (fs::read(&exe).unwrap(), fs::read(&asi).unwrap());
        for child in &mut children {
            let _ = child.kill();
            let _ = child.wait();
        }
        let log = result.unwrap();
        assert_eq!(after.0, b"new exe");
        assert_eq!(after.1, original);
        assert!(log.iter().any(|l| l.contains("VODKA bridge skipped")));
    }
}

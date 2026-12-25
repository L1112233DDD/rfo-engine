//! rfo.toml (shared with the bridge) and launcher.json (this program only).

use crate::servers::{parse_target, Book};
use crate::update;
use anyhow::{Context, Result};
use rfo_shared::RfoConfig;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub fn default_config_path() -> PathBuf {
    // Prefer config next to the executable; fall back to cwd/config.
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("rfo.toml");
            if p.exists() { return p; }
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let p = cwd.join("config").join("rfo.toml");
    if p.exists() { return p; }
    cwd.join("rfo.toml")
}

pub fn load(path: &Path) -> Result<RfoConfig> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&text).context("parse toml")
}

/// This computer's own name and token; they belong together. Kept apart from the configs written
/// for the game, which may hold those of an account.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub name: String,
    pub token: String,
}

impl Identity {
    pub fn of(cfg: &RfoConfig) -> Option<Self> {
        let known = !cfg.player_token.trim().is_empty();
        known.then(|| Self { name: cfg.player_name.clone(), token: cfg.player_token.clone() })
    }

    fn give(self, cfg: &mut RfoConfig) {
        (cfg.player_name, cfg.player_token) = (self.name, self.token);
    }

    pub fn load(path: &Path) -> Option<Self> {
        let kept: Self = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        (!kept.token.trim().is_empty()).then_some(kept)
    }

    /// Writes only what is new.
    pub fn save(&self, path: &Path) -> Result<()> {
        if Self::load(path).as_ref() == Some(self) {
            return Ok(());
        }
        replace(path, &serde_json::to_vec_pretty(self).context("serialize identity")?)
    }
}

/// The launcher's own config, completed from the kept identity and the config installed with the
/// mods, and whether that changed it.
pub fn adopt(own: Option<RfoConfig>, kept: Option<Identity>, installed: Option<RfoConfig>) -> (RfoConfig, bool) {
    let kept = kept.or_else(|| installed.as_ref().and_then(Identity::of));
    match (own, installed) {
        (Some(own), _) if Identity::of(&own).is_some() => (own, false),
        (own, installed) => {
            let mut save = own.is_none() && installed.is_some();
            let mut cfg = own.or(installed).unwrap_or_default();
            cfg.servers.clear();
            if let Some(kept) = kept {
                kept.give(&mut cfg);
                save = true;
            }
            (cfg, save)
        }
    }
}

/// Puts this computer's own name and token into a config written for the game, if there is one.
pub fn disown(path: &Path, own: &RfoConfig) -> Result<()> {
    let Ok(mut cfg) = load(path) else { return Ok(()) };
    if let Some(own) = Identity::of(own).filter(|own| Identity::of(&cfg).as_ref() != Some(own)) {
        own.give(&mut cfg);
        save(path, &cfg)?;
    }
    Ok(())
}

/// The token proves ownership of the player name on the server, so losing it locks the player out.
pub fn reset(current: &RfoConfig) -> RfoConfig {
    RfoConfig {
        player_name: current.player_name.clone(),
        player_token: current.player_token.clone(),
        server_addr: current.server_addr.clone(),
        ..RfoConfig::default()
    }
}

/// Writes a sibling file and renames it over `path`, so a crash never leaves a cut-off file.
pub fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).ok();
    }
    let new = update::stage(path, bytes)?;
    if let Err(e) = fs::rename(&new, path) {
        let _ = fs::remove_file(&new);
        return Err(e).with_context(|| format!("write {}", path.display()));
    }
    Ok(())
}

pub fn save(path: &Path, cfg: &RfoConfig) -> Result<()> {
    replace(path, toml::to_string_pretty(cfg).context("serialize toml")?.as_bytes())
}

/// The account the player signed in to.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub addr: String,
    pub name: String,
    pub token: String,
    /// The token was made from a password, so the player can sign in on another computer.
    #[serde(default)]
    pub password: bool,
    /// What the server calls its accounts. Empty before 0.3.0, until the server has answered.
    #[serde(default)]
    pub realm: String,
}

/// Without the token, which must not reach a log.
impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Account({} at {})", self.name, self.addr)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub lang: String,
    /// `dark` or `light`.
    pub theme: String,
    pub auto_update: bool,
    pub minimize_on_join: bool,
    /// Open `rfo://` invite links with this program.
    pub links: bool,
    pub servers: Book,
    /// Names only: a friend counts as online while on one of the servers in `servers`.
    pub friends: Vec<String>,
    pub account: Option<Account>,
    /// When the newest message read in each conversation was sent; the key is a name in lower case.
    pub read: BTreeMap<String, u64>,
    /// See `host_realm`.
    pub hosted: String,
    /// See `lock_own`.
    pub locked: Vec<String>,
}

const MAX_FRIENDS: usize = 100;
const MAX_LOCKED: usize = 64;

fn own_key(name: &str, realm: &str) -> String {
    format!("{}\n{realm}", name.trim().to_lowercase())
}

impl Prefs {
    pub fn add_friend(&mut self, name: String) {
        let known = self.friends.iter().any(|f| f.to_lowercase() == name.to_lowercase());
        if !known && self.friends.len() < MAX_FRIENDS {
            self.friends.push(name);
        }
    }

    /// What the server on this computer calls its accounts. Without a database it cannot keep that itself, and a
    /// password would no longer give the same token after its next start.
    pub fn host_realm(&mut self) -> String {
        if self.hosted.is_empty() {
            self.hosted = uuid::Uuid::new_v4().simple().to_string();
        }
        self.hosted.clone()
    }

    /// A name used on this computer has a password at the server that calls its accounts `realm`: only the password opens
    /// the name there from now on, and the computer's own token is no longer sent for it.
    pub fn lock_own(&mut self, name: &str, realm: &str) {
        let key = own_key(name, realm);
        if realm.is_empty() || self.locked.contains(&key) {
            return;
        }
        if self.locked.len() >= MAX_LOCKED {
            self.locked.remove(0);
        }
        self.locked.push(key);
    }

    pub fn unlock_own(&mut self, name: &str, realm: &str) {
        let key = own_key(name, realm);
        self.locked.retain(|k| *k != key);
    }

    pub fn own_is_locked(&self, name: &str, realm: &str) -> bool {
        !realm.is_empty() && self.locked.contains(&own_key(name, realm))
    }
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            lang: "ar".into(),
            theme: "dark".into(),
            auto_update: true,
            minimize_on_join: true,
            links: true,
            servers: Book::default(),
            friends: Vec::new(),
            account: None,
            read: BTreeMap::new(),
            hosted: String::new(),
            locked: Vec::new(),
        }
    }
}

pub fn prefs_path(config: &Path) -> PathBuf {
    config.with_file_name("launcher.json")
}

/// The first start takes the server of rfo.toml. A damaged file is kept aside as `.bad`.
pub fn load_prefs(path: &Path, server_addr: &str) -> Prefs {
    let fresh = || {
        let mut prefs = Prefs::default();
        if let Some(addr) = parse_target(server_addr) {
            prefs.servers.save(&addr, "", true);
        }
        prefs
    };
    let Ok(text) = fs::read_to_string(path) else { return fresh() };
    match serde_json::from_str::<Prefs>(&text) {
        Ok(mut prefs) => {
            prefs.servers = prefs.servers.sanitized();
            if prefs.lang != "en" {
                prefs.lang = "ar".into();
            }
            if prefs.theme != "light" {
                prefs.theme = "dark".into();
            }
            prefs.friends.truncate(MAX_FRIENDS);
            prefs.account = prefs.account.filter(|a| parse_target(&a.addr).is_some_and(|addr| addr == a.addr) && !a.token.is_empty());
            prefs
        }
        Err(_) => {
            let _ = fs::rename(path, path.with_extension("json.bad"));
            fresh()
        }
    }
}

pub fn save_prefs(path: &Path, prefs: &Prefs) -> Result<()> {
    replace(path, &serde_json::to_vec_pretty(prefs).context("serialize preferences")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("rfo-config-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn names(&self) -> Vec<String> {
            let mut n: Vec<_> =
                fs::read_dir(&self.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            n.sort();
            n
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_config_without_a_token_keeps_the_registered_player() {
        let with = |name: &str, token: &str| RfoConfig { player_name: name.into(), player_token: token.into(), ..RfoConfig::default() };
        let who = |r: (RfoConfig, bool)| (r.0.player_name, r.0.player_token, r.1);
        let registered = || Some(with("A", "t1"));
        assert_eq!(who(adopt(Some(with("Player", " ")), None, registered())), ("A".into(), "t1".into(), true));
        assert_eq!(who(adopt(Some(with("B", "t2")), None, registered())), ("B".into(), "t2".into(), false));
        assert_eq!(who(adopt(None, None, registered())), ("A".into(), "t1".into(), true));
        assert_eq!(who(adopt(Some(with("B", "")), None, Some(with("A", "")))), ("B".into(), "".into(), false));
        assert_eq!(who(adopt(None, None, None)), ("Player".into(), "".into(), false));
    }

    #[test]
    fn an_account_written_for_the_game_does_not_become_this_computers_identity() {
        let dir = TempDir::new("identity");
        let (kept, game) = (dir.0.join("player.json"), dir.0.join("mods").join("rfo.toml"));
        assert!(Identity::load(&kept).is_none());
        Identity::of(&config()).unwrap().save(&kept).unwrap();

        let server = rfo_shared::ServerEntry { name: "One".into(), addr: "one.example:1".into() };
        let borrowed = RfoConfig { player_name: "Friend".into(), player_token: "password-token".into(), servers: vec![server], ..config() };
        save(&game, &borrowed).unwrap();
        // The launcher in a fresh folder.
        let (cfg, changed) = adopt(None, Identity::load(&kept), load(&game).ok());
        assert_eq!((cfg.player_name.as_str(), cfg.player_token.as_str(), changed), ("Ali", "tok-123", true));
        assert_eq!((cfg.game_root.as_str(), cfg.servers.len()), ("X:\\Custom", 0), "the rest comes from the installed one");
        assert_eq!(adopt(Some(config()), Identity::of(&borrowed), None).0.player_name, "Ali");

        // Signing out.
        disown(&game, &config()).unwrap();
        let left = load(&game).unwrap();
        assert_eq!((left.player_name.as_str(), left.player_token.as_str(), left.servers.len()), ("Ali", "tok-123", 1));
        disown(&dir.0.join("missing.toml"), &config()).unwrap();
        assert_eq!(dir.names(), ["mods", "player.json"]);
    }

    #[test]
    fn a_config_from_an_older_version_still_loads() {
        let text = format!("suppress_ambient = true\n{}", toml::to_string(&RfoConfig::default()).unwrap());
        assert!(toml::from_str::<RfoConfig>(&text).is_ok());
    }

    #[test]
    fn the_server_on_this_computer_keeps_its_accounts() {
        let mut prefs = Prefs::default();
        let first = prefs.host_realm();
        assert_eq!(first.len(), 32);
        let mut later: Prefs = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(later.host_realm(), first);
        assert_ne!(Prefs::default().host_realm(), first);
    }

    #[test]
    fn a_friend_is_added_once_and_the_list_is_bounded() {
        let mut p = Prefs::default();
        for name in ["Ali", "ali", "عادل"] {
            p.add_friend(name.into());
        }
        assert_eq!(p.friends, ["Ali", "عادل"]);
        (0..200).for_each(|i| p.add_friend(format!("p{i}")));
        assert_eq!(p.friends.len(), MAX_FRIENDS);
    }

    fn config() -> RfoConfig {
        RfoConfig {
            player_name: "Ali".into(),
            player_token: "tok-123".into(),
            server_addr: "203.0.113.7:30120".into(),
            game_root: "X:\\Custom".into(),
            extra_dlls: vec!["custom.dll".into()],
            ..RfoConfig::default()
        }
    }

    #[test]
    fn reset_keeps_identity_and_server() {
        let reset = reset(&config());
        assert_eq!(reset.player_name, "Ali");
        assert_eq!(reset.player_token, "tok-123");
        assert_eq!(reset.server_addr, "203.0.113.7:30120");
        assert_eq!(reset.game_root, RfoConfig::default().game_root);
        assert_eq!(reset.extra_dlls, RfoConfig::default().extra_dlls);
    }

    #[test]
    fn save_replaces_the_file_and_a_failed_save_keeps_the_old_one() {
        let dir = TempDir::new("save");
        let path = dir.0.join("rfo.toml");
        save(&path, &RfoConfig::default()).unwrap();
        save(&path, &config()).unwrap();
        assert_eq!(load(&path).unwrap().player_token, "tok-123");
        assert_eq!(dir.names(), ["rfo.toml"]);

        // The staging name is taken by a folder, so the write cannot start.
        fs::create_dir(dir.0.join("rfo.toml.new")).unwrap();
        assert!(save(&path, &reset(&RfoConfig::default())).is_err());
        assert_eq!(load(&path).unwrap().player_token, "tok-123");
    }

    #[test]
    fn preferences_start_from_the_old_config_and_survive_damage() {
        let dir = TempDir::new("prefs");
        let path = prefs_path(&dir.0.join("rfo.toml"));
        let mut prefs = load_prefs(&path, "203.0.113.7:30120");
        assert!(prefs.servers.get("203.0.113.7:30120").unwrap().favorite);
        prefs.lang = "en".into();
        prefs.servers.save("play.example.com:1", "Two", true);
        save_prefs(&path, &prefs).unwrap();
        assert_eq!(load_prefs(&path, "other:1"), prefs);

        fs::write(&path, "{ broken").unwrap();
        assert_eq!(load_prefs(&path, "a.com:1").servers.0.len(), 1);
        assert_eq!(dir.names(), ["launcher.json.bad"]);
    }
}

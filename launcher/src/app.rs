//! Everything the page shows and every order it gives. No window code here.

mod account;
mod after;
mod report;

use after::After;
use crate::cover::{steps, Loading};
use crate::hosting::{self, Host};
use crate::join::{self, BridgeStatus, Failure, Rig, Stage};
use crate::manifest::Manifest;
use crate::servers::{self, Live};
use crate::{config, game, update};
use rfo_shared::{RfoConfig, DEFAULT_SERVER_PORT, PROTOCOL_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const REFRESH_EVERY: Duration = Duration::from_secs(15);
const WATCH_EVERY: Duration = Duration::from_secs(2);
const LOG_LINES: usize = 400;
/// Written beside rfo.toml for a game that starts without VODKA.
const ENGINE_CONFIG: &str = "rfo-game.toml";

#[derive(Debug, Clone, Default, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Update {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available {
        version: String,
    },
    Installing {
        version: String,
        percent: u8,
    },
    Restart {
        version: String,
    },
    Failed {
        detail: String,
    },
}

#[derive(Debug, Clone, Serialize)]
struct Joining {
    addr: String,
    stage: Stage,
    slow: bool,
    failure: Option<Failure>,
}

/// What the window has to do for the app.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    PickFolder,
    Minimize,
    /// Bring the window back after `Minimize`.
    Restore,
    Maximize,
    /// The colour theme changed.
    Recolor,
    Close,
    Open(String),
}

struct Inner {
    cfg: RfoConfig,
    cfg_path: PathBuf,
    prefs: config::Prefs,
    live: HashMap<String, Live>,
    joining: Option<Joining>,
    heard: after::Heard,
    cancel: Arc<AtomicBool>,
    update: Update,
    release: Option<Manifest>,
    game_running: bool,
    bridge: Option<BridgeStatus>,
    host: Option<Host>,
    /// `starting` or `stopping`.
    host_busy: Option<&'static str>,
    link: Option<String>,
    social: account::Social,
    maximized: bool,
    log: VecDeque<String>,
    state_changed: bool,
    log_changed: bool,
    /// Messages for the page besides the state.
    outbox: Vec<Value>,
    asks: Vec<Ask>,
}

pub struct App {
    inner: Mutex<Inner>,
    refresh: Mutex<Sender<()>>,
    /// Wakes `account_loop`.
    account: Mutex<Sender<()>>,
    /// Cleared while the window is minimised.
    pub visible: AtomicBool,
    wake: Box<dyn Fn() + Send + Sync>,
    log_file: Mutex<Option<std::fs::File>>,
    /// One save at a time: they share a temporary file, and an older state must not land last.
    saving: Mutex<()>,
}

/// Not `Debug`: it carries passwords.
#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Order {
    Ready,
    /// `own`: under this computer's own name, although the account is on this server too.
    Connect {
        addr: String,
        #[serde(default)]
        own: bool,
    },
    MoveAccount { addr: String },
    Cancel,
    DismissJoin,
    DismissLink,
    Favorite { addr: String, on: bool },
    SaveServer { addr: String, name: String },
    RemoveServer { addr: String },
    ClearHistory,
    Refresh,
    SetPlayer { name: String },
    SignIn {
        addr: String,
        name: String,
        password: Option<String>,
        create: bool,
        #[serde(default)]
        sure: bool,
    },
    DismissQuestion,
    SignOut,
    SetPassword {
        password: String,
        #[serde(default)]
        sure: bool,
    },
    SendMessage { to: Option<String>, text: String },
    MarkRead { who: String, at: u64 },
    SetPrefs {
        lang: Option<String>,
        theme: Option<String>,
        auto_update: Option<bool>,
        minimize_on_join: Option<bool>,
        links: Option<bool>,
    },
    SetGame { sync_clothing: Option<bool>, auto_inject_bridge: Option<bool> },
    SetPaths { game_exe: String, engine_exe: String, extra_dlls: Vec<String> },
    PickFolder,
    ResetConfig,
    CheckUpdate,
    InstallUpdate,
    Restart,
    HostStart { port: u16 },
    HostStop,
    AddFriend { name: String },
    RemoveFriend { name: String },
    Window { what: String },
    Open { what: String },
    OpenDiscord { addr: String },
    Report,
}

/// The server's operator typed this, so only an invite to Discord itself is opened.
fn discord_invite(text: &str) -> Option<String> {
    let rest = text.trim().trim_start_matches("https://").trim_start_matches("www.");
    let code = rest.strip_prefix("discord.gg/").or_else(|| rest.strip_prefix("discord.com/invite/"))?;
    let ok = !code.is_empty() && code.len() <= 64 && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    ok.then(|| format!("https://discord.gg/{code}"))
}

/// The server keeps 32 characters and drops control characters; what is typed must match what is stored.
fn player_name(text: &str) -> Option<String> {
    let name: String = text.trim().chars().filter(|c| !c.is_control()).take(32).collect();
    let name = name.trim().to_string();
    (!name.is_empty()).then_some(name)
}

/// Servers are played from here, so that VODKA and the game stay as the player has them.
fn play_dir() -> PathBuf {
    data_dir().join("play")
}

fn identity_path() -> PathBuf {
    data_dir().join("player.json")
}

pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("RFO Engine")
}

impl App {
    pub fn new(link: Option<String>, wake: Box<dyn Fn() + Send + Sync>) -> Arc<Self> {
        let cfg_path = config::default_config_path();
        let log_dir = data_dir().join("logs");
        let _ = std::fs::create_dir_all(&log_dir);
        let log_path = log_dir.join("launcher.log");
        let _ = std::fs::rename(&log_path, log_dir.join("launcher.previous.log"));

        // A launcher unpacked into a fresh folder has no rfo.toml of its own: adopt the installed
        // one with the kept identity, so the player's name, token and server are not overwritten.
        let installed = [Some(play_dir().join("mods")), game::vodka_mods()];
        let installed = installed.into_iter().flatten().find_map(|m| config::load(&m.join("rfo.toml")).ok());
        let (mut cfg, mut save) = config::adopt(config::load(&cfg_path).ok(), config::Identity::load(&identity_path()), installed);
        if cfg.player_token.trim().is_empty() {
            cfg.player_token = uuid::Uuid::new_v4().to_string();
            save = true;
        }
        if !Path::new(&cfg.engine_exe).exists() && !Path::new(&cfg.game_exe).exists() {
            if let Some(found) = game::detect_base_folder() {
                game::apply_base_folder(&mut cfg, &found);
                save = true;
            }
        }
        let saved = if save { config::save(&cfg_path, &cfg) } else { Ok(()) };
        let prefs = config::load_prefs(&config::prefs_path(&cfg_path), &cfg.server_addr);

        let (refresh, asked) = std::sync::mpsc::channel();
        let (account, woken) = std::sync::mpsc::channel();
        let app = Arc::new(Self {
            inner: Mutex::new(Inner {
                cfg,
                cfg_path,
                prefs,
                live: HashMap::new(),
                joining: None,
                heard: Default::default(),
                cancel: Arc::default(),
                update: Update::Idle,
                release: None,
                game_running: false,
                bridge: None,
                host: None,
                host_busy: None,
                link,
                social: Default::default(),
                maximized: false,
                log: VecDeque::new(),
                state_changed: true,
                log_changed: true,
                outbox: Vec::new(),
                asks: Vec::new(),
            }),
            refresh: Mutex::new(refresh),
            account: Mutex::new(account),
            visible: AtomicBool::new(true),
            wake,
            log_file: Mutex::new(std::fs::File::create(log_path).ok()),
            saving: Mutex::new(()),
        });
        app.log(format!("launcher {} started", update::CURRENT_VERSION));
        if let Err(e) = saved {
            app.log(format!("settings not saved: {e:#}"));
        }
        app.keep_identity();
        let me = app.clone();
        std::thread::spawn(move || me.refresh_loop(&asked));
        let me = app.clone();
        std::thread::spawn(move || me.watch_loop());
        let me = app.clone();
        std::thread::spawn(move || me.account_loop(&woken));
        app.clone().check_update(true);
        app
    }

    /// Without a window and without the threads. `cfg_path` is where it saves.
    #[cfg(test)]
    fn for_tests(cfg: RfoConfig, prefs: config::Prefs, cfg_path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(Inner {
                cfg,
                cfg_path,
                prefs,
                live: HashMap::new(),
                joining: None,
                heard: Default::default(),
                cancel: Arc::default(),
                update: Update::Idle,
                release: None,
                game_running: false,
                bridge: None,
                host: None,
                host_busy: None,
                link: None,
                social: Default::default(),
                maximized: false,
                log: VecDeque::new(),
                state_changed: false,
                log_changed: false,
                outbox: Vec::new(),
                asks: Vec::new(),
            }),
            refresh: Mutex::new(std::sync::mpsc::channel().0),
            account: Mutex::new(std::sync::mpsc::channel().0),
            visible: AtomicBool::new(true),
            wake: Box::new(|| {}),
            log_file: Mutex::new(None),
            saving: Mutex::new(()),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change<R>(&self, f: impl FnOnce(&mut Inner) -> R) -> R {
        let out = {
            let mut g = self.lock();
            g.state_changed = true;
            f(&mut g)
        };
        (self.wake)();
        out
    }

    /// What the loading screen shows, while the game starts and until the player is in the world.
    pub fn loading(&self) -> Option<Loading> {
        let g = self.lock();
        let j = g.joining.as_ref().filter(|j| j.failure.is_none() && matches!(j.stage, Stage::Game | Stage::Connect))?;
        let look = g.live.get(&j.addr).and_then(|l| l.info.as_ref()).map(|i| {
            json!({ "name": i.name, "title": i.title, "description": i.description, "tips": i.tips, "colors": i.colors })
        });
        Some(Loading {
            stage: j.stage,
            step: steps::proved(j.stage, g.bridge.as_ref()),
            shown: json!({ "lang": g.prefs.lang, "server": j.addr, "look": look }),
        })
    }

    pub fn in_world(&self) -> bool {
        self.lock().joining.as_ref().is_some_and(|j| j.failure.is_none() && j.stage == Stage::InGame)
    }

    pub fn log(&self, line: impl Into<String>) {
        use std::io::Write;
        let line = line.into();
        if let Some(f) = self.log_file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = writeln!(f, "[{}] {line}", servers::unix_now());
        }
        let mut g = self.lock();
        g.log.push_back(line);
        while g.log.len() > LOG_LINES {
            g.log.pop_front();
        }
        g.log_changed = true;
        drop(g);
        (self.wake)();
    }

    fn toast(&self, kind: &str, key: &str, detail: impl Into<String>) {
        let detail = detail.into();
        self.change(|g| g.outbox.push(json!({ "type": "toast", "kind": kind, "key": key, "detail": detail })));
    }

    pub fn light(&self) -> bool {
        self.lock().prefs.theme == "light"
    }

    pub fn set_maximized(&self, on: bool) {
        if self.lock().maximized != on {
            self.change(|g| g.maximized = on);
        }
    }

    fn save_prefs(&self) {
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let (path, prefs) = {
            let g = self.lock();
            (config::prefs_path(&g.cfg_path), g.prefs.clone())
        };
        if let Err(e) = config::save_prefs(&path, &prefs) {
            self.log(format!("launcher settings not saved: {e:#}"));
            self.toast("error", "save_failed", format!("{e:#}"));
        }
    }

    fn save_cfg(&self) -> bool {
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        let (path, cfg) = {
            let g = self.lock();
            (g.cfg_path.clone(), g.cfg.clone())
        };
        if let Err(e) = config::save(&path, &cfg) {
            self.log(format!("settings not saved: {e:#}"));
            self.toast("error", "save_failed", format!("{e:#}"));
            return false;
        }
        true
    }

    fn keep_identity(&self) {
        let own = config::Identity::of(&self.lock().cfg);
        if let Some(Err(e)) = own.map(|own| own.save(&identity_path())) {
            self.log(format!("player name not kept: {e:#}"));
        }
    }

    /// Takes the messages that wait for the page and the orders that wait for the window.
    pub fn drain(&self) -> (Vec<String>, Vec<Ask>) {
        let mut g = self.lock();
        let mut out = Vec::new();
        if std::mem::take(&mut g.state_changed) {
            out.push(state(&mut g).to_string());
        }
        if std::mem::take(&mut g.log_changed) {
            out.push(json!({ "type": "log", "lines": g.log }).to_string());
        }
        out.extend(g.outbox.drain(..).map(|v| v.to_string()));
        (out, std::mem::take(&mut g.asks))
    }

    pub fn order(self: &Arc<Self>, text: &str) {
        match serde_json::from_str::<Order>(text) {
            Ok(order) => self.obey(order),
            Err(e) => self.log(format!("page sent an unknown order: {e}")),
        }
    }

    pub fn open_link(self: &Arc<Self>, text: &str) {
        if let Some(addr) = servers::parse_target(text) {
            self.change(|g| g.link = Some(addr));
            self.ask_refresh();
        }
    }

    fn obey(self: &Arc<Self>, order: Order) {
        match order {
            Order::Ready => self.change(|g| g.log_changed = true),
            Order::Connect { addr, own } => match servers::parse_target(&addr) {
                Some(addr) => self.clone().connect(addr, own),
                None => self.toast("error", "bad_address", addr.chars().take(80).collect::<String>()),
            },
            Order::MoveAccount { addr } => self.move_account(&addr),
            Order::Cancel => self.lock().cancel.store(true, Ordering::Release),
            Order::DismissJoin => self.change(|g| {
                if g.joining.as_ref().is_some_and(|j| j.failure.is_some()) {
                    g.joining = None;
                }
            }),
            Order::DismissLink => self.change(|g| g.link = None),
            Order::Favorite { addr, on } => self.edit_book(&addr, |b, a| b.set_favorite(a, on)),
            Order::SaveServer { addr, name } => self.edit_book(&addr, |b, a| {
                let keep = b.get(a).is_none_or(|e| e.favorite);
                b.save(a, &name, keep);
            }),
            Order::RemoveServer { addr } => self.edit_book(&addr, |b, a| b.remove(a)),
            Order::ClearHistory => {
                self.change(|g| g.prefs.servers.clear_history());
                self.save_prefs();
            }
            Order::Refresh => self.ask_refresh(),
            Order::SetPlayer { name } => match player_name(&name) {
                Some(name) => {
                    self.change(|g| g.cfg.player_name = name);
                    if self.save_cfg() {
                        self.keep_identity();
                        self.toast("ok", "saved", "");
                    }
                }
                None => self.toast("error", "bad_name", ""),
            },
            Order::SignIn { addr, name, password, create, sure } => self.sign_in(&addr, &name, password, create, sure),
            Order::DismissQuestion => self.dismiss_question(),
            Order::SignOut => self.sign_out(),
            Order::SetPassword { password, sure } => self.set_password(password, sure),
            Order::SendMessage { to, text } => self.send_message(to, text),
            Order::MarkRead { who, at } => self.mark_read(who, at),
            Order::SetPrefs { lang, theme, auto_update, minimize_on_join, links } => {
                self.change(|g| {
                    if let Some(l) = lang.filter(|l| l == "ar" || l == "en") {
                        g.prefs.lang = l;
                    }
                    if let Some(t) = theme.filter(|t| t == "dark" || t == "light") {
                        g.prefs.theme = t;
                        g.asks.push(Ask::Recolor);
                    }
                    g.prefs.auto_update = auto_update.unwrap_or(g.prefs.auto_update);
                    g.prefs.minimize_on_join = minimize_on_join.unwrap_or(g.prefs.minimize_on_join);
                    g.prefs.links = links.unwrap_or(g.prefs.links);
                });
                self.save_prefs();
                if links.is_some() {
                    self.apply_link_setting();
                }
            }
            Order::SetGame { sync_clothing, auto_inject_bridge } => {
                self.change(|g| {
                    let c = &mut g.cfg;
                    c.sync_clothing = sync_clothing.unwrap_or(c.sync_clothing);
                    c.auto_inject_bridge = auto_inject_bridge.unwrap_or(c.auto_inject_bridge);
                });
                self.save_cfg();
            }
            Order::SetPaths { game_exe, engine_exe, extra_dlls } => {
                self.change(|g| {
                    g.cfg.game_exe = game_exe.trim().into();
                    g.cfg.engine_exe = engine_exe.trim().into();
                    g.cfg.extra_dlls =
                        extra_dlls.iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).take(16).collect();
                });
                if self.save_cfg() {
                    self.toast("ok", "saved", "");
                }
            }
            Order::PickFolder => self.change(|g| g.asks.push(Ask::PickFolder)),
            Order::ResetConfig => {
                self.change(|g| g.cfg = config::reset(&g.cfg));
                if self.save_cfg() {
                    self.toast("ok", "reset_done", "");
                }
            }
            Order::CheckUpdate => self.clone().check_update(false),
            Order::InstallUpdate => self.clone().install_update(),
            Order::Restart => self.restart(),
            Order::HostStart { port } => self.host_start(port),
            Order::HostStop => {
                let me = self.clone();
                std::thread::spawn(move || me.host_stop());
            }
            Order::AddFriend { name } => match player_name(&name) {
                Some(name) => {
                    self.change(|g| g.prefs.add_friend(name));
                    self.save_prefs();
                }
                None => self.toast("error", "bad_name", ""),
            },
            Order::RemoveFriend { name } => {
                self.change(|g| g.prefs.friends.retain(|f| *f != name));
                self.save_prefs();
            }
            Order::Window { what } => {
                let ask = match what.as_str() {
                    "minimize" => Ask::Minimize,
                    "maximize" => Ask::Maximize,
                    "close" => Ask::Close,
                    _ => return,
                };
                self.change(|g| g.asks.push(ask));
            }
            Order::Open { what } => {
                let path = match what.as_str() {
                    "logs" => Some(data_dir().join("logs")),
                    "config" => self.lock().cfg_path.parent().map(Path::to_path_buf),
                    "mods" => Some(play_dir().join("mods")),
                    _ => None,
                };
                match path.filter(|p| p.is_dir()) {
                    Some(p) => self.change(|g| g.asks.push(Ask::Open(p.display().to_string()))),
                    None => self.toast("error", "no_folder", ""),
                }
            }
            Order::OpenDiscord { addr } => self.change(|g| {
                let invite = g.live.get(&addr).and_then(|l| l.info.as_ref()).and_then(|i| discord_invite(&i.discord));
                g.asks.extend(invite.map(Ask::Open));
            }),
            Order::Report => {
                let text = self.report();
                self.change(|g| g.outbox.push(json!({ "type": "report", "text": text })));
            }
        }
    }

    fn edit_book(&self, addr: &str, edit: impl FnOnce(&mut servers::Book, &str)) {
        let Some(addr) = servers::parse_target(addr) else {
            return self.toast("error", "bad_address", addr.chars().take(80).collect::<String>());
        };
        let known = self.change(|g| {
            edit(&mut g.prefs.servers, &addr);
            if let Some(name) = g.live.get(&addr).and_then(|l| l.info.as_ref()).map(|i| i.name.clone()) {
                g.prefs.servers.learn_name(&addr, &name);
            }
            g.live.contains_key(&addr)
        });
        self.save_prefs();
        if !known {
            self.ask_refresh();
        }
    }

    pub fn folder_picked(&self, picked: &Path) {
        match game::base_folder(picked) {
            Some(base) => {
                self.change(|g| game::apply_base_folder(&mut g.cfg, &base));
                if self.save_cfg() {
                    self.toast("ok", "saved", "");
                }
            }
            None => self.toast("error", "bad_folder", picked.display().to_string()),
        }
    }

    /// No addresses, name or token: this is meant to be pasted to someone else.
    fn report(&self) -> String {
        let g = self.lock();
        let yes = |b: bool| if b { "yes" } else { "no" };
        let mut addrs: Vec<&str> = g.prefs.servers.0.iter().map(|e| e.addr.as_str()).collect();
        addrs.push(&g.cfg.server_addr);
        addrs.extend(g.live.keys().map(String::as_str));
        let hide = |line: &String| {
            // First: a name inside an address would leave the rest of it readable.
            let line = report::hide_addresses(line, &addrs);
            let mut line = line.replace(&g.cfg.player_token, "<token>").replace(&g.cfg.player_name, "<player>");
            if let Some(a) = &g.prefs.account {
                line = line.replace(&a.token, "<token>").replace(&a.name, "<player>");
            }
            for friend in &g.prefs.friends {
                line = line.replace(friend, "<friend>");
            }
            for a in &addrs {
                line = line.replace(a, "<server>").replace(a.rsplit_once(':').map_or(*a, |x| x.0), "<server>");
            }
            match std::env::var("USERNAME") {
                Ok(user) if !user.is_empty() => line.replace(&user, "<user>"),
                _ => line,
            }
        };
        let vodka = game::vodka_root();
        let mut out = format!(
            "RFO launcher {} (protocol {PROTOCOL_VERSION})\nVODKA: {} | our rfo_bridge.asi: {} | our ViceHook.dll: {} | old rfo_bridge.asi in VODKA: {}\n\
             bridge file: {} | game exe: {} | engine exe: {} | game running: {}\nservers online: {}/{}\n--- log ---\n",
            update::CURRENT_VERSION,
            yes(vodka.is_some()),
            yes(play_dir().join("mods/rfo_bridge.asi").is_file()),
            yes(play_dir().join("mods/ViceHook.dll").is_file()),
            yes(vodka.as_ref().is_some_and(|r| r.join("mods/rfo_bridge.asi").is_file())),
            yes(game::exe_dir().join("rfo_bridge.dll").is_file()),
            yes(Path::new(&g.cfg.game_exe).is_file()),
            yes(Path::new(&g.cfg.engine_exe).is_file()),
            yes(g.game_running),
            g.live.values().filter(|l| l.online).count(),
            g.live.len(),
        );
        for line in g.log.iter().rev().take(60).collect::<Vec<_>>().into_iter().rev() {
            out.push_str(&hide(line));
            out.push('\n');
        }
        out
    }

    // ---- servers ----

    fn ask_refresh(&self) {
        let _ = self.refresh.lock().unwrap_or_else(|e| e.into_inner()).send(());
    }

    fn refresh_loop(&self, asked: &Receiver<()>) {
        loop {
            self.refresh_once();
            match asked.recv_timeout(REFRESH_EVERY) {
                Ok(()) => while asked.try_recv().is_ok() {},
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while !self.visible.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }

    fn refresh_once(&self) {
        let mut addrs: Vec<String> = {
            let g = self.lock();
            let host = g.host.as_ref().map(|h| format!("127.0.0.1:{}", h.port));
            g.prefs.servers.0.iter().map(|e| e.addr.clone()).chain(g.link.clone()).chain(host).collect()
        };
        addrs.sort();
        addrs.dedup();
        for group in addrs.chunks(16) {
            std::thread::scope(|s| {
                for addr in group {
                    s.spawn(|| {
                        let live = servers::query(addr);
                        self.store(addr, live);
                    });
                }
            });
        }
        self.lock().live.retain(|a, _| addrs.contains(a));
    }

    fn store(&self, addr: &str, live: Live) {
        let learned = {
            let mut g = self.lock();
            let renamed = live.info.as_ref().is_some_and(|i| g.prefs.servers.learn_name(addr, &i.name));
            let learned = account::learn_realm(&mut g.prefs, addr, &live) || renamed;
            let same = g.live.get(addr) == Some(&live);
            g.live.insert(addr.to_string(), live);
            g.state_changed |= !same || renamed;
            learned
        };
        (self.wake)();
        if learned {
            self.save_prefs();
        }
    }

    // ---- game ----

    /// Every question to the bridge goes through here: it may answer only once where the player goes next.
    pub fn ask_bridge(&self) -> Option<BridgeStatus> {
        let answer = game::bridge_status()?;
        self.lock().heard.hear(&answer);
        Some(answer)
    }

    fn watch_loop(self: &Arc<Self>) {
        loop {
            let running = game::is_running();
            let bridge = if running { self.ask_bridge() } else { None };
            let (host_ended, next) = {
                let mut g = self.lock();
                g.state_changed |= g.game_running != running || g.bridge != bridge;
                g.game_running = running;
                g.bridge = bridge;
                let ended = g.host.as_mut().is_some_and(|h| !h.running());
                if ended {
                    g.host = None;
                    g.state_changed = true;
                }
                // For a game that no join waits for any more; see `connect` for the others.
                let free = !running && g.joining.as_ref().is_none_or(|j| j.failure.is_some());
                let g = &mut *g;
                (ended, if free { g.heard.next(&g.prefs.servers) } else { None })
            };
            (self.wake)();
            if let Some(next) = next {
                self.change(|g| g.asks.push(Ask::Restore));
                self.clone().connect(next, false);
            }
            if host_ended {
                self.log("[server] ended by itself");
                self.toast("error", "host_ended", "");
            }
            std::thread::sleep(WATCH_EVERY);
        }
    }

    fn connect(self: Arc<Self>, addr: String, own: bool) {
        let cancel = {
            let mut g = self.lock();
            if g.joining.as_ref().is_some_and(|j| j.failure.is_none()) {
                return;
            }
            g.link = None;
            g.heard = Default::default();
            g.cancel = Arc::default();
            g.joining = Some(Joining { addr: addr.clone(), stage: Stage::Server, slow: false, failure: None });
            g.state_changed = true;
            g.cancel.clone()
        };
        (self.wake)();
        std::thread::spawn(move || {
            self.log(format!("joining {addr}"));
            let mut rig = Real { app: self.clone(), addr, own, realm: RefCell::default(), cancel };
            let end = join::run(&mut rig);
            self.log(format!("join ended: {end:?}"));
            let running = game::is_running();
            let next = self.change(|g| {
                g.asks.push(Ask::Restore);
                match g.heard.after(end, running, &g.prefs.servers) {
                    After::Show(failure) => {
                        if let Some(j) = g.joining.as_mut() {
                            j.failure = Some(failure);
                        }
                        None
                    }
                    After::Join(next) => {
                        g.joining = None;
                        Some(next)
                    }
                    After::List => {
                        g.joining = None;
                        None
                    }
                }
            });
            if let Some(next) = next {
                self.log("the player picked another server in the game");
                self.connect(next, false);
            }
        });
    }

    // ---- update ----

    fn check_update(self: Arc<Self>, at_start: bool) {
        {
            let mut g = self.lock();
            if matches!(g.update, Update::Checking | Update::Installing { .. } | Update::Restart { .. }) {
                return;
            }
            g.update = Update::Checking;
            g.state_changed = true;
        }
        (self.wake)();
        std::thread::spawn(move || {
            let found = update::check();
            let install = self.change(|g| {
                match found {
                    Ok(Some(release)) => {
                        g.update = Update::Available { version: release.version.clone() };
                        g.release = Some(release);
                    }
                    Ok(None) => g.update = Update::UpToDate,
                    Err(e) => g.update = Update::Failed { detail: format!("{e:#}") },
                }
                at_start && g.prefs.auto_update && g.release.is_some()
            });
            if install {
                self.install_update();
            }
        });
    }

    fn install_update(self: Arc<Self>) {
        let release = {
            let mut g = self.lock();
            if !matches!(g.update, Update::Available { .. }) {
                return;
            }
            let Some(release) = g.release.clone() else { return };
            g.update = Update::Installing { version: release.version.clone(), percent: 0 };
            g.state_changed = true;
            release
        };
        (self.wake)();
        std::thread::spawn(move || {
            let version = release.version.clone();
            let shown = std::cell::Cell::new(0u8);
            let progress = |done: u64, total: u64| {
                let percent = (done * 100 / total.max(1)).min(100) as u8;
                if percent != shown.replace(percent) {
                    self.change(|g| g.update = Update::Installing { version: version.clone(), percent });
                }
            };
            let result = std::env::current_exe()
                .map_err(anyhow::Error::from)
                .and_then(|exe| update::download_and_install(&release, &exe, &progress));
            match result {
                Ok(lines) => {
                    lines.into_iter().for_each(|l| self.log(l));
                    self.change(|g| g.update = Update::Restart { version: release.version.clone() });
                }
                Err(e) => {
                    self.log(format!("update failed: {e:#}"));
                    self.change(|g| g.update = Update::Failed { detail: format!("{e:#}") });
                }
            }
        });
    }

    fn restart(&self) {
        let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg("--restarted").spawn());
        match started {
            Ok(_) => self.change(|g| g.asks.push(Ask::Close)),
            Err(e) => self.toast("error", "restart_failed", e.to_string()),
        }
    }

    pub fn apply_link_setting(&self) {
        let on = self.lock().prefs.links;
        if let Err(e) = crate::links::register(on) {
            self.log(format!("invite links not registered: {e}"));
        }
    }

    // ---- hosting ----

    fn host_start(self: &Arc<Self>, port: u16) {
        let Some(exe) = hosting::server_exe(&game::exe_dir()) else { return };
        if port == 0 {
            return self.toast("error", "bad_address", "0");
        }
        let (name, owner, realm) = {
            let mut g = self.lock();
            if g.host.is_some() || g.host_busy.is_some() {
                return;
            }
            g.host_busy = Some("starting");
            let owner = account::owner_claims(&g.cfg, &g.prefs, port, hosting::lan_ip());
            (format!("{} · RFO", g.cfg.player_name), owner, g.prefs.host_realm())
        };
        let me = self.clone();
        std::thread::spawn(move || {
            me.save_prefs();
            let log = me.clone();
            let started = Host::start(&exe, port, &name, &owner, &realm, move |line| log.log(line));
            let failed = me.change(|g| {
                g.host_busy = None;
                match started {
                    Ok(h) => {
                        g.host = Some(h);
                        None
                    }
                    Err(e) => Some(format!("{e:#}")),
                }
            });
            match failed {
                None => {
                    std::thread::sleep(Duration::from_millis(700));
                    me.ask_refresh();
                }
                Some(e) => me.toast("error", "host_failed", e),
            }
        });
    }

    /// Waits until the server has saved.
    pub fn host_stop(&self) {
        // One that is just starting has to be waited for, or it would be left behind.
        for _ in 0..200 {
            if self.lock().host_busy != Some("starting") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let host = self.change(|g| {
            let host = g.host.take();
            if host.is_some() {
                g.host_busy = Some("stopping");
            }
            host
        });
        if let Some(host) = host {
            let clean = host.stop();
            self.log(if clean { "[server] stopped" } else { "[server] did not stop in time and was ended" });
            self.change(|g| g.host_busy = None);
        }
    }
}

fn state(g: &mut Inner) -> Value {
    let mut shown = g.prefs.servers.0.clone();
    if let Some(link) = g.link.as_ref().filter(|l| g.prefs.servers.get(l).is_none()) {
        shown.push(servers::Entry {
            addr: link.clone(),
            name: String::new(),
            renamed: false,
            favorite: false,
            last_joined: 0,
        });
    }
    let list: Vec<Value> = shown
        .iter()
        .map(|e| {
            let live = g.live.get(&e.addr).cloned().unwrap_or_default();
            let discord = live.info.as_ref().is_some_and(|i| discord_invite(&i.discord).is_some());
            let locked = live.info.as_ref().is_some_and(|i| g.prefs.own_is_locked(&g.cfg.player_name, &i.accounts));
            json!({
                "addr": e.addr, "name": e.name, "favorite": e.favorite, "last_joined": e.last_joined,
                "saved": g.prefs.servers.get(&e.addr).is_some(), "locked": locked,
                "invite": servers::invite_link(&e.addr), "live": live, "discord": discord,
            })
        })
        .collect();
    let dir = game::exe_dir();
    let host_live = g.host.as_ref().and_then(|h| g.live.get(&format!("127.0.0.1:{}", h.port)));
    json!({
        "type": "state",
        "version": update::CURRENT_VERSION,
        "protocol": PROTOCOL_VERSION,
        "lang": g.prefs.lang,
        "maximized": g.maximized,
        "friends": g.prefs.friends,
        "prefs": { "theme": g.prefs.theme, "auto_update": g.prefs.auto_update, "minimize_on_join": g.prefs.minimize_on_join, "links": g.prefs.links },
        "player": g.prefs.account.as_ref().map_or(&g.cfg.player_name, |a| &a.name),
        "own_name": g.cfg.player_name,
        "social": account::state(g),
        "servers": list,
        "last": g.prefs.servers.last().map(|e| e.addr.clone()),
        "link": g.link,
        "joining": g.joining,
        "update": g.update,
        "game": {
            "running": g.game_running,
            "vodka": game::vodka_root().is_some(),
            "found": Path::new(&g.cfg.game_exe).is_file(),
            "folder": Path::new(&g.cfg.game_root).parent().map(|p| p.display().to_string()),
            "bridge_file": dir.join("rfo_bridge.dll").is_file(),
        },
        "bridge": g.bridge,
        "cfg": {
            "sync_clothing": g.cfg.sync_clothing,
            "auto_inject_bridge": g.cfg.auto_inject_bridge, "game_exe": g.cfg.game_exe,
            "engine_exe": g.cfg.engine_exe, "extra_dlls": g.cfg.extra_dlls,
        },
        "host": {
            "available": hosting::server_exe(&dir).is_some(),
            "running": g.host.is_some(),
            "busy": g.host_busy,
            "port": g.host.as_ref().map_or(DEFAULT_SERVER_PORT, |h| h.port),
            "lan": hosting::lan_ip().map(|ip| ip.to_string()),
            "live": host_live,
        },
    })
}

struct Real {
    app: Arc<App>,
    addr: String,
    own: bool,
    /// Of the server, once it has answered.
    realm: RefCell<String>,
    cancel: Arc<AtomicBool>,
}

impl Rig for Real {
    fn query(&self) -> Live {
        let live = servers::query(&self.addr);
        if live.online {
            self.app.change(|g| {
                g.prefs.servers.joined(&self.addr, servers::unix_now());
                if let Some(info) = &live.info {
                    g.prefs.servers.learn_name(&self.addr, &info.name);
                }
                g.cfg.server_addr = self.addr.clone();
            });
            self.realm.replace(live.info.as_ref().map(|i| i.accounts.clone()).unwrap_or_default());
            self.app.save_prefs();
            self.app.save_cfg();
        }
        self.app.store(&self.addr, live.clone());
        live
    }

    fn game_running(&self) -> bool {
        game::is_running()
    }

    fn install(&mut self) -> Result<(), Failure> {
        let cfg = {
            let g = self.app.lock();
            if !self.own && account::elsewhere(&g.cfg, &g.prefs, &self.addr, &self.realm.borrow()) {
                return Err(Failure::new("E14", ""));
            }
            if account::locked_out(&g.cfg, &g.prefs, &self.addr, &self.realm.borrow()) {
                return Err(Failure::new("E15", ""));
            }
            account::settings_for(&g.cfg, &g.prefs, &self.addr)
        };
        match game::vodka_root() {
            Some(root) => {
                let play = play_dir();
                game::free_the_starter(&play)?;
                game::install(&root, &game::exe_dir(), &play, &cfg)
            }
            None => Ok(()),
        }
    }

    fn start(&mut self) -> Result<(), Failure> {
        match game::vodka_root() {
            Some(_) => game::start_vodka(&play_dir()),
            None => {
                let (cfg, path) = {
                    let g = self.app.lock();
                    (account::settings_for(&g.cfg, &g.prefs, &self.addr), g.cfg_path.with_file_name(ENGINE_CONFIG))
                };
                config::save(&path, &cfg).map_err(|e| Failure::new("E05", format!("{e:#}")))?;
                game::start_engine(&cfg, &path, &|line| self.app.log(line))
            }
        }
    }

    fn starter_open(&self) -> bool {
        game::vodka_launcher_open()
    }

    fn bridge(&self) -> Option<BridgeStatus> {
        self.app.ask_bridge()
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }

    fn wait(&self) -> bool {
        for _ in 0..10 {
            if self.cancelled() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        true
    }

    fn report(&self, stage: Stage, slow: bool) {
        self.app.log(format!("join stage: {stage:?}{}", if slow { " (waiting)" } else { "" }));
        self.app.change(|g| {
            if let Some(j) = g.joining.as_mut() {
                (j.stage, j.slow) = (stage, slow);
            }
            if stage == Stage::InGame && !slow && g.prefs.minimize_on_join {
                g.asks.push(Ask::Minimize);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_discord_invites_are_opened() {
        for ok in ["https://discord.gg/abc-1", "discord.gg/abc-1", "https://www.discord.com/invite/abc-1"] {
            assert_eq!(discord_invite(ok).as_deref(), Some("https://discord.gg/abc-1"), "{ok}");
        }
        for bad in ["", "https://evil.com", "discord.gg/", "discord.gg/a/../b", "file:///c:/x.exe", "https://discord.gg.evil.com/a", "discord.gg/a b"] {
            assert_eq!(discord_invite(bad), None, "{bad}");
        }
    }

    #[test]
    fn player_names_match_what_the_server_stores() {
        assert_eq!(player_name("  عادل\n ").as_deref(), Some("عادل"));
        assert_eq!(player_name(&"x".repeat(50)).unwrap().len(), 32);
        assert_eq!(player_name(" \t "), None);
    }

    #[test]
    fn the_page_explains_every_failure_in_both_languages() {
        let page = include_str!("ui.html");
        let sources = [include_str!("join.rs"), include_str!("game.rs"), include_str!("app.rs"), include_str!("app/after.rs")];
        let mut codes: Vec<&str> = sources.iter().flat_map(|s| s.split("Failure::new(\"").skip(1)).map(|s| &s[..3]).collect();
        codes.sort();
        codes.dedup();
        assert!(codes.contains(&"E01") && codes.contains(&"E14"));
        for code in codes {
            assert_eq!(page.matches(&format!("{code}:[")).count(), 2, "{code}");
        }
    }

    #[test]
    fn orders_of_the_page_are_understood() {
        for text in [
            r#"{"cmd":"ready"}"#,
            r#"{"cmd":"connect","addr":"a.com"}"#,
            r#"{"cmd":"connect","addr":"a.com","own":true}"#,
            r#"{"cmd":"move_account","addr":"a.com"}"#,
            r#"{"cmd":"set_prefs","lang":"en"}"#,
            r#"{"cmd":"set_prefs","theme":"light"}"#,
            r#"{"cmd":"add_friend","name":"x"}"#,
            r#"{"cmd":"window","what":"close"}"#,
            r#"{"cmd":"sign_in","addr":"a.com","name":"x","password":null,"create":false}"#,
            r#"{"cmd":"sign_in","addr":"a.com","name":"x","password":"y","create":true,"sure":true}"#,
            r#"{"cmd":"dismiss_question"}"#,
            r#"{"cmd":"set_password","password":"x"}"#,
            r#"{"cmd":"set_password","password":"x","sure":true}"#,
            r#"{"cmd":"send_message","to":null,"text":"x"}"#,
            r#"{"cmd":"mark_read","who":"","at":5}"#,
            r#"{"cmd":"set_paths","game_exe":"","engine_exe":"","extra_dlls":[]}"#,
        ] {
            serde_json::from_str::<Order>(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        }
        assert!(serde_json::from_str::<Order>(r#"{"cmd":"run","path":"x"}"#).is_err());
    }
}

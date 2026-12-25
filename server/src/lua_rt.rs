use crate::kv::SyncKvStore;
use mlua::{ffi, Function, Lua, LuaOptions, StdLib, Table};
use base64::Engine;
use rfo_shared::{
    encode, now_ms, valid_ui_resource, ClientScript, PlayerState, ServerMsg, UiData, UiFile, UiPage, MAX_CLIENT_BUNDLE_BYTES,
};
use serde::Deserialize;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_int;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

/// The text of a script's event, server to client. The player's side ends the session on a frame over 512 KiB.
const MAX_EVENT_TO_CLIENT_BYTES: usize = 200 * 1024;
use uuid::Uuid;

/// The count hook fires every `HOOK_STEP` VM instructions; budgets are in hook units.
const HOOK_STEP: c_int = 1000;
const LOAD_BUDGET: u32 = 20_000; // 20M instructions per script at load
const CALL_BUDGET: u32 = 5_000; // 5M instructions per hook / net event handler
const MEMORY_LIMIT: usize = 128 * 1024 * 1024;

thread_local! {
    static BUDGET: Cell<u32> = const { Cell::new(0) };
}

/// Raw hook (not `Lua::set_hook`) so that coroutines inherit it too.
unsafe extern "C-unwind" fn budget_hook(state: *mut ffi::lua_State, _ar: *mut ffi::lua_Debug) {
    let left = BUDGET.with(|b| {
        let v = b.get().saturating_sub(1);
        b.set(v);
        v
    });
    if left == 0 {
        // From now on fail on every instruction, so `pcall` loops cannot swallow it.
        ffi::lua_sethook(state, Some(budget_hook), ffi::LUA_MASKCOUNT, 1);
        ffi::lua_pushstring(state, c"instruction limit exceeded".as_ptr());
        ffi::lua_error(state);
    } else if ffi::lua_gethookcount(state) != HOOK_STEP {
        ffi::lua_sethook(state, Some(budget_hook), ffi::LUA_MASKCOUNT, HOOK_STEP);
    }
}

/// Must precede every entry into Lua.
fn arm(budget: u32) {
    BUDGET.with(|b| b.set(budget));
}

fn sandboxed_lua() -> mlua::Result<Lua> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::COROUTINE | StdLib::UTF8;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    // Base-library loaders are always present; no server resource uses them.
    for name in ["load", "loadfile", "dofile", "require"] {
        lua.globals().set(name, mlua::Value::Nil)?;
    }
    lua.set_memory_limit(MEMORY_LIMIT)?;
    // SAFETY: the closure only installs a hook on the state it is handed.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            ffi::lua_sethook(state, Some(budget_hook), ffi::LUA_MASKCOUNT, HOOK_STEP);
        })?;
    }
    Ok(lua)
}

#[derive(Debug, Deserialize)]
struct ResourceManifest {
    name: Option<String>,
    #[serde(default)]
    server_scripts: Vec<String>,
    #[serde(default)]
    client_scripts: Vec<String>,
    /// HTML page of the resource; it is always part of `files`.
    ui_page: Option<String>,
    /// Files the page may load. `dir/*` takes a directory, `dir/**` its subdirectories too.
    #[serde(default)]
    files: Vec<String>,
}

fn collect_files(dir: &Path, rel: &str, deep: bool, out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir.join(rel)) else { return };
    for e in entries.flatten() {
        let Ok(name) = e.file_name().into_string() else { continue };
        let path = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        match e.file_type() {
            Ok(t) if t.is_file() => out.push(path),
            Ok(t) if t.is_dir() && deep => collect_files(dir, &path, deep, out),
            _ => {}
        }
    }
}

/// Packs the page of a resource, or says why it has to go without.
fn package_ui(dir: &Path, resource: &str, entry: &str, patterns: &[String]) -> Result<UiPage, String> {
    if !valid_ui_resource(resource) {
        return Err("a resource with a ui_page may only use a-z, 0-9, _ and - in its name".into());
    }
    let mut paths = vec![entry.to_string()];
    for p in patterns {
        if p.contains("..") || p.contains('\\') || p.starts_with('/') {
            return Err(format!("'{p}' must be a path inside the resource, with /"));
        }
        if let Some(d) = p.strip_suffix("/**").or_else(|| (p == "**").then_some("")) {
            collect_files(dir, d, true, &mut paths);
        } else if let Some(d) = p.strip_suffix("/*").or_else(|| (p == "*").then_some("")) {
            collect_files(dir, d, false, &mut paths);
        } else {
            paths.push(p.clone());
        }
    }
    paths.sort();
    paths.dedup();
    // Everything packed here becomes readable for every player.
    paths.retain(|p| p != "resource.toml" && !p.ends_with(".lua"));
    let mut files = Vec::new();
    for path in paths {
        let bytes = fs::read(dir.join(&path)).map_err(|e| format!("{path}: {e}"))?;
        let data = match String::from_utf8(bytes) {
            Ok(text) => UiData::Text(text),
            Err(e) => UiData::Base64(base64::engine::general_purpose::STANDARD.encode(e.as_bytes())),
        };
        files.push(UiFile { path, data });
    }
    if !files.iter().any(|f| f.path == entry) {
        return Err(format!("ui_page '{entry}' is not a page"));
    }
    Ok(UiPage { resource: resource.into(), entry: entry.into(), files })
}

#[derive(Clone, Default)]
struct ClientBundle {
    scripts: Vec<ClientScript>,
    ui: Vec<UiPage>,
}

impl ClientBundle {
    /// Drops the last pages until the message fits what a client accepts.
    fn fit(mut self) -> Self {
        while !self.ui.is_empty() && encode(&self.message()).map_or(true, |b| b.len() > MAX_CLIENT_BUNDLE_BYTES) {
            if let Some(p) = self.ui.pop() {
                warn!("UI of {} left out: scripts and pages together exceed {} KiB", p.resource, MAX_CLIENT_BUNDLE_BYTES / 1024);
            }
        }
        self
    }

    fn message(&self) -> ServerMsg {
        ServerMsg::ClientResources { scripts: self.scripts.clone(), ui: self.ui.clone() }
    }
}

pub type DirectSenderMap = Arc<StdMutex<HashMap<Uuid, mpsc::UnboundedSender<Vec<u8>>>>>;
pub type SyncRoleMap = Arc<StdMutex<HashMap<Uuid, String>>>;
pub type SyncPlayerMap = Arc<StdMutex<HashMap<Uuid, PlayerState>>>;
pub type SyncLogQueue = Arc<StdMutex<VecDeque<String>>>;
pub type SyncTeleportGrace = Arc<StdMutex<HashMap<Uuid, u64>>>;

#[derive(Clone)]
pub struct LuaRuntime {
    lua: Arc<StdMutex<Lua>>,
    scripts: Arc<StdMutex<Vec<String>>>,
    client_bundle: Arc<StdMutex<ClientBundle>>,
}

impl LuaRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn load_from_dir(
        dir: &Path,
        tx: broadcast::Sender<Vec<u8>>,
        direct_txs: DirectSenderMap,
        roles: SyncRoleMap,
        players: SyncPlayerMap,
        event_logs: SyncLogQueue,
        kv_store: SyncKvStore,
        teleport_grace: SyncTeleportGrace,
        player_count: Arc<AtomicUsize>,
    ) -> Self {
        let rt = Self {
            // Replaced by `reload` below.
            lua: Arc::new(StdMutex::new(sandboxed_lua().expect("cannot create Lua state"))),
            scripts: Arc::new(StdMutex::new(Vec::new())),
            client_bundle: Default::default(),
        };
        rt.reload(
            dir,
            tx,
            direct_txs,
            roles,
            players,
            event_logs,
            kv_store,
            teleport_grace,
            player_count,
        );
        rt
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reload(
        &self,
        dir: &Path,
        tx: broadcast::Sender<Vec<u8>>,
        direct_txs: DirectSenderMap,
        roles: SyncRoleMap,
        players: SyncPlayerMap,
        event_logs: SyncLogQueue,
        kv_store: SyncKvStore,
        teleport_grace: SyncTeleportGrace,
        player_count: Arc<AtomicUsize>,
    ) -> Vec<String> {
        let lua = match sandboxed_lua() {
            Ok(l) => l,
            Err(e) => {
                warn!("failed to create sandboxed Lua state: {e}");
                return self.script_names();
            }
        };
        let mut loaded_labels = Vec::new();
        let mut bundle = ClientBundle::default();

        let online_snapshot: Vec<(String, String)> = players
            .lock()
            .map(|m| m.values().map(|p| (p.id.to_string(), p.name.clone())).collect())
            .unwrap_or_default();

        if let Err(e) = register_server_api(
            &lua,
            tx.clone(),
            direct_txs,
            roles,
            players,
            event_logs,
            kv_store,
            teleport_grace,
            player_count,
        ) {
            warn!("failed to register Server Lua 5.4 API: {e}");
        }

        if dir.exists() {
            if let Ok(entries) = fs::read_dir(dir) {
                let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
                paths.sort();

                for p in paths {
                    if p.is_dir() {
                        let manifest_path = p.join("resource.toml");
                        if !manifest_path.is_file() {
                            continue;
                        }
                        let Ok(manifest_txt) = fs::read_to_string(&manifest_path) else {
                            warn!("Failed reading {}", manifest_path.display());
                            continue;
                        };
                        let Ok(manifest) = toml::from_str::<ResourceManifest>(&manifest_txt) else {
                            warn!("Invalid TOML in {}", manifest_path.display());
                            continue;
                        };
                        let res_name = manifest.name.unwrap_or_else(|| {
                            p.file_name().and_then(|s| s.to_str()).unwrap_or("resource").to_string()
                        });

                        // 1. Load & execute SERVER scripts (never sent to client!)
                        for rel in &manifest.server_scripts {
                            let sp = p.join(rel);
                            match fs::read_to_string(&sp) {
                                Ok(code) => {
                                    let chunk_name = format!("{res_name}/server:{rel}");
                                    arm(LOAD_BUDGET);
                                    if let Err(e) = lua.load(&code).set_name(&chunk_name).exec() {
                                        warn!("Server Lua 5.4 error in {chunk_name}: {e}");
                                    } else {
                                        info!("Loaded Server Lua 5.4: {chunk_name}");
                                        loaded_labels.push(format!("{res_name} [server: {rel}]"));
                                    }
                                }
                                Err(e) => warn!("Missing server script {}: {e}", sp.display()),
                            }
                        }

                        // 2. Package CLIENT scripts (sent to client bridge VM, NOT run on server!)
                        for rel in &manifest.client_scripts {
                            let cp = p.join(rel);
                            match fs::read_to_string(&cp) {
                                Ok(code) => {
                                    info!("Packaged Client Lua 5.4: {res_name}/client:{rel}");
                                    loaded_labels.push(format!("{res_name} [client: {rel}]"));
                                    bundle.scripts.push(ClientScript {
                                        resource: res_name.clone(),
                                        name: rel.clone(),
                                        code,
                                    });
                                }
                                Err(e) => warn!("Missing client script {}: {e}", cp.display()),
                            }
                        }

                        // 3. Package the HTML page
                        if let Some(entry) = &manifest.ui_page {
                            match package_ui(&p, &res_name, entry, &manifest.files) {
                                Ok(page) => {
                                    info!("Packaged UI: {res_name}/{entry} ({} file(s))", page.files.len());
                                    loaded_labels.push(format!("{res_name} [ui: {entry}]"));
                                    bundle.ui.push(page);
                                }
                                Err(e) => warn!("UI of {res_name} not packaged: {e}"),
                            }
                        }
                    } else if p.extension().and_then(|s| s.to_str()) == Some("lua") {
                        // Standalone server-only script fallback
                        if let Ok(code) = fs::read_to_string(&p) {
                            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("script.lua").to_string();
                            arm(LOAD_BUDGET);
                            if let Err(e) = lua.load(&code).set_name(&name).exec() {
                                warn!("Server Lua 5.4 error in {name}: {e}");
                            } else {
                                info!("Loaded standalone Server Lua 5.4: {name}");
                                loaded_labels.push(format!("{name} [server]"));
                            }
                        }
                    }
                }
            }
        } else {
            info!("No resources directory at {}, skipping Lua resources", dir.display());
        }

        let bundle = bundle.fit();
        if let Ok(mut g) = self.lua.lock() {
            *g = lua;
        }
        if let Ok(mut s) = self.scripts.lock() {
            *s = loaded_labels.clone();
        }
        if let Ok(mut cb) = self.client_bundle.lock() {
            *cb = bundle.clone();
        }

        // Re-hydrate online player tables (`pstate`, `world_players`, `online_names`) across hot-reloads!
        for (pid, pname) in online_snapshot {
            self.on_player_join(&pid, &pname);
        }

        // Broadcast updated client scripts to any already-connected clients (live hot-reload!)
        if let Ok(buf) = encode(&bundle.message()) {
            let _ = tx.send(buf);
        }

        loaded_labels
    }

    pub fn script_names(&self) -> Vec<String> {
        self.scripts.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// What a joining client gets; `None` when no resource has a client side.
    pub fn client_resources(&self) -> Option<ServerMsg> {
        let b = self.client_bundle.lock().ok()?;
        (!b.scripts.is_empty() || !b.ui.is_empty()).then(|| b.message())
    }

    pub fn on_player_join(&self, id: &str, name: &str) {
        self.call_hook_list("_rfo_join_hooks", (id, name));
    }

    pub fn on_player_leave(&self, id: &str, name: &str) {
        self.call_hook_list("_rfo_leave_hooks", (id, name));
    }

    pub fn on_chat(&self, name: &str, text: &str) {
        self.call_hook_list("_rfo_chat_hooks", (name, text));
    }

    /// Only the server calls this, after it dispatched a revive action. Clients cannot reach it.
    pub fn on_admin_revive(&self, id: &str, kind: &str) {
        self.call_hook_list("_rfo_revive_hooks", (id, kind));
    }

    pub fn on_tick(&self, now_ms_val: u64) {
        self.call_hook_list("_rfo_tick_hooks", now_ms_val as i64);
    }

    pub fn on_net_event(&self, player_id: &str, player_name: &str, event: &str, payload: &str) {
        let Ok(lua) = self.lua.lock() else { return };
        let Ok(net_tbl) = lua.globals().get::<Table>("_rfo_net_handlers") else { return };
        let Ok(list) = net_tbl.get::<Table>(event) else { return };
        for pair in list.sequence_values::<Function>() {
            if let Ok(func) = pair {
                arm(CALL_BUDGET);
                if let Err(e) = func.call::<()>((player_id, player_name, payload)) {
                    warn!("Server Lua net event '{event}' error: {e}");
                }
            }
        }
    }

    fn call_hook_list<A: mlua::IntoLuaMulti + Clone>(&self, table_name: &str, args: A) {
        let Ok(lua) = self.lua.lock() else { return };
        if let Ok(list) = lua.globals().get::<Table>(table_name) {
            for pair in list.sequence_values::<Function>() {
                if let Ok(func) = pair {
                    arm(CALL_BUDGET);
                    if let Err(e) = func.call::<()>(args.clone()) {
                        warn!("Server Lua hook {table_name} error: {e}");
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn register_server_api(
    lua: &Lua,
    tx: broadcast::Sender<Vec<u8>>,
    direct_txs: DirectSenderMap,
    roles: SyncRoleMap,
    players: SyncPlayerMap,
    event_logs: SyncLogQueue,
    kv_store: SyncKvStore,
    teleport_grace: SyncTeleportGrace,
    player_count: Arc<AtomicUsize>,
) -> mlua::Result<()> {
    let globals = lua.globals();
    globals.set("_rfo_net_handlers", lua.create_table()?)?;
    globals.set("_rfo_join_hooks", lua.create_table()?)?;
    globals.set("_rfo_leave_hooks", lua.create_table()?)?;
    globals.set("_rfo_chat_hooks", lua.create_table()?)?;
    globals.set("_rfo_tick_hooks", lua.create_table()?)?;
    globals.set("_rfo_revive_hooks", lua.create_table()?)?;

    let rfo = lua.create_table()?;
    rfo.set("side", "server")?;
    rfo.set("now_ms", lua.create_function(|_, ()| Ok(now_ms() as i64))?)?;

    rfo.set(
        "log",
        lua.create_function(move |_, msg: String| {
            info!("[Server Lua] {msg}");
            if let Ok(mut q) = event_logs.lock() {
                q.push_back(format!("[Lua] {msg}"));
                while q.len() > 128 {
                    q.pop_front();
                }
            }
            Ok(())
        })?,
    )?;

    let tx_bcast = tx.clone();
    rfo.set(
        "broadcast",
        lua.create_function(move |_, text: String| {
            let msg = ServerMsg::Chat {
                from: "Server".to_string(),
                text,
            };
            if let Ok(buf) = encode(&msg) {
                let _ = tx_bcast.send(buf);
            }
            Ok(())
        })?,
    )?;

    rfo.set(
        "player_count",
        lua.create_function(move |_, ()| Ok(player_count.load(Ordering::Relaxed)))?,
    )?;

    let roles_for_players = roles.clone();
    let roles_for_list = roles.clone();
    let players_for_list = players.clone();
    rfo.set(
        "get_role",
        lua.create_function(move |_, id_str: String| {
            let role = Uuid::parse_str(&id_str)
                .ok()
                .and_then(|id| roles.lock().ok()?.get(&id).cloned())
                .unwrap_or_else(|| "player".into());
            Ok(role)
        })?,
    )?;

    rfo.set(
        "get_player",
        lua.create_function(move |lua, id_str: String| {
            let Ok(id) = Uuid::parse_str(&id_str) else {
                return Ok(mlua::Value::Nil);
            };
            let st_opt = players.lock().ok().and_then(|m| m.get(&id).cloned());
            let Some(st) = st_opt else {
                return Ok(mlua::Value::Nil);
            };
            let role = roles_for_players
                .lock()
                .ok()
                .and_then(|m| m.get(&id).cloned())
                .unwrap_or_else(|| "player".into());
            let t = lua.create_table()?;
            t.set("id", st.id.to_string())?;
            t.set("name", st.name)?;
            t.set("role", role)?;
            t.set("x", st.pos.x)?;
            t.set("y", st.pos.y)?;
            t.set("z", st.pos.z)?;
            t.set("heading", st.heading)?;
            t.set("health", st.health)?;
            t.set("in_vehicle", st.in_vehicle)?;
            t.set("aiming", st.aiming)?;
            t.set("ping_ms", st.ext.ping_ms)?;
            t.set("model_hash", format!("0x{:016X}", st.ext.model_hash))?;
            Ok(mlua::Value::Table(t))
        })?,
    )?;

    rfo.set(
        "get_players",
        lua.create_function(move |lua, ()| {
            let list = lua.create_table()?;
            let items: Vec<PlayerState> = players_for_list
                .lock()
                .map(|m| m.values().cloned().collect())
                .unwrap_or_default();
            let rmap = roles_for_list.lock().ok();
            for (idx, st) in items.into_iter().enumerate() {
                let role = rmap
                    .as_ref()
                    .and_then(|m| m.get(&st.id).cloned())
                    .unwrap_or_else(|| "player".into());
                let t = lua.create_table()?;
                t.set("id", st.id.to_string())?;
                t.set("name", st.name)?;
                t.set("role", role)?;
                t.set("x", st.pos.x)?;
                t.set("y", st.pos.y)?;
                t.set("z", st.pos.z)?;
                t.set("heading", st.heading)?;
                t.set("health", st.health)?;
                t.set("in_vehicle", st.in_vehicle)?;
                t.set("ping_ms", st.ext.ping_ms)?;
                t.set("model_hash", format!("0x{:016X}", st.ext.model_hash))?;
                list.raw_set(idx + 1, t)?;
            }
            Ok(list)
        })?,
    )?;

    let dtx_emit = direct_txs.clone();
    let tp_grace_emit = teleport_grace;
    rfo.set(
        "emit_client",
        lua.create_function(move |_, (id_str, event, payload): (String, String, String)| {
            if let Ok(id) = Uuid::parse_str(&id_str) {
                if matches!(
                    event.as_str(),
                    "radar:meetup_coords"
                        | "events:respawn_now"
                        | "smsm:brought_by_admin"
                        | "coop:force_sync"
                        | "char:go"
                        | "pvp:back"
                ) {
                    if let Ok(mut tg) = tp_grace_emit.lock() {
                        tg.insert(id, now_ms().saturating_add(8000));
                    }
                }
                if payload.len() > MAX_EVENT_TO_CLIENT_BYTES {
                    warn!("Server Lua: event '{event}' not sent, {} bytes is over {MAX_EVENT_TO_CLIENT_BYTES}", payload.len());
                    return Ok(());
                }
                if let Ok(buf) = encode(&ServerMsg::LuaEvent { event, payload }) {
                    if let Ok(map) = dtx_emit.lock() {
                        if let Some(ch) = map.get(&id) {
                            let _ = ch.send(buf);
                        }
                    }
                }
            }
            Ok(())
        })?,
    )?;

    // Through each player's own channel, the one `emit_client` uses: two events a script sends one after the other
    // arrive in that order, whichever of the two calls sent them.
    let dtx_emit_all = direct_txs.clone();
    rfo.set(
        "emit_all_clients",
        lua.create_function(move |_, (event, payload): (String, String)| {
            if payload.len() > MAX_EVENT_TO_CLIENT_BYTES {
                warn!("Server Lua: event '{event}' not sent, {} bytes is over {MAX_EVENT_TO_CLIENT_BYTES}", payload.len());
                return Ok(());
            }
            if let Ok(buf) = encode(&ServerMsg::LuaEvent { event, payload }) {
                if let Ok(map) = dtx_emit_all.lock() {
                    for ch in map.values() {
                        let _ = ch.send(buf.clone());
                    }
                }
            }
            Ok(())
        })?,
    )?;

    let dtx_act = direct_txs;
    rfo.set(
        "exec_client_action",
        lua.create_function(move |_, (id_str, kind, hash, label): (String, String, u64, String)| {
            if let Ok(id) = Uuid::parse_str(&id_str) {
                if let Ok(buf) = encode(&ServerMsg::ExecAction { kind, hash, label }) {
                    if let Ok(map) = dtx_act.lock() {
                        if let Some(ch) = map.get(&id) {
                            let _ = ch.send(buf);
                        }
                    }
                }
            }
            Ok(())
        })?,
    )?;

    rfo.set(
        "on_net",
        lua.create_function(|lua, (event, func): (String, Function)| {
            let handlers: Table = lua.globals().get("_rfo_net_handlers")?;
            let list: Table = match handlers.get(event.as_str()) {
                Ok(t) => t,
                Err(_) => {
                    let t = lua.create_table()?;
                    handlers.set(event.as_str(), t.clone())?;
                    t
                }
            };
            let len = list.raw_len();
            list.raw_set(len + 1, func)?;
            Ok(())
        })?,
    )?;

    rfo.set(
        "on_join",
        lua.create_function(|lua, func: Function| {
            let list: Table = lua.globals().get("_rfo_join_hooks")?;
            list.raw_set(list.raw_len() + 1, func)?;
            Ok(())
        })?,
    )?;

    rfo.set(
        "on_leave",
        lua.create_function(|lua, func: Function| {
            let list: Table = lua.globals().get("_rfo_leave_hooks")?;
            list.raw_set(list.raw_len() + 1, func)?;
            Ok(())
        })?,
    )?;

    rfo.set(
        "on_chat",
        lua.create_function(|lua, func: Function| {
            let list: Table = lua.globals().get("_rfo_chat_hooks")?;
            list.raw_set(list.raw_len() + 1, func)?;
            Ok(())
        })?,
    )?;

    rfo.set(
        "on_tick",
        lua.create_function(|lua, func: Function| {
            let list: Table = lua.globals().get("_rfo_tick_hooks")?;
            list.raw_set(list.raw_len() + 1, func)?;
            Ok(())
        })?,
    )?;

    rfo.set(
        "on_admin_revive",
        lua.create_function(|lua, func: Function| {
            let list: Table = lua.globals().get("_rfo_revive_hooks")?;
            list.raw_set(list.raw_len() + 1, func)?;
            Ok(())
        })?,
    )?;

    let kv_for_get = kv_store.clone();
    rfo.set(
        "kv_get",
        lua.create_function(move |_, key: String| {
            let val = kv_for_get.lock().ok().and_then(|m| m.get(&key).cloned());
            Ok(val)
        })?,
    )?;

    rfo.set(
        "kv_set",
        lua.create_function(move |_, (key, val): (String, String)| {
            let k: String = key.chars().take(128).collect();
            if let Ok(mut m) = kv_store.lock() {
                m.set(&k, val);
            }
            Ok(())
        })?,
    )?;

    globals.set("rfo", rfo)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rfo_shared::Vec3;

    fn exec(lua: &Lua, code: &str) -> mlua::Result<()> {
        arm(CALL_BUDGET);
        lua.load(code).exec()
    }

    /// Hundreds of frames in one call, where the bridge arms the budget for each.
    fn play(lua: &Lua, code: &str) -> mlua::Result<()> {
        arm(20 * CALL_BUDGET);
        lua.load(code).exec()
    }

    #[test]
    fn sandbox_has_no_host_access() {
        let lua = sandboxed_lua().unwrap();
        exec(&lua, "assert(not os and not io and not package and not debug)").unwrap();
        exec(&lua, "assert(not load and not loadfile and not dofile and not require)").unwrap();
        exec(&lua, "assert(string.format and table.concat and math.floor and utf8 and coroutine)").unwrap();
    }

    #[test]
    fn runaway_scripts_are_stopped_and_state_survives() {
        let lua = sandboxed_lua().unwrap();
        for code in [
            "while true do end",
            "while true do pcall(function() while true do end end) end",
            "local co = coroutine.wrap(function() while true do end end) co()",
            "while true do coroutine.resume(coroutine.create(function() while true do end end)) end",
        ] {
            let err = exec(&lua, code).expect_err(code);
            assert!(err.to_string().contains("instruction limit"), "{code}: {err}");
        }
        exec(&lua, "local n = 0 for i = 1, 100000 do n = n + i end assert(n > 0)").unwrap();
    }

    fn runtime() -> (LuaRuntime, SyncKvStore, SyncPlayerMap) {
        let (rt, kv, players, _) = runtime_with_clients();
        (rt, kv, players)
    }

    fn runtime_with_clients() -> (LuaRuntime, SyncKvStore, SyncPlayerMap, DirectSenderMap) {
        let (tx, _rx) = broadcast::channel(64);
        let clients: DirectSenderMap = Default::default();
        let kv: SyncKvStore = Default::default();
        let players: SyncPlayerMap = Default::default();
        let rt = LuaRuntime::load_from_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources"),
            tx,
            clients.clone(),
            Default::default(),
            players.clone(),
            Default::default(),
            kv.clone(),
            Default::default(),
            Default::default(),
        );
        (rt, kv, players, clients)
    }

    fn set_clock(rt: &LuaRuntime, ms: u64) {
        exec(&rt.lua.lock().unwrap(), &format!("rfo.now_ms = function() return {ms} end")).unwrap();
    }

    /// Lua events sent to one client since the last call, without what `01_live` tells everybody.
    fn received(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<String> {
        let mut events = Vec::new();
        while let Ok(buf) = rx.try_recv() {
            if let Ok(ServerMsg::LuaEvent { event, .. }) = rfo_shared::decode(&buf[4..]) {
                if event.starts_with("live:") {
                    continue;
                }
                events.push(event);
            }
        }
        events
    }

    /// Lua events sent to one client since the last call, with their text.
    fn received_texts(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<(String, String)> {
        let mut events = Vec::new();
        while let Ok(buf) = rx.try_recv() {
            if let Ok(ServerMsg::LuaEvent { event, payload }) = rfo_shared::decode(&buf[4..]) {
                events.push((event, payload));
            }
        }
        events
    }

    #[test]
    fn a_callback_always_gets_an_answer() {
        let (rt, _, _, clients) = runtime_with_clients();
        let id = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(id, tx);
        let id = id.to_string();
        set_clock(&rt, 1_000);
        exec(
            &rt.lua.lock().unwrap(),
            r#"
            rfo.register_callback("t:echo", function(_, name, text) return name .. ":" .. text end)
            rfo.register_callback("t:later", function(_, _, _, reply) keep = reply end)
            rfo.register_callback("t:broken", function() error("no") end)
            "#,
        )
        .unwrap();
        received_texts(&mut rx);
        let answers = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| -> Vec<String> {
            received_texts(rx).into_iter().filter(|(e, _)| e == "rfo:cb_r").map(|(_, p)| p).collect()
        };
        rt.on_net_event(&id, "Ali", "rfo:cb", "1\nt:echo\nhi\nthere");
        assert_eq!(answers(&mut rx), ["1\nok\nAli:hi\nthere"]);
        rt.on_net_event(&id, "Ali", "rfo:cb", "2\nt:nobody\n");
        assert_eq!(answers(&mut rx), ["2\nerr\nunknown"]);
        rt.on_net_event(&id, "Ali", "rfo:cb", "3\nt:broken\n");
        assert_eq!(answers(&mut rx), ["3\nerr\nerror"]);
        rt.on_net_event(&id, "Ali", "rfo:cb", "4\nt:later\n");
        assert!(answers(&mut rx).is_empty(), "the answer is kept for later");
        exec(&rt.lua.lock().unwrap(), "keep('done') keep('twice')").unwrap();
        assert_eq!(answers(&mut rx), ["4\nok\ndone"], "once");

        // The server's own question: the player's answer, no answer in time, and a player who left.
        exec(
            &rt.lua.lock().unwrap(),
            &format!(
                r#"got = {{}}
                for i = 1, 3 do rfo.callback("{id}", "t:ask", "q", function(ok, v) got[i] = tostring(ok) .. ":" .. v end, 500) end"#
            ),
        )
        .unwrap();
        let asked: Vec<String> = received_texts(&mut rx).into_iter().filter(|(e, _)| e == "rfo:cb").map(|(_, p)| p).collect();
        assert_eq!(asked.len(), 3);
        let first = asked[0].split('\n').next().unwrap().to_string();
        rt.on_net_event(&Uuid::new_v4().to_string(), "Omar", "rfo:cb_r", &format!("{first}\nok\nnot mine"));
        rt.on_net_event(&id, "Ali", "rfo:cb_r", &format!("{first}\nok\nyes"));
        rt.on_net_event(&id, "Ali", "rfo:cb_r", &format!("{first}\nok\nagain"));
        set_clock(&rt, 1_600);
        rt.on_tick(1_600);
        let got: String = rt.lua.lock().unwrap().load("return table.concat(got, ' ')").eval().unwrap();
        assert_eq!(got, "true:yes false:timeout false:timeout");

        exec(&rt.lua.lock().unwrap(), &format!(r#"rfo.callback("{id}", "t:ask", "q", function(ok, v) left = v end)"#)).unwrap();
        rt.on_player_leave(&id, "Ali");
        let left: String = rt.lua.lock().unwrap().load("return left").eval().unwrap();
        assert_eq!(left, "left");
    }

    #[test]
    fn events_between_resources_are_ordered_guarded_and_cancellable() {
        let (rt, _, _) = runtime();
        let out: String = rt
            .lua
            .lock()
            .unwrap()
            .load(
                r#"
                local seen = {}
                rfo.on("t:ev", function(a) seen[#seen + 1] = "1" .. a end)
                local second = rfo.on("t:ev", function() error("broken") end)
                rfo.on("t:ev", function(a) seen[#seen + 1] = "3" .. a rfo.cancel_event() end)
                local went = rfo.emit("t:ev", "x")
                rfo.off(second)
                AddEventHandler("t:ev", function() seen[#seen + 1] = "4" end)
                TriggerEvent("t:ev", "y")
                return table.concat(seen, " ") .. " " .. tostring(went) .. " " .. tostring(rfo.emit("t:none"))
                "#,
            )
            .eval()
            .unwrap();
        assert_eq!(out, "1x 3x 1y 3y 4 false true");
    }

    #[test]
    fn admin_revive_cancels_the_downed_timer() {
        let (rt, _, _, clients) = runtime_with_clients();
        let (id, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut rx = Vec::new();
        for pid in [id, other] {
            let (tx, r) = mpsc::unbounded_channel();
            clients.lock().unwrap().insert(pid, tx);
            rx.push(r);
        }
        let (id, other) = (id.to_string(), other.to_string());
        set_clock(&rt, 1_000);
        for (pid, name) in [(&id, "Ali"), (&other, "Omar")] {
            rt.on_player_join(pid, name);
            rt.on_net_event(pid, name, "events:player_died", "100|200|5|0x0|0|x");
        }
        received(&mut rx[0]);

        rt.on_admin_revive(&id, "heal_fix");
        assert_eq!(received(&mut rx[0]), ["events:clear_downed_ui"]);
        rt.on_tick(20_000);
        assert!(received(&mut rx[0]).is_empty(), "timer must not fire after the revive");
        assert!(received(&mut rx[1]).contains(&"events:respawn_now".to_string()), "others keep their timer");

        // A second death starts a new timer, and a revive of a standing player does nothing.
        rt.on_admin_revive(&other, "heal_fix");
        assert!(received(&mut rx[1]).is_empty());
        rt.on_net_event(&id, "Ali", "events:player_died", "100|200|5|0x0|0|x");
        rt.on_tick(30_000);
        assert!(received(&mut rx[0]).contains(&"events:respawn_now".to_string()));
    }

    #[test]
    fn a_client_cannot_revive_itself() {
        let (rt, _, _, clients) = runtime_with_clients();
        let id = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(id, tx);
        let id = id.to_string();
        set_clock(&rt, 1_000);
        rt.on_player_join(&id, "Ali");
        rt.on_net_event(&id, "Ali", "events:player_died", "100|200|5|0x0|0|x");
        received(&mut rx);
        for ev in ["events:admin_revive", "on_admin_revive", "_rfo_revive_hooks", "events:clear_downed_ui"] {
            rt.on_net_event(&id, "Ali", ev, "");
        }
        assert!(received(&mut rx).is_empty());
        rt.on_tick(20_000);
        assert_eq!(received(&mut rx), ["events:respawn_now"]);
    }

    /// Joins and picks a mode on the arrival screen.
    fn arrive(rt: &LuaRuntime, id: &str, name: &str, mode: &str) {
        rt.on_player_join(id, name);
        rt.on_net_event(id, name, "char:arrive", &format!("{mode}|here"));
    }

    fn sync(rt: &LuaRuntime, at_ms: u64, id: &str, nodes: &str) {
        set_clock(rt, at_ms);
        rt.on_net_event(id, id, "coop:host_sync", &format!("{nodes}|obj|12|0|0|0|0|0|0|100|100|5"));
    }

    fn completed(kv: &SyncKvStore) -> Option<String> {
        kv.lock().unwrap().get("coop:completed_nodes").cloned()
    }

    #[test]
    fn leader_change_does_not_complete_the_old_leaders_nodes() {
        let (rt, kv, _) = runtime();
        arrive(&rt, "a", "a", "story");
        for t in 0..5 {
            sync(&rt, t * 10_000, "a", "0xAAAA0001,0xAAAA0002");
        }
        arrive(&rt, "b", "b", "story");
        rt.on_player_leave("a", "a");
        for t in 5..20 {
            sync(&rt, t * 10_000, "b", "0xBBBB0001");
        }
        assert_eq!(completed(&kv), None);
    }

    #[test]
    fn node_completes_only_after_a_lasting_absence() {
        let (rt, kv, _) = runtime();
        arrive(&rt, "a", "a", "story");
        sync(&rt, 0, "a", "0xA1,0xA2");
        // Same cached list sent many times within one rescan period.
        for t in 1..9 {
            sync(&rt, t * 1_500, "a", "0xA2");
        }
        assert_eq!(completed(&kv), None);
        // The next scan sees it again; empty scans prove nothing.
        sync(&rt, 13_500, "a", "0xA1,0xA2");
        for t in 2..8 {
            sync(&rt, t * 10_000, "a", "");
        }
        assert_eq!(completed(&kv), None);

        for t in [100_000, 108_000] {
            sync(&rt, t, "a", "0xA2");
            assert_eq!(completed(&kv), None);
        }
        sync(&rt, 116_000, "a", "0xA2");
        assert_eq!(completed(&kv).as_deref(), Some("0xA1"));
    }

    #[test]
    fn balance_is_shared_by_every_spelling_of_a_name() {
        let (rt, kv, _) = runtime();
        kv.lock().unwrap().hydrate(vec![("econ:cash:host".into(), "1000".into())]);
        arrive(&rt, "a", "Host", "story");
        rt.on_net_event("a", "Host", "coop:mission_reward", "500|0");
        assert_eq!(kv.lock().unwrap().get("econ:cash:HOST").map(String::as_str), Some("1500"));
        assert!(kv.lock().unwrap().take_dirty().contains_key("econ:cash:host"), "writes the stored row");
    }

    /// Runs the real client script against stub game APIs; `poll(cash, stash, bank)` returns the
    /// `coop:mission_reward` payload it sent, or "".
    fn coop_client() -> Lua {
        let lua = sandboxed_lua().unwrap();
        exec(
            &lua,
            r#"
            local noop = function() return 0 end
            local stub = setmetatable({}, { __index = function() return noop end })
            clock, cash, stash, bank, sent, net, tick = 100000, 0, 0, 0, "", {}, nil
            rfo_ui = setmetatable(
                { arrival_open = false, c = {}, size = {}, pad = 0, radar_bottom = 0, clip = function(s) return s end }, { __index = function() return noop end })
            rfo = {
                side = "client",
                now_ms = function() return clock end,
                is_connected = function() return true end,
                log = noop,
                on_net = function(ev, f) net[ev] = f end,
                on_tick = function(f) tick = f end,
                emit_server = function(ev, pl) if ev == "coop:mission_reward" then sent = pl end end,
            }
            game = { state = function() return { valid = true, x = 9, y = 9, z = 9 } end }
            input = { is_focused = function() return false end }
            map = stub
            money = {
                get_cash = function() return cash end,
                get_stash = function() return stash end,
                get_bank = function() return bank end,
            }
            story = {
                active_nodes = function() return {} end,
                get_objective = function() return "" end,
                get_env = function() return { hour = 1, minute = 1, weather = 1 } end,
            }
            function poll(c, s, b, ms)
                cash, stash, bank, sent, clock = c, s, b, "", clock + (ms or 2000)
                tick()
                return sent
            end
            function expect(want, c, s, b, ms)
                local got = poll(c, s, b, ms)
                if got ~= want then
                    error(string.format("(%d, %d, %d): got '%s', want '%s'", c, s, b, got, want), 2)
                end
            end
            "#,
        )
        .unwrap();
        exec(&lua, include_str!("../../resources/story_coop/client/coop.lua")).unwrap();
        exec(&lua, r#"_rfo_mode = "story" net["coop:state"]("1|Host||||||||0|0|0|0")"#).unwrap();
        lua
    }

    #[test]
    fn moving_money_between_accounts_is_not_income() {
        let script = r#"
            expect("", 1000, 500, 9000)
            expect("", 3000, 500, 7000)      -- withdraw
            expect("", 0, 3500, 7000)        -- wallet to stash
            expect("", 0, 0, 10500)          -- deposit
            expect("700|0", 700, 0, 10500)   -- income
            expect("0|4000", 700, 0, 14500)
            expect("500|0", 2200, 0, 13500)  -- 500 earned while withdrawing 1000
            expect("", 100, 0, 13500)        -- spent
            expect("", 110, 0, 13500)        -- below the minimum
        "#;
        exec(&coop_client(), script).unwrap();
    }

    #[test]
    fn unknown_balances_never_create_income() {
        let script = r#"
            expect("", -1, -1, -1)
            expect("", 1000, 0, 5000)
            expect("", 3000, 0, -1)          -- withdrew 2000, bank unreadable
            expect("", 3000, 0, 3000)
            expect("", -1, 0, 3000)
            expect("250|0", 3250, 0, 3000)   -- earned during the gap
            expect("", 3250, 0, -1)
            expect("", 9000, 0, -1, 40000)   -- account gone for good: start over
            expect("100|0", 9100, 0, -1)
            expect("", 9100, 0, 3000)        -- account appears
            expect("", 12100, 0, 0)
        "#;
        exec(&coop_client(), script).unwrap();
    }

    #[test]
    fn granted_money_is_not_reported_as_income() {
        let script = r#"
            expect("", 1000, 0, 5000)
            _rfo_expected_cash_grant = 600
            expect("", 1600, 0, 5000)
            assert(_rfo_expected_cash_grant == 0)
            _rfo_expected_bank_grant = 2000
            expect("300|0", 1900, 0, 7000)   -- 300 earned next to a bank grant
            _rfo_expected_cash_grant = 800
            expect("", 0, 0, 9700)           -- grant deposited together with the wallet
            _rfo_expected_cash_grant = 50000 -- full wallet: never paid
            expect("", 0, 0, 9700)
            expect("", 0, 0, 9700, 12000)
            expect("0|400", 0, 0, 10100)
        "#;
        exec(&coop_client(), script).unwrap();
    }

    /// The real menu look, character selector, pause menu and admin menu in one state, in load order.
    /// `frame(keys...)` runs one frame with those keys held; `texts` and `blocked` are that frame's.
    fn menu_client() -> Lua {
        let lua = sandboxed_lua().unwrap();
        exec(
            &lua,
            r#"
            local noop = function() return 0 end
            local stub = setmetatable({}, { __index = function() return noop end })
            clock, held, blocked, texts, ticks, net, calls, role = 100000, {}, {}, {}, {}, {}, {}, "player"
            said, mouse, moves, cam = {}, { 0.99, 0.99, 0, 0 }, {}, nil
            rfo = {
                side = "client",
                now_ms = function() return clock end,
                is_connected = function() return true end,
                get_role = function() return role end,
                get_ping = function() return 40 end,
                get_peers = function() return { { id = "f1", name = "Friend", ping_ms = 30, x = 700, y = 1, z = 1 } } end,
                log = noop,
                on_net = function(ev, f)
                    local first = net[ev]
                    net[ev] = first and function(...) first(...) f(...) end or f
                end,
                on_tick = function(f) ticks[#ticks + 1] = f end,
                emit_server = function(ev, pl) calls[#calls + 1] = ev said[ev] = pl end,
                leave_game = function() calls[#calls + 1] = "leave" end,
            }
            ui = setmetatable({
                draw_text = function(s) texts[#texts + 1] = s end,
                visible = function() return shown ~= false end,
                aspect = function() return 16 / 9 end,
                text_width = function(s, size) return #s * size * 0.2 end,
            }, { __index = function() return noop end })
            input = {
                is_focused = function() return true end,
                is_key_down = function(vk) return held[vk] == true end,
                block_key = function(vk) blocked[vk] = true end,
                open_game_menu = function() calls[#calls + 1] = "game_menu" return true end,
                mouse = function() return table.unpack(mouse) end,
                take_mouse = noop,
            }
            valid = true
            out = {}                                  -- dead, downed or being_arrested
            blips = {}
            map = {
                add_blip = function(x, y) blips[#blips + 1] = string.format("%.0f %.0f", x, y) return #blips end,
                remove_blip = function(b) blips[b] = "gone" end,
            }
            game = setmetatable({
                state = function()
                    return { valid = valid, x = 9, y = 9, z = 9, health = 100, dead = out.dead, downed = out.downed,
                        being_arrested = out.being_arrested }
                end,
                catalog = function() return { weapon_cats = {}, vehicle_cats = {} } end,
                set_player_model = function() return true end,
                get_player_model = function() return "" end,
                sky_cam = function(...) cam = { ... } return true end,
                sky_cam_off = function() cam = nil end,
                wardrobe_open = false,                -- a bridge from before the character design
                set_loadout = false,                  -- ... and from before the PvP loadouts
                set_char_freeze = function(on) frozen = on end,
                teleport = function(x, y, z) moves[#moves + 1] = string.format("%.1f %.1f %.1f", x, y, z) end,
            }, { __index = function() return noop end })
            money = stub
            talked, tested, muted, voices, own_level, own_sending, mic_trouble = 0, 0, {}, {}, 0.0, false, ""
            mic = {
                talk = function() talked = talked + 1 end,
                test = function() tested = tested + 1 end,
                trouble = function() return mic_trouble end,
                own = function() return own_level, own_sending end,
                set = function(...) mic_set = { ... } end,
                mute = function(id, on) muted[id] = on end,
                speaking = function() return voices end,
            }
            phone_open, phone_shown, new_calls = false, false, 0
            phone = {
                ready = function() return true end,
                is_open = function() return phone_open end,
                draw = function(f) f() phone_shown = true end, -- as the bridge: shown when the drawing is done
                hide = function() phone_shown = false end,
                badges = function() return new_calls end,
                close = function() calls[#calls + 1] = "put_away" phone_open = false end,
            }
            input.key_text = function(vk) return (vk == 0x20) and " " or string.char(vk):lower() end
            story = setmetatable({ get_env = function() return { hour = 21, minute = 5 } end }, { __index = function() return noop end })
            function frame(...)
                clock, held, blocked, texts = clock + 33, {}, {}, {}
                for _, vk in ipairs({ ... }) do held[vk] = true end
                for _, f in ipairs(ticks) do f() end
            end
            function tap(vk) frame(vk) frame() end
            function shows(what)                      -- without the marks that keep digits and Latin words in order
                for _, s in ipairs(texts) do
                    if s:gsub("\xE2\x80[\x8F\xAA-\xAC]", ""):find(what, 1, true) then return true end
                end
                return false
            end
            function called(what)
                for _, c in ipairs(calls) do if c == what then return true end end
                return false
            end
            ESC, UP, DOWN, LEFT, ENTER, F8, F9 = 0x1B, 0x26, 0x28, 0x25, 0x0D, 0x77, 0x78
            PAUSE, SELECTOR, ARRIVAL = "قائمة الإيقاف", "معاينة", "وين تنزل"
            function click(x, y) mouse = { x, y, 0, 0 } frame() mouse[3] = 1 frame() mouse[3] = 0 frame() end
            -- Presses "land" and plays the server's answer until the player stands in the world.
            function land(answer)
                tap(ENTER)
                net["char:go"](answer or (said["char:arrive"]:match("^[^|]+")))
                for _ = 1, 60 do frame() end
            end
            -- From loading to playing: place and mode, then the character.
            function enter() frame() frame() land() tap(ENTER) frame() end
            "#,
        )
        .unwrap();
        for script in ["00_net/client/net", "00_ui_kit/client/kit", "01_live/client/live", "char_select/client/arrival", "char_select/client/zone", "char_select/client/select", "char_select/client/design", "char_select/client/loadout", "key_binds/client/keys", "player_radar/client/radar", "voice_chat/client/voice", "phone/client/look", "phone/client/phone", "phone/client/spot", "pause_menu/client/pause", "smsm_admin/client/menu", "launcher_messages/client/messages"] {
            let path = format!("{}/../resources/{script}.lua", env!("CARGO_MANIFEST_DIR"));
            exec(&lua, &fs::read_to_string(path).unwrap()).unwrap();
        }
        lua
    }

    #[test]
    fn esc_opens_the_smsm_menu_and_never_reaches_the_game() {
        let script = r#"
            frame() frame()                           -- the arrival screen opens by itself on entering the world
            assert(shows(ARRIVAL) and blocked[ESC] and not shows(PAUSE))
            tap(ESC)
            assert(shows(ARRIVAL) and blocked[ESC] and not shows(PAUSE), "Esc under the arrival screen must do nothing")
            land() assert(shows(SELECTOR) and not shows(ARRIVAL))
            tap(ENTER)                                -- character confirmed
            frame()
            tap(ESC)
            assert(shows(PAUSE) and shows("Friend") and blocked[ESC] and blocked[ENTER])
            tap(ESC)
            assert(not shows(PAUSE) and blocked[ESC] and not blocked[ENTER])
            valid = false frame()
            assert(not blocked[ESC], "a loading game keeps its own Esc")
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn pause_menu_rows_do_what_they_say() {
        let script = r#"
            enter()
            local function open() frame() tap(ESC) assert(shows(PAUSE)) end
            -- the game's own menu: Esc is handed over, and its echo does not reopen ours
            open() tap(DOWN) tap(DOWN) tap(DOWN) tap(DOWN) tap(DOWN) tap(ENTER)
            assert(called("game_menu") and not shows(PAUSE))
            tap(ESC) assert(not shows(PAUSE))
            clock = clock + 5000                      -- no frame ran while it was up
            frame(ESC) frame(ESC) assert(not shows(PAUSE), "the Esc that closed the game's menu")
            frame()
            -- leaving asks twice
            open() tap(UP) tap(ENTER) assert(not called("leave") and shows("متأكد"))
            tap(UP) assert(not shows("متأكد"))
            tap(DOWN) tap(ENTER) tap(ENTER) assert(called("leave"))
            -- change of character
            open() tap(DOWN) tap(ENTER) frame()
            assert(shows(SELECTOR) and not shows(PAUSE))
            tap(ESC)
            -- change of mode: Esc leaves it as it was
            open() tap(DOWN) tap(DOWN) tap(ENTER) frame()
            assert(shows(ARRIVAL) and cam and not shows(PAUSE))
            tap(ESC) assert(not shows(ARRIVAL) and not cam and not frozen)
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn the_pause_menu_changes_the_server_after_asking() {
        let script = r#"
            enter()
            local SWITCH, SURE = "تغيير السيرفر", "متأكد"
            local function open() frame() tap(ESC) assert(shows(PAUSE)) end
            local function pick() open() tap(UP) tap(UP) tap(ENTER) end
            open() assert(not shows(SWITCH), "a bridge without the list")
            tap(ESC)
            local list, asked, answer = { { name = "Home", addr = "home:1", current = true } }, {}, false
            rfo.servers = function() return list end
            rfo.switch_server = function(addr) asked[#asked + 1] = addr return answer end
            open() assert(not shows(SWITCH), "nowhere else to go")
            tap(ESC)
            list[2] = { name = "Two", addr = "two:1", current = false }
            list[3] = { name = "", addr = "three:1", current = false }
            pick()
            assert(shows("Home") and shows("أنت هنا") and shows("Two") and shows("three:1") and not shows(PAUSE))
            tap(ENTER) tap(ENTER) assert(#asked == 0 and not shows(SURE), "already there")
            -- back to the row it came from, by Esc and by Backspace
            tap(ESC) assert(shows(PAUSE) and shows(SWITCH))
            tap(ENTER) tap(0x08) assert(shows(PAUSE))
            tap(ENTER) tap(DOWN) tap(ENTER) assert(#asked == 0 and shows(SURE))
            tap(DOWN) assert(not shows(SURE))
            tap(UP) tap(ENTER) tap(ENTER)
            assert(#asked == 1 and asked[1] == "two:1" and shows("ما قدرنا") and shows("three:1"), "a refusal keeps the list")
            answer = true
            tap(ENTER) tap(ENTER)
            assert(#asked == 2 and shows("جاري الانتقال") and not shows("three:1") and not blocked[ENTER])
            -- a long list turns pages
            for i = 4, 15 do list[i] = { name = "Extra" .. i, addr = "x" .. i, current = false } end
            pick() assert(shows("Extra12") and not shows("Extra13"))
            tap(UP) assert(shows("Extra15") and not shows("Extra12"))
            tap(ENTER) tap(ENTER) assert(asked[3] == "x15" and not called("leave"))
            -- with the mouse: the second row, twice
            pick()
            local y = 0.120 + 0.068 + 0.004 + 1.5 * 0.044
            click(0.1, y) assert(#asked == 3 and shows(SURE))
            click(0.1, y) assert(asked[4] == "two:1")
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn arrival_shows_the_place_from_above_and_lands_where_the_server_says() {
        let script = r#"
            frame()
            net["char:places"]("beach|Beach|1941.1|1154.6|5.0;keys|Keys|-2339.1|-5535.5|3.2;")
            net["char:last_mode"]("pvp")
            frame() frame()
            assert(frozen and shows("Friend") and shows("Beach") and shows("Keys"))
            assert(cam[3] > 200 and cam[4] < -45, "looks down from high above")
            -- friend, own spot, Beach, Keys: glide to Beach and pick the story
            tap(DOWN) tap(DOWN)
            for _ = 1, 80 do frame() end
            assert(math.abs(cam[7] - 1941.1) < 0.1 and math.abs(cam[1] - 1941.1) < 200)
            tap(0x27)                                 -- the story card is the right one
            tap(ENTER)
            assert(said["char:arrive"] == "story|beach", said["char:arrive"])
            assert(#moves == 0 and _rfo_mode == nil, "nothing happens before the server's answer")
            net["char:go"]("story|1941.10|1154.60|5.00")
            for _ = 1, 60 do frame() end
            assert(moves[1] == "1941.1 1154.6 5.0" and _rfo_mode == "story" and not cam)
            assert(shows(SELECTOR) and frozen)
            tap(ENTER) frame() assert(not frozen and _rfo_char_spawn_done)
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn dying_on_the_first_pages_leaves_the_screen_and_they_come_back() {
        let script = r#"
            frame() frame() assert(shows(ARRIVAL) and frozen and cam)
            for _, how in ipairs({ "dead", "downed", "being_arrested" }) do
                out[how] = true frame()
                assert(not frozen and not cam, how)
                for _ = 1, 100 do frame(ENTER) frame() end
                assert(not shows(ARRIVAL) and not said["char:arrive"] and not rfo_ui.selector_open, how)
                out = {}
                for _ = 1, 40 do frame() assert(not shows(ARRIVAL), "the respawn is still at work") end
                for _ = 1, 30 do frame() end
                assert(shows(ARRIVAL) and frozen and cam, how)
            end
            -- a place already asked for is not flown to by a dead player
            tap(DOWN) tap(DOWN) tap(ENTER) assert(said["char:arrive"])
            out = { dead = true } frame() net["char:go"]("story|1.0|2.0|3.0")
            for _ = 1, 90 do frame() end assert(#moves == 0)
            out = {} for _ = 1, 70 do frame() end assert(shows(ARRIVAL))
            -- the character page is the same, and the game goes on after it
            land() assert(shows(SELECTOR) and frozen)
            out = { dead = true } frame() assert(not frozen) frame() assert(not shows(SELECTOR) and not _rfo_char_spawn_done)
            out = {} for _ = 1, 70 do frame() end assert(shows(SELECTOR) and frozen)
            tap(ENTER) frame() assert(not frozen and _rfo_char_spawn_done and not shows(SELECTOR))
            -- later both are only visits
            _rfo_open_arrival(false) frame() assert(shows(ARRIVAL))
            out = { downed = true } frame() out = {} for _ = 1, 90 do frame() end assert(not shows(ARRIVAL) and not cam)
            _rfo_open_char_selector() frame() assert(shows(SELECTOR))
            out = { downed = true } frame() out = {} for _ = 1, 90 do frame() end assert(not shows(SELECTOR) and not frozen)
        "#;
        play(&menu_client(), script).unwrap();
    }

    #[test]
    fn the_chosen_place_stays_chosen_while_friends_come_and_go() {
        let script = r#"
            local all = { f1 = { id = "f1", name = "Friend", x = 700, y = 1, z = 1 }, f2 = { id = "f2", name = "Sara", x = 800, y = 1, z = 1 },
                f3 = { id = "f3", name = "Omar", x = 900, y = 1, z = 1 } }
            local function here(...)
                local l = {}
                for i, id in ipairs({ ... }) do l[i] = all[id] end
                rfo.get_peers = function() return l end
                frame()
            end
            local function goes(where) return shows("انزل: ") and shows(" • " .. where) end
            here() net["char:places"]("beach|Beach|1941.1|1154.6|5.0;keys|Keys|-2339.1|-5535.5|3.2;") frame()
            assert(goes("مكانك المحفوظ"))
            here("f1") assert(goes("مكانك المحفوظ"), "a friend who appears does not push the choice away")
            tap(DOWN) assert(goes("Beach"))
            here("f1", "f2") assert(goes("Beach")) here() assert(goes("Beach"))
            here("f1", "f2") tap(UP) tap(UP) assert(goes("بجانب Sara"))
            here("f1", "f3", "f2") assert(goes("بجانب Sara")) here("f2") assert(goes("بجانب Sara"))
            here("f1") assert(goes("مكانك المحفوظ"), "not next to somebody else")
            here("f1", "f2") tap(UP) tap(ENTER) assert(said["char:arrive"]:match("|friend:f2$"), said["char:arrive"])
            net["char:go"]("story") frame() assert(shows("ما عاد موجود"), "and the player is told")
        "#;
        exec(&menu_client(), script).unwrap();
    }

    /// A wardrobe with a hat (2 styles, removable) and shoes (3 styles of 2 colours), as the bridge answers.
    const WARDROBE: &str = r#"
        A, D, X, RIGHT = 0x41, 0x44, 0x58, 0x27
        DESIGN, body, ready, wore = "تصميم الشخصية", "0xFBF1DAE41545B75D", 3, {}
        hat = { id = "hat", styles = 2, style = 0, colors = 0, color = 0, removable = true }
        shoes = { id = "shoes", styles = 3, style = 1, colors = 2, color = 1, removable = false }
        game.get_player_model = function() return body end
        game.wardrobe_open = function() calls[#calls + 1] = "open" return true end
        game.wardrobe_close = function() calls[#calls + 1] = "close" end
        game.wardrobe_slots = function()
            ready = ready - 1
            if ready > 0 then return nil end
            return { hat, shoes }
        end
        game.wardrobe_wear = function(id, style, color)
            local s = id == "hat" and hat or shoes
            wore[#wore + 1] = id .. " " .. style .. " " .. color
            s.style, s.color, s.colors = style, color, style > 0 and 2 or 0
            return true
        end
        game.wardrobe_undo = function() calls[#calls + 1] = "undo" return true end
        game.wardrobe_look = function() return "2|FBF1DAE41545B75D|01|01|look" end
        game.wardrobe_put_on = function(look) wore[#wore + 1] = look return true end
        function wait(n) for _ = 1, n do frame() end end
        -- The server answers a choice of character in the next frame: nothing is saved for it. Not with `silent`.
        local send, run, due = rfo.emit_server, frame, false
        rfo.emit_server = function(ev, pl) send(ev, pl) due = due or ev == "char:confirm_spawn" and not silent end
        frame = function(...)
            if due then due = false net["char:look"]("") end
            run(...)
        end
    "#;

    #[test]
    fn the_design_page_follows_the_character_and_keeps_the_look() {
        let script = r#"
            frame() frame() land() assert(shows(SELECTOR))
            body = "0x1"                              -- the new body is still on its way
            tap(ENTER)
            assert(shows(DESIGN) and frozen and not shows("معاينة"))
            wait(40) assert(not called("open"), "the clothes of the old body are of no use")
            body = "0xFBF1DAE41545B75D"
            net["char:look"]("2|FBF1DAE41545B75D|01|01|kept")
            wait(5) assert(wore[1]:find("kept") and not called("open"))
            wait(40) assert(called("open") and shows("القبعة") and shows("بدون") and shows("1 / 3"))
            local far = cam[3]
            wait(60) assert(math.abs(cam[3] - 9) < 1.2 and cam[1] ~= 9, "the camera is at the character")
            -- hat: nothing, first, second, nothing; colours and taking off
            wore = {}
            tap(RIGHT) tap(RIGHT) tap(0x45) tap(RIGHT) tap(LEFT) tap(X) tap(X)
            assert(table.concat(wore, ",") == "hat 1 1,hat 2 1,hat 2 2,hat 0 1,hat 2 1,hat 0 0", table.concat(wore, ","))
            -- shoes cannot be taken off
            wore = {}
            tap(DOWN) tap(X) tap(LEFT) tap(RIGHT)
            assert(table.concat(wore, ",") == "shoes 3 1,shoes 1 1", table.concat(wore, ","))
            wait(60) assert(cam[3] < 9, "shoes are seen from low")
            local before = cam[5]
            frame(D) frame(D) frame(D) frame() assert(math.abs(cam[5] - before) > 5, "turns around")
            assert(blocked[A] and blocked[ESC] and not shows(PAUSE))
            tap(ENTER)
            assert(said["char:save_look"]:find("^2|") and called("close") and not cam and not frozen)
            frame() assert(not shows(DESIGN) and not T_open())
        "#;
        let lua = menu_client();
        exec(&lua, WARDROBE).unwrap();
        exec(&lua, "function T_open() return rfo_ui.selector_open end").unwrap();
        exec(&lua, script).unwrap();
    }

    /// Characters that load or do not (`loads`), as the game answers `game.set_player_model`; `JASON` is played first.
    const CHARACTERS: &str = r#"
        JASON, SPACE, asked, loads = body, 0x20, {}, true
        OWN, HERS = "2|FBF1DAE41545B75D|01|01|own", "2|6B13B6B43F959856|01|01|hers"
        worn_look = OWN
        game.worn_look = function() return worn_look end
        game.set_player_model = function(m)
            asked[#asked + 1] = m
            if loads then body = m end
            return true
        end
        -- Chosen and dressed, and long enough ago that only the game knows what is worn.
        function play_as_jason() enter() wait(45) tap(ENTER) wait(160) wore, asked, said = {}, {}, {} end
        function try_on() tap(F9) tap(DOWN) tap(SPACE) end
        function times_called(what)
            local n = 0
            for _, c in ipairs(calls) do n = n + (c == what and 1 or 0) end
            return n
        end
    "#;

    fn wardrobe_client() -> Lua {
        let lua = menu_client();
        exec(&lua, WARDROBE).unwrap();
        exec(&lua, CHARACTERS).unwrap();
        lua
    }

    #[test]
    fn a_kept_look_that_comes_late_is_not_saved_over() {
        let script = r#"
            local HAT, on = "القبعة", false
            silent = true
            game.wardrobe_put_on = function(look) wore[#wore + 1] = look return on end
            enter() wait(150) assert(shows(HAT) and times_called("open") == 1)
            net["char:look"](OWN) tap(ENTER)
            assert(not said["char:save_look"] and shows(DESIGN) and not shows(HAT), "the clothes of a stranger")
            wait(250) assert(times_called("open") == 1 and wore[1] == OWN, "the page waits until the look is on")
            on = true wait(45) assert(times_called("open") == 2 and shows(HAT))
            tap(ENTER) assert(said["char:save_look"])

            -- what the player has changed meanwhile counts more
            said, on = {}, true
            _rfo_open_design() wait(45) tap(RIGHT) wore = {}
            net["char:look"](OWN) wait(20) assert(#wore == 0 and shows(HAT))
            tap(ENTER) assert(said["char:save_look"])

            -- a body that takes the game twelve seconds, without a frame in between
            tap(F9) loads, on, calls, wore = false, false, {}, {} tap(DOWN) tap(ENTER)
            net["char:look"](HERS)
            clock, body = clock + 12000, "0x6B13B6B43F959856" wait(60)
            assert(shows(DESIGN) and wore[1] == HERS and times_called("open") == 0)
            on = true wait(45) assert(times_called("open") == 1 and shows(HAT))
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn the_page_waits_for_what_the_server_has_saved() {
        let script = r#"
            local HAT = "القبعة"
            silent = true
            enter() wait(90) tap(ENTER)
            assert(shows(DESIGN) and not shows(HAT) and not said["char:save_look"], "whose clothes are these?")
            net["char:look"](OWN) wait(45) assert(shows(HAT) and wore[1] == OWN)
            tap(ENTER) assert(said["char:save_look"])
            -- a server that never says anything
            tap(F9) tap(DOWN) tap(ENTER) wait(60) assert(shows(DESIGN) and not shows(HAT))
            wait(90) assert(shows(HAT))
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn nobody_has_to_wait_for_the_clothes() {
        let script = r#"
            local HAT, on = "القبعة", false
            game.wardrobe_put_on = function(look) wore[#wore + 1] = look return on end
            enter() net["char:look"](OWN) wait(60) assert(shows(DESIGN) and shows("إغلاق") and frozen)
            tap(ENTER) assert(shows(DESIGN))
            tap(ESC) assert(not shows(DESIGN) and not shows(PAUSE) and not frozen and not cam)
            assert(not said["char:save_look"])
            -- the look still comes
            local tries = #wore wait(60) assert(#wore > tries)
            on = true wait(12) tries = #wore wait(60) assert(#wore == tries and wore[tries] == OWN)
            -- a key that is still down when the page is ready was not meant for it
            _rfo_open_design() for _ = 1, 90 do frame(ENTER) end
            assert(shows(HAT) and not said["char:save_look"])
            frame() tap(ENTER) assert(said["char:save_look"])
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn a_game_the_bridge_does_not_know_keeps_nobody_waiting() {
        for answer in ["nil", "false"] {
            let script = format!(
                r#"
                local told = false
                game.wardrobe_open = function() return false end
                game.wardrobe_put_on = function(look) wore[#wore + 1] = look return {answer} end
                enter() net["char:look"](OWN)
                for _ = 1, 60 do frame() told = told or shows("اللعبة ما حمّلت شكلك") end
                assert(not told, "choosing again would not help")
                assert(not shows(DESIGN) and not frozen and not cam and not said["char:save_look"])
                local tries = #wore wait(60) assert(#wore == tries)
                "#
            );
            play(&wardrobe_client(), &script).unwrap_or_else(|e| panic!("{answer}: {e}"));
        }
    }

    #[test]
    fn a_look_the_game_does_not_load_stays_saved() {
        // The bridge says so at once, or never comes to an end. Its own tries can take 45 seconds.
        for (answer, patience, frames) in [("nil", 0, 20), ("false", 1400, 900)] {
            let script = format!(
                r#"
                local LOST, told = "اللعبة ما حمّلت شكلك", false
                game.wardrobe_put_on = function(look) wore[#wore + 1] = look return {answer} end
                enter() net["char:look"](OWN)
                wait({patience}) assert(shows(DESIGN) and not shows("القبعة") and not shows(LOST))
                for _ = 1, {frames} do frame() told = told or shows(LOST) assert(not shows("القبعة")) end
                assert(told and not shows(DESIGN) and not frozen and not cam)
                local tries = #wore wait(60) assert(#wore == tries, "nobody asks again")
                tap(ENTER) assert(not said["char:save_look"])
                -- the player may still open the page and make a new one
                _rfo_open_design() wait(45) assert(shows("القبعة")) tap(ENTER) assert(said["char:save_look"])
                "#
            );
            play(&wardrobe_client(), &script).unwrap_or_else(|e| panic!("{answer}: {e}"));
        }
    }

    #[test]
    fn trying_somebody_on_again_remembers_the_right_clothes() {
        let script = r#"
            play_as_jason()
            try_on() worn_look = HERS tap(ESC) wait(20)
            assert(body == JASON and table.concat(wore) == OWN)
            -- the game still tells what the other one had on
            try_on() tap(ESC) wait(20)
            assert(body == JASON and table.concat(wore) == OWN .. OWN, table.concat(wore, " "))
            -- a design that was saved a moment ago
            worn_look, wore = OWN, {}
            _rfo_open_design() wait(45) tap(ENTER)
            try_on() tap(ESC) wait(20) assert(wore[1] == "2|FBF1DAE41545B75D|01|01|look", wore[1])
            -- after some seconds the game knows better
            wait(200) worn_look, wore = "2|FBF1DAE41545B75D|01|01|new", {}
            try_on() tap(ESC) wait(20) assert(wore[1] == worn_look, wore[1])
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn who_the_player_was_comes_back_even_when_it_takes_long() {
        let script = r#"
            local LOST = "ما رجعت شخصيتك"
            local function wait_for(what) for _ = 1, 300 do frame() if shows(what) then return true end end end
            play_as_jason()
            try_on() loads, asked = false, {} tap(ESC) wait(10) assert(#asked == 1 and asked[1] == JASON)
            loads = true wait(230) assert(body == JASON and wore[1] == OWN)
            wait(230) assert(#asked == 2, "done")
            -- never: three times, then the player is told
            loads = true try_on() loads, asked = false, {} tap(ESC)
            wait(400) assert(#asked == 2) wait(200) assert(#asked == 3)
            assert(wait_for(LOST)) wait(600) assert(#asked == 3)
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn a_body_that_took_twelve_seconds_is_dressed_all_the_same() {
        let script = r#"
            play_as_jason() try_on() loads = false tap(ESC) assert(#wore == 0)
            clock, body = clock + 12000, JASON wait(12) assert(wore[1] == OWN)
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn a_visit_to_the_page_after_a_death_forgets_nobody() {
        let script = r#"
            play_as_jason() try_on() assert(body ~= JASON)
            out = { dead = true } wait(5) out = {} frame()
            tap(F9) assert(shows(SELECTOR)) tap(ESC) wait(5) assert(body ~= JASON, "still getting up")
            wait(90) assert(body == JASON and wore[1] == OWN)
            -- and the same for a second death
            try_on() out = { dead = true } wait(5) out = {} frame() tap(F9)
            out = { dead = true } wait(5) out = {} wait(90) assert(body == JASON)
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn friends_hear_who_a_player_really_is() {
        let script = r#"
            play_as_jason()
            local function who() return said["char:confirm_spawn"]:match("^[^|]+") end
            loads = false tap(F9) tap(DOWN) tap(ENTER) assert(who() == "0x6B13B6B43F959856")
            assert(not said["char:confirm_spawn"]:find("|fix", 1, true))
            wait(230) assert(who() == JASON and said["char:confirm_spawn"]:find("Jason"), "it did not load")
            assert(said["char:confirm_spawn"]:match("|fix$"), "and the clothes stay as they are")
            -- in PvP it can take six seconds: nobody is told anything else meanwhile
            wait(60) tap(ESC) wait(20) tap(F9) tap(DOWN) tap(ENTER) local chosen = who() assert(chosen ~= JASON)
            wait(180) assert(who() == chosen) body = chosen wait(100) assert(who() == chosen)
        "#;
        play(&wardrobe_client(), script).unwrap();
    }

    #[test]
    fn leaving_the_design_page_puts_the_old_clothes_back() {
        let script = r#"
            enter() wait(45) assert(shows(DESIGN))
            tap(RIGHT) tap(ESC)
            assert(called("undo") and not said["char:save_look"] and not cam and not frozen and not shows(PAUSE))
            -- again from the pause menu, with the mouse: second row, then the "next style" box
            calls, ready, wore = {}, 3, {}
            tap(ESC) assert(shows(PAUSE) and shows(DESIGN))
            tap(DOWN) tap(DOWN) tap(ENTER) wait(45)
            assert(shows("القبعة") and not shows(PAUSE))
            hat.style = 0 frame()
            click(0.212, 0.168) assert(wore[1] == "hat 1 1", wore[1])
            -- dragging outside the panel turns the camera
            local before = cam[5]
            mouse = { 0.6, 0.5, 0, 0 } frame() mouse[3] = 1 frame() mouse[1] = 0.7 frame() mouse[3] = 0 frame()
            assert(math.abs(cam[5] - before) > 10)
            -- a bridge that cannot read the clothes lets the player go on
            tap(ESC) ready = 99999
            game.wardrobe_slots = function() return nil, "no" end
            _rfo_open_design() wait(45) assert(not shows(DESIGN) and not frozen and not cam)
        "#;
        let lua = menu_client();
        exec(&lua, WARDROBE).unwrap();
        exec(&lua, script).unwrap();
    }

    #[test]
    fn clothes_only_tried_on_do_not_survive_a_death() {
        let script = r#"
            enter() wait(45) assert(shows(DESIGN))
            tap(RIGHT) assert(wore[1] == "hat 1 1" and not called("undo"))
            out = { downed = true } frame()
            assert(calls[#calls - 1] == "undo" and calls[#calls] == "close", table.concat(calls, ","))
            frame() assert(not shows(DESIGN) and not frozen and not cam and not said["char:save_look"])
        "#;
        let lua = menu_client();
        exec(&lua, WARDROBE).unwrap();
        exec(&lua, script).unwrap();
    }

    #[test]
    fn shortcut_keys_can_be_changed_and_are_kept() {
        let script = r#"
            local F5, F7, K, Z = 0x74, 0x76, 0x4B, 0x5A
            KEYS = "رجّع الأزرار"
            enter() assert(said["keys:get"])
            net["keys:saved"]("character=75;nonsense=1;emote=999;")   -- K, from another computer
            tap(F9) assert(not shows("معاينة"), "the old key is free")
            tap(K) assert(shows("معاينة")) tap(ESC)
            -- the page: first row is the character key; the pressed key itself does nothing else
            local function open() frame() tap(ESC) tap(DOWN) tap(DOWN) tap(DOWN) tap(ENTER) frame() assert(shows(KEYS) and not shows(PAUSE)) end
            open() tap(ENTER) assert(shows("...")) frame(Z) assert(blocked[Z]) frame() frame()
            assert(not shows("...") and shows("Z") and said["keys:save"]:find("character=90;", 1, true))
            -- a key that is taken changes places
            calls = {}
            tap(ENTER) tap(F7)
            assert(said["keys:save"]:find("character=118;", 1, true) and said["keys:save"]:find("meetup=90;", 1, true))
            assert(not called("radar:request_meetup"))
            -- Esc gives up the question, then leaves the page
            tap(ENTER) tap(ESC) assert(shows(KEYS)) tap(ESC) assert(not shows(KEYS) and not shows(PAUSE))
            tap(Z) assert(called("radar:request_meetup"))
            -- back to the original keys; the last row opens the game's own settings
            open() tap(UP) tap(UP) tap(ENTER) assert(rfo_ui.key_name("character") == "F9" and rfo_ui.key_name("meetup") == "F7")
            tap(DOWN) tap(ENTER) assert(called("game_menu") and not shows(KEYS))
        "#;
        exec(&menu_client(), script).unwrap();

        let (rt, kv, _) = runtime();
        rt.on_player_join("a", "Ali");
        for bad in ["character=75", "character=0;", "character=300;", "x=1;;", "a b=5;", &"k=5;".repeat(25)] {
            rt.on_net_event("a", "Ali", "keys:save", bad);
        }
        assert!(kv.lock().unwrap().get("keys:Ali").is_none());
        rt.on_net_event("a", "Ali", "keys:save", "character=75;emote=116;");
        assert_eq!(kv.lock().unwrap().get("keys:Ali").unwrap(), "character=75;emote=116;");
    }

    #[test]
    fn a_saved_look_comes_back_with_its_character() {
        let (rt, kv, _, clients) = runtime_with_clients();
        let id = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(id, tx);
        let id = id.to_string();
        rt.on_player_join(&id, "Ali");
        let look = |model: u64, item: u32| format!("2|{model:016X}|01|01|{item:08X}44E21C909925C067");
        let saved = |kv: &SyncKvStore| kv.lock().unwrap().get("char:looks:Ali").cloned().unwrap_or_default();
        let sent = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| {
            let mut last = None;
            while let Ok(buf) = rx.try_recv() {
                match rfo_shared::decode(&buf[4..]) {
                    Ok(ServerMsg::LuaEvent { event, payload }) if event == "char:look" => last = Some(payload),
                    _ => {}
                }
            }
            last
        };
        rt.on_net_event(&id, "Ali", "char:save_look", "2|junk");
        rt.on_net_event(&id, "Ali", "char:save_look", &format!("{};x", look(1, 1)));
        assert_eq!(saved(&kv), "");
        rt.on_net_event(&id, "Ali", "char:save_look", &look(0xFBF1_DAE4_1545_B75D, 1));
        rt.on_net_event(&id, "Ali", "char:save_look", &look(2, 7));
        rt.on_net_event(&id, "Ali", "char:save_look", &look(0xFBF1_DAE4_1545_B75D, 5));
        assert_eq!(saved(&kv), format!("{};{}", look(0xFBF1_DAE4_1545_B75D, 5), look(2, 7)));
        received(&mut rx);
        rt.on_net_event(&id, "Ali", "char:confirm_spawn", "0x6B13B6B43F959856|Lucia");
        assert_eq!(sent(&mut rx).as_deref(), Some(""), "the page waits for this answer");
        rt.on_net_event(&id, "Ali", "char:confirm_spawn", "0xFBF1DAE41545B75D|Jason");
        assert_eq!(sent(&mut rx), Some(look(0xFBF1_DAE4_1545_B75D, 5)));
        // The chosen one did not load: the others hear who is there, and the player's clothes stay as they are.
        rt.on_net_event(&id, "Ali", "char:confirm_spawn", "0xFBF1DAE41545B75D|Jason|fix");
        assert_eq!(sent(&mut rx), None);
        assert_eq!(kv.lock().unwrap().get("char:label:Ali").map(String::as_str), Some("Jason"));
        // As many as there are characters, and the first one is still known.
        rt.on_net_event(&id, "Ali", "char:save_look", &look(10, 1));
        for model in 11..23 {
            rt.on_net_event(&id, "Ali", "char:save_look", &look(model, 1));
        }
        received(&mut rx);
        rt.on_net_event(&id, "Ali", "char:confirm_spawn", "0xA|First");
        assert_eq!(sent(&mut rx), Some(look(10, 1)));
        for model in 30..50 {
            rt.on_net_event(&id, "Ali", "char:save_look", &look(model, 1));
        }
        assert_eq!(saved(&kv).split(';').count(), 13);
    }

    #[test]
    fn a_silent_server_does_not_keep_the_player_in_the_air() {
        let script = r#"
            frame() frame() tap(ENTER)
            assert(not shows(ARRIVAL))
            clock = clock + 5000 frame() frame()
            assert(shows(ARRIVAL) and cam)
            net["char:go"]("pvp|1|2|3") frame()
            assert(shows(ARRIVAL), "a late answer to a request that was given up")
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn talking_and_its_settings() {
        let script = r#"
            local B, RIGHT = 0x42, 0x27
            enter()
            assert(calls[1] and said["voice:get"] and talked == 0)
            frame(B) frame(B) assert(talked == 2, "only while the key is held")
            frame() assert(talked == 2)
            own_sending, own_level = true, 0.5 frame() assert(shows("تتكلم")) own_sending = false
            voices = { { id = "f1", level = 0.4 } } frame() assert(shows("Friend")) voices = {}
            -- somebody starts to talk between two looks at the speakers
            local looks, speaking = 0, mic.speaking
            mic.speaking = function()
                looks = looks + 1
                return looks % 2 == 0 and { { id = "f1", level = 0.4 } } or {}
            end
            frame() frame() mic.speaking = speaking

            net["voice:saved"]("mode=open;to=near;volume=150;")
            assert(mic_set[1] == true and mic_set[2] == true and mic_set[3] == 150)
            frame(B) assert(talked == 2, "the key does nothing with an open microphone")
            net["voice:saved"]("") net["voice:saved"]("mode=nonsense;to=all;volume=5;")
            assert(mic_set[3] == 150, "unknown settings change nothing")

            _G._rfo_open_voice() frame() frame() assert(tested > 0 and shows("الصوت والمايك"))
            tap(RIGHT) assert(said["voice:save"] == "mode=off;to=near;volume=150;", said["voice:save"])
            tap(RIGHT) tap(DOWN) tap(RIGHT) tap(DOWN) tap(LEFT)
            assert(said["voice:save"] == "mode=key;to=all;volume=140;", said["voice:save"])
            tap(DOWN) tap(ENTER) assert(muted.f1 == true) tap(ENTER) assert(muted.f1 == false)
            tap(ESC) frame() assert(not shows("مين يسمعني"))
            mic_trouble = "blocked" frame(B) assert(shows("الخصوصية"))
            tap(ESC) assert(shows(PAUSE) and shows("الصوت والمايك"))
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn the_phone_and_its_apps() {
        let script = r#"
            local RIGHT, BACK, SHIFT, B = 0x27, 0x08, 0x10, 0x42
            local function take_out() tap(UP) phone_open = true frame() frame() assert(phone_shown and shows("21:05")) end
            enter() frame()
            assert(said["phone:get"] and not phone_shown)
            -- a call in the story: the game takes its phone out by itself and keeps its own screen
            phone_open = true frame() frame() assert(not phone_shown and not blocked[ENTER])
            phone_open = false frame()
            -- the player's own key: our screen, and the game's phone gets none of the keys
            take_out() assert(shows("الرسائل") and shows("جوال القصة") and blocked[ENTER] and blocked[SHIFT] and blocked[BACK])
            tap(ESC) assert(called("put_away")) frame() assert(not phone_shown and not shows("الرسائل") and not blocked[ENTER])
            tap(ESC) assert(shows(PAUSE)) tap(ESC)

            -- messages: the launcher's, with what is new, and an answer typed on the keyboard
            net["phone:saved"]("theme=ocean;seen=4;")
            net["phone:messages"]("Ali\n4\tFriend\tAli\t1\told\n5\tSam\tAli\t2\tsalam\n6\tSam\t\t3\tto all\n7\tAli\tSam\t4\tmine")
            take_out() assert(shows("رسائل جديدة"))
            tap(ENTER) assert(shows("نفس محادثات") and shows("Friend") and shows("Sam") and shows("mine") and not shows("Ali"))
            tap(DOWN) tap(ENTER) assert(shows("salam") and shows("mine") and not shows("to all"))
            assert(said["phone:save"] == "theme=ocean;seen=7;", said["phone:save"])
            talked = 0
            tap(0x48) tap(B) tap(0x20) tap(0x49) frame() assert(shows("hb i|"), "typed") assert(talked == 0, "B writes here")
            assert(blocked[0x57] and blocked[0x48], "writing does not move the player")
            tap(BACK) frame() assert(shows("hb |")) tap(0x49) tap(ENTER)
            assert(said["phone:send"] == "Sam\nhb i", said["phone:send"])
            net["phone:refused"]("too_many") frame() assert(shows("شوي شوي") and shows("hb i|"), "not lost")
            tap(ENTER) tap(0x48) frame() assert(shows("h|"))
            net["phone:refused"]("nobody_there") frame() assert(shows("مو موجود") and shows("h|"), "what is being written stays")
            tap(BACK) tap(BACK) frame() assert(shows("نفس محادثات"), "Backspace on an empty line goes back")
            tap(ESC) frame() assert(shows("21:05") and not shows("رسائل جديدة"))

            -- players, sound, theme
            tap(LEFT) tap(ENTER) assert(shows("Friend") and shows("691"))
            assert(shows("1 معك في السيرفر"))
            tap(ENTER) assert(called("phone:share_spot") and not called("radar:request_meetup") and #moves == 0)
            net["phone:spot_sent"]("1") frame() assert(shows("وصل مكانك"))
            net["phone:spot_sent"]("0") frame() assert(shows("ما فيه أحد معك"))
            net["phone:spot_sent"]("wait") frame() assert(shows("شوي شوي"))
            tap(DOWN) tap(DOWN) tap(ENTER) tap(DOWN) tap(ENTER) assert(muted.f1 == true)
            tap(ESC) tap(ESC) tap(LEFT) tap(ENTER) frame() assert(tested > 0 and shows("مين يسمعني"))
            tap(RIGHT) assert(said["voice:save"] == "mode=open;to=all;volume=100;", said["voice:save"])
            tap(ESC) frame() assert(shows("21:05"))

            -- an app of ours that is a menu: the phone goes back into the pocket first
            tap(LEFT) tap(ENTER) frame() assert(not phone_shown) frame() assert(shows(SELECTOR)) tap(ESC)
            -- the game's own phone stays reachable, and a phone that will not close is given back to the game
            take_out() tap(RIGHT) new_calls = 2 tap(ENTER) frame() assert(phone_open and not phone_shown and not blocked[ENTER])
            phone_open = false frame()
            phone.close = function() end
            take_out() tap(ESC) for _ = 1, 60 do frame() end assert(not phone_shown and not blocked[ENTER])
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn going_to_a_friend_is_a_row_of_its_own_and_none_in_pvp() {
        let script = r#"
            enter() frame()
            local function players() tap(UP) phone_open = true frame() frame() tap(LEFT) tap(ENTER) assert(shows("أرسل مكاني للكل")) end
            _rfo_mode = "pvp" players() assert(not shows("تنتقل أنت بجانبه"))
            _rfo_mode = "story" frame() assert(shows("تنتقل أنت بجانبه"))
            tap(DOWN) frame(ENTER) assert(called("put_away") and not called("radar:request_meetup"), "pocketed first")
            frame() assert(called("radar:request_meetup") and not called("phone:share_spot"))
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn a_shared_location_is_marked_for_a_while() {
        let script = r#"
            enter() frame()
            net["phone:spot"]("s1|309|409|5.00|Sam | Co") frame()
            assert(blips[1] == "309 409" and shows("Sam | Co أرسل لك مكانه • 500") and shows("دقيقتين"))
            assert(#moves == 0 or moves[#moves] ~= "309.0 409.0 5.0", "nobody is moved")
            -- one marker for each sender, gone after two minutes
            net["phone:spot"]("s1|50|60|5|Sam") net["phone:spot"]("s2|70|80|5|Ali") frame()
            assert(table.concat(blips, ",") == "gone,50 60,70 80", table.concat(blips, ","))
            clock = clock + 110000 frame() assert(blips[2] == "50 60")
            clock = clock + 11000 frame() assert(blips[2] == "gone" and blips[3] == "gone")
            -- or with a change of mode
            net["phone:spot"]("s1|50|60|5|Sam") frame() assert(blips[4] == "50 60")
            _rfo_mode = "pvp" frame() assert(blips[4] == "gone")
            net["phone:spot"]("nonsense") net["phone:spot"]("s1|a|b|c|Sam") frame() assert(#blips == 4)
            -- or with the one who sent it
            net["phone:spot"]("s1|50|60|5|Sam") net["phone:spot"]("s2|70|80|5|Ali") net["live:gone"]("s1") frame()
            assert(blips[5] == "gone" and blips[6] == "70 80", table.concat(blips, ","))
            clock = clock + 125000 frame() assert(blips[6] == "gone")
            -- a bridge without markers still tells it
            map = nil net["phone:spot"]("s1|50|60|5|Omar") frame() assert(shows("Omar") and not shows("دقيقتين"))
        "#;
        let lua = menu_client();
        // The radar's own markers are not part of this.
        exec(&lua, "rfo.get_peers = function() return {} end").unwrap();
        exec(&lua, script).unwrap();
    }

    #[test]
    fn long_messages_are_wrapped() {
        let script = r#"
            local L = rfo_phone_look
            local lines = L.wrap("واحد اثنين ثلاثة اربعة خمسة", 12)
            assert(#lines == 3 and lines[1] == "واحد اثنين", lines[1])
            for _, l in ipairs(L.wrap(("ب"):rep(60) .. " x", 25)) do assert(utf8.len(l) <= 25) end
            assert(#L.wrap(("كلمة "):rep(80), 20, 4) == 4)
            assert(#L.wrap("", 20) == 0)
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn voice_settings_are_kept_only_when_valid() {
        let (rt, kv, _) = runtime();
        rt.on_player_join("a", "Ali");
        rt.on_net_event("a", "Ali", "voice:save", "mode=open;to=near;volume=150;");
        let kept = || kv.lock().unwrap().get("voice:Ali").cloned();
        assert_eq!(kept().as_deref(), Some("mode=open;to=near;volume=150;"));
        for bad in ["mode=open;to=near;volume=900;", "x", "mode=open;to=near;volume=15;x", ""] {
            rt.on_net_event("a", "Ali", "voice:save", bad);
        }
        assert_eq!(kept().as_deref(), Some("mode=open;to=near;volume=150;"));
    }

    #[test]
    fn a_message_from_the_launcher_is_shown_in_the_game() {
        let script = r#"
            net["launcher:message"]("Ali\nhello") frame()
            assert(shows("hello") and shows("Ali"))
            net["launcher:message"]("Ali\nsecond") frame()
            assert(shows("hello") and shows("second"), "one message does not replace another")
            clock = clock + 8000 frame() assert(not shows("hello"))
            net["launcher:message"]("Ali\n" .. string.rep("س", 200)) frame()
            assert(shows("سسسس") and shows("…") and not shows(string.rep("س", 65)))
            net["launcher:message"]("nothing") frame()
            net["launcher:everyone"]("Sam\nto all") frame()
            assert(shows("to all") and shows("للكل من Sam"))
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn menus_work_with_the_mouse_alone() {
        let script = r#"
            frame() frame()
            click(0.45, 0.70)                         -- the left card: PvP
            click(0.60, 0.87)                         -- the button under the cards
            assert(said["char:arrive"]:match("^pvp|"), said["char:arrive"])
            net["char:go"]("pvp") for _ = 1, 60 do frame() end
            mouse[1], mouse[2] = 0.1, 0.9
            tap(ENTER) frame() tap(ESC) assert(shows(PAUSE))
            click(0.1, 0.120 + 0.072 + 0.044 * 1.5)   -- second row
            frame() assert(shows(SELECTOR) and not shows(PAUSE))
            mouse[3] = 2 frame() mouse[3] = 0 clock = clock + 5000 frame()  -- the toast is gone by then
            assert(not shows(SELECTOR), "the right button goes back")

            -- a touchpad turns the wheel in small parts: only a whole notch counts, in either direction
            local function turn(by) mouse[4] = mouse[4] + by rfo_ui.use_mouse() frame() return rfo_ui.wheel() end
            turn(0) turn(0)
            assert(turn(-30) == 0 and turn(-30) == 0 and turn(-30) == 0 and turn(-30) == -1)
            assert(turn(50) == 0 and turn(80) == 1 and turn(-10) == 0 and turn(-240) == -2)
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn esc_closes_the_admin_menu_without_opening_the_pause_menu() {
        let script = r#"
            role = "admin"
            enter()
            tap(F8) frame()
            assert(shows("قائمة الإدارة"))
            frame(ESC) frame(ESC) frame(ESC) frame() frame()
            assert(not shows("قائمة الإدارة") and not shows(PAUSE))
            tap(ESC) assert(shows(PAUSE) and shows("قائمة الإدارة"))
            tap(DOWN) tap(DOWN) tap(DOWN) tap(ENTER) assert(called("smsm:check_access"))
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn all_server_resources_load_in_the_sandbox() {
        let (rt, _, _) = runtime();
        let loaded = rt.script_names();
        let server = loaded.iter().filter(|l| l.contains("[server:")).count();
        assert_eq!(server, 13, "{loaded:?}");
    }

    /// Two players side by side; returns what `b` got from one shot of `a`.
    fn shoot(rt: &LuaRuntime, rx: &mut mpsc::UnboundedReceiver<Vec<u8>>, at_ms: u64, a: &str, b: &str) -> bool {
        set_clock(rt, at_ms);
        received(rx);
        rt.on_net_event(a, "A", "pvp:hit", &format!("{b}|20|0x1"));
        received(rx).contains(&"pvp:take_damage".to_string())
    }

    #[test]
    fn only_players_who_both_picked_pvp_can_hurt_each_other() {
        let (rt, kv, players, clients) = runtime_with_clients();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(b, tx);
        for id in [a, b] {
            let st = PlayerState {
                id,
                name: String::new(),
                pos: Vec3 { x: 500.0, y: 0.0, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(id, st);
        }
        let (a, b) = (a.to_string(), b.to_string());
        set_clock(&rt, 1_000);
        rt.on_player_join(&a, "A");
        rt.on_player_join(&b, "B");
        assert!(!shoot(&rt, &mut rx, 50_000, &a, &b), "still choosing");
        rt.on_net_event(&a, "A", "char:arrive", "pvp|here");
        rt.on_net_event(&b, "B", "char:arrive", "story|here");
        assert!(!shoot(&rt, &mut rx, 60_000, &a, &b), "story players are off limits");
        rt.on_net_event(&b, "B", "char:arrive", "pvp|here");
        assert_eq!(kv.lock().unwrap().get("char:mode:B").map(String::as_str), Some("pvp"));
        assert!(!shoot(&rt, &mut rx, 70_000, &a, &b), "held still by the character page");
        rt.on_net_event(&b, "B", "char:confirm_spawn", "0x1|Jason");
        assert!(!shoot(&rt, &mut rx, 85_000, &a, &b), "held still by the weapons page");
        rt.on_net_event(&b, "B", "pvp:armed", "");
        assert!(!shoot(&rt, &mut rx, 88_900, &a, &b), "protected just after arriving");
        rt.on_net_event(&b, "B", "pvp:armed", "");
        assert!(shoot(&rt, &mut rx, 89_100, &a, &b), "armed once more is no new protection");

        // Up again by an admin's hand: as safe as after the usual respawn.
        rt.on_net_event(&b, "B", "events:player_died", "500|0|5|0x0|0|x");
        rt.on_admin_revive(&b, "respawn_here");
        assert!(!shoot(&rt, &mut rx, 92_900, &a, &b));
        assert!(shoot(&rt, &mut rx, 93_200, &a, &b));
        rt.on_net_event(&b, "B", "char:arrive", "nonsense|here");
        rt.on_net_event(&b, "B", "char:confirm_spawn", "0x1|Jason");
        assert!(shoot(&rt, &mut rx, 94_000, &a, &b), "an unknown mode or another character changes nothing");
        rt.on_net_event(&b, "B", "char:arrive", "pvp|keys");
        assert!(!shoot(&rt, &mut rx, 97_900, &a, &b), "another place in the same mode");
        assert!(shoot(&rt, &mut rx, 98_100, &a, &b));
        rt.on_net_event(&b, "B", "char:arrive", "story|here");
        assert!(!shoot(&rt, &mut rx, 99_000, &a, &b));

        // Somebody who never leaves the character page is protected for a minute, no longer.
        rt.on_player_leave(&b, "B");
        set_clock(&rt, 100_000);
        rt.on_player_join(&b, "B");
        rt.on_net_event(&b, "B", "char:arrive", "pvp|here");
        assert!(!shoot(&rt, &mut rx, 159_900, &a, &b));
        assert!(shoot(&rt, &mut rx, 160_100, &a, &b));
    }

    #[test]
    fn everyone_knows_the_same_about_everyone_at_once() {
        let (rt, _, _, clients) = runtime_with_clients();
        let (a, b) = (Uuid::new_v4().to_string(), Uuid::new_v4());
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(b, tx);
        let menus = menu_client();
        let told = || -> Vec<(String, String)> {
            let lua = rt.lua.lock().unwrap();
            let sent: Table = lua.globals().get("sent").unwrap();
            let all = sent.sequence_values::<Table>().map(|t| t.unwrap()).map(|t| (t.get(1).unwrap(), t.get(2).unwrap())).collect();
            sent.clear().unwrap();
            all
        };
        let shown = |events: Vec<(String, String)>| {
            let net: Table = menus.globals().get("net").unwrap();
            for (event, payload) in events.into_iter().filter(|(e, _)| e.starts_with("live:")) {
                net.get::<mlua::Function>(event).unwrap().call::<()>(payload).unwrap();
            }
        };
        let knows = |what: &str| exec(&menus, &format!("local a = '{a}' {what}")).unwrap();
        exec(
            &rt.lua.lock().unwrap(),
            "sent = {} rfo.emit_all_clients = function(event, payload) sent[#sent + 1] = { event, payload } end",
        )
        .unwrap();

        // Each change reaches the open menus with the message about it, without anybody asking.
        rt.on_player_join(&a, "A");
        arrive(&rt, &a, "A", "story");
        shown(told());
        knows("assert(rfo_ui.live(a, 'mode') == 'story' and rfo_ui.count_mode('story') == 1 and not rfo_ui.live(a, 'area'))");
        rt.on_net_event(&a, "A", "char:arrive", "pvp|beach");
        rt.on_net_event(&a, "A", "char:confirm_spawn", "0x1|Jason|x\ny");
        shown(told());
        knows("assert(rfo_ui.live(a, 'mode') == 'pvp' and rfo_ui.live(a, 'area') == 'أوشن بيتش' and rfo_ui.live(a, 'char') == 'Jason')");
        knows("assert(rfo_ui.count_mode('story') == 0 and rfo_ui.count_mode('pvp') == 1)");
        rt.on_net_event(&a, "A", "events:player_died", "1|2|3|0x0|0|fall");
        rt.on_tick(1);
        shown(told());
        knows("assert(rfo_ui.live(a, 'state') == 'down')");
        rt.on_tick(2);
        assert!(!told().iter().any(|(e, _)| e.starts_with("live:")), "nothing new, nothing sent");
        rt.on_tick(now_ms() + 6_000);
        rt.on_tick(now_ms() + 6_100);
        shown(told());
        knows("assert(rfo_ui.live(a, 'state') == nil)");

        // Whoever comes later is told all of it, and nobody keeps those who left.
        rt.on_net_event(&b.to_string(), "B", "live:hello", "");
        let mut all = Vec::new();
        while let Ok(buf) = rx.try_recv() {
            if let Ok(ServerMsg::LuaEvent { event, payload }) = rfo_shared::decode(&buf[4..]) {
                all.push((event, payload));
            }
        }
        knows("net_before = rfo_ui.count_mode('pvp')");
        shown(vec![("live:all".into(), String::new())]);
        knows("assert(rfo_ui.count_mode('pvp') == 0)");
        shown(all);
        knows("assert(rfo_ui.live(a, 'mode') == 'pvp' and rfo_ui.live(a, 'char') == 'Jason')");
        rt.on_player_leave(&a, "A");
        shown(told());
        knows("assert(rfo_ui.live(a, 'mode') == nil and rfo_ui.count_mode('pvp') == 0)");
    }

    #[test]
    fn what_was_missed_under_the_games_own_menu_is_asked_for_again() {
        let lua = menu_client();
        let events = Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/game_events/client/events.lua");
        exec(&lua, &fs::read_to_string(events).unwrap()).unwrap();
        let script = r#"
            local at = { valid = true, x = 9, y = 9, z = 9, health = 100, speed_kmh = 0, wanted_level = 0 }
            game.state = function() return at end
            local function asked()
                local hello, query = 0, 0
                for _, c in ipairs(calls) do
                    hello, query = hello + (c == "live:hello" and 1 or 0), query + (c == "pvp:query" and 1 or 0)
                end
                return hello .. " " .. query
            end
            for _ = 1, 100 do frame() end assert(asked() == "1 1", asked())
            clock = clock + 2500 frame() assert(asked() == "1 1", "a short stop loses nothing")
            clock = clock + 60000 frame() assert(asked() == "2 2", asked())
            for _ = 1, 100 do frame() end assert(asked() == "2 2", asked())
        "#;
        exec(&lua, script).unwrap();
    }

    #[test]
    fn one_player_cannot_fill_the_screens_of_the_others() {
        let (rt, _, _) = runtime();
        exec(
            &rt.lua.lock().unwrap(),
            "sent = {} rfo.emit_all_clients = function(event, payload) sent[#sent + 1] = event .. ' ' .. payload end",
        )
        .unwrap();
        let sent = |what: &str| -> Vec<String> {
            let sent: Table = rt.lua.lock().unwrap().globals().get("sent").unwrap();
            sent.sequence_values::<String>().map(|s| s.unwrap()).filter(|s| s.starts_with(what)).collect()
        };
        set_clock(&rt, 1_000);
        arrive(&rt, "a", "Ali", "story");
        rt.on_net_event("a", "Ali", "char:confirm_spawn", &format!("0x1|{}", "😀".repeat(4_000)));
        assert_eq!(sent("live:set a|char|"), [format!("live:set a|char|{}", "😀".repeat(40))]);

        for _ in 0..10 {
            rt.on_net_event("a", "Ali", "events:story_out", "dead|Fall");
        }
        assert_eq!(sent("events:killfeed").len(), 1);
        set_clock(&rt, 9_000);
        rt.on_net_event("a", "Ali", "events:story_out", "arrested|Police Arrest");
        assert_eq!(sent("events:killfeed").len(), 2, "the next one is told");
    }

    #[test]
    fn only_a_weather_the_games_can_set_is_passed_on() {
        let (rt, kv, _) = runtime();
        arrive(&rt, "a", "a", "story");
        let weather = |s: &str| {
            rt.on_net_event("a", "a", "coop:host_sync", &format!("0xA1|obj|12|0|{s}|0|0|0|0|100|100|5"));
            kv.lock().unwrap().get("coop:weather").cloned().unwrap()
        };
        assert_eq!(weather("4294967295"), "4294967295");
        for bad in ["1e300", "-1", "4294967296", "0.5", "x", ""] {
            assert_eq!(weather(bad), "4294967295", "{bad}");
        }
        assert_eq!(weather("0"), "0");
    }

    #[test]
    fn arriving_over_and_over_does_not_keep_a_player_safe() {
        let (rt, _, players, clients) = runtime_with_clients();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(b, tx);
        for id in [a, b] {
            let st = PlayerState {
                id,
                name: String::new(),
                pos: Vec3 { x: 500.0, y: 0.0, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(id, st);
        }
        let (a, b) = (a.to_string(), b.to_string());
        let arrive_b = |at_ms: u64, mode: &str| {
            set_clock(&rt, at_ms);
            rt.on_net_event(&b, "B", "char:arrive", &format!("{mode}|here"));
        };
        set_clock(&rt, 0);
        arrive(&rt, &a, "A", "pvp");
        rt.on_net_event(&a, "A", "char:confirm_spawn", "0x1|Jason");
        rt.on_player_join(&b, "B");

        // Back from the character page to the arrival screen and down again: still the same minute.
        arrive_b(100_000, "pvp");
        arrive_b(150_000, "pvp");
        assert!(!shoot(&rt, &mut rx, 159_900, &a, &b));
        assert!(shoot(&rt, &mut rx, 160_100, &a, &b));
        set_clock(&rt, 170_000);
        rt.on_net_event(&b, "B", "char:confirm_spawn", "0x1|Jason");
        rt.on_net_event(&b, "B", "pvp:armed", "");
        assert!(!shoot(&rt, &mut rx, 173_900, &a, &b), "however long the choice took");
        assert!(shoot(&rt, &mut rx, 174_100, &a, &b));

        // Once in the game: a player who keeps arriving can be hit in between, in one mode or by way of the other.
        for (start, modes) in [(200_000, ["pvp", "pvp"]), (300_000, ["story", "pvp"])] {
            let mut hits = 0;
            for i in 0..10 {
                let at = start + i * 3_000;
                for mode in modes {
                    arrive_b(at, mode);
                }
                hits += shoot(&rt, &mut rx, at + 2_900, &a, &b) as u32;
            }
            assert!(hits >= 5, "{modes:?}: hit {hits} times in 10");
        }

        // Shooting gives the protection up, and the next arrival does not bring it back at once.
        arrive_b(400_000, "pvp");
        assert!(!shoot(&rt, &mut rx, 400_100, &a, &b));
        rt.on_net_event(&b, "B", "pvp:hit", &format!("{a}|20|0x1"));
        arrive_b(400_200, "pvp");
        assert!(shoot(&rt, &mut rx, 400_300, &a, &b));
    }

    #[test]
    fn pvp_players_stay_in_the_area_they_picked() {
        let (rt, _, players, clients) = runtime_with_clients();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (tx_b, mut rx_b) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(a, tx);
        clients.lock().unwrap().insert(b, tx_b);
        let put = |id: Uuid, x: f32, y: f32| {
            let st = PlayerState {
                id,
                name: "A".into(),
                pos: Vec3 { x, y, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(id, st);
        };
        let sent = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>, want: &str| {
            let mut last = None;
            while let Ok(buf) = rx.try_recv() {
                match rfo_shared::decode(&buf[4..]) {
                    Ok(ServerMsg::LuaEvent { event, payload }) if event == want => last = Some(payload),
                    _ => {}
                }
            }
            last
        };
        let (ida, idb) = (a.to_string(), b.to_string());
        let tick = |ms: u64| {
            set_clock(&rt, ms);
            rt.on_tick(ms);
        };
        put(a, 500.0, 0.0);
        set_clock(&rt, 0);
        rt.on_player_join(&ida, "A");
        rt.on_player_join(&idb, "B");
        rt.on_net_event(&ida, "A", "char:arrive", "story|beach");
        assert_eq!(sent(&mut rx, "pvp:zone").as_deref(), Some(""), "the story has no edge");
        rt.on_net_event(&ida, "A", "char:arrive", "pvp|beach");
        assert_eq!(sent(&mut rx, "pvp:zone").as_deref(), Some("1310|-370|2210|1500|أوشن بيتش"));

        // On the way down nobody is outside yet; later three seconds out there are enough.
        tick(5_000);
        tick(11_000);
        assert_eq!(sent(&mut rx, "pvp:back"), None);
        put(a, 1941.0, 1154.0);
        tick(20_000);
        put(a, 2213.0, 1154.0);
        tick(21_000);
        tick(29_000);
        assert_eq!(sent(&mut rx, "pvp:back"), None, "a step over the line is their own game's work");
        put(a, 2300.0, 1154.0);
        tick(30_000);
        tick(32_000);
        assert_eq!(sent(&mut rx, "pvp:back"), None);
        tick(33_100);
        assert_eq!(sent(&mut rx, "pvp:back").as_deref(), Some("1941.10|1154.60|5.00"));

        // Dying outside brings them back inside, dying inside leaves them there.
        let dies_at = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>, ms: u64, at: &str| {
            set_clock(&rt, ms);
            rt.on_net_event(&ida, "A", "events:player_died", at);
            tick(ms + 5_100);
            sent(rx, "events:respawn_now").unwrap()
        };
        assert!(dies_at(&mut rx, 40_000, "2300|1154|5|0x0|0|x").starts_with("1941.10|1154.60|5.00|"));
        assert!(dies_at(&mut rx, 50_000, "1700|900|0.2|0x0|0|x").starts_with("1941.10|1154.60|5.00|"), "drowned");
        assert!(dies_at(&mut rx, 60_000, "1700|900|5|0x0|0|x").starts_with("1701.20|901.20|"));

        // F7 does not lead out, and a friend's area is the friend's, wherever in it they stand.
        put(a, 1600.0, 0.0);
        rt.on_net_event(&ida, "A", "radar:request_meetup", "");
        assert_eq!(sent(&mut rx, "radar:meetup_coords"), None);
        rt.on_net_event(&idb, "B", "char:arrive", &format!("pvp|friend:{ida}"));
        assert_eq!(sent(&mut rx_b, "pvp:zone").as_deref(), Some("1310|-370|2210|1500|أوشن بيتش"));

        // A spot of their own: known as soon as they stand in the world, 300 m to every side.
        players.lock().unwrap().remove(&b);
        rt.on_net_event(&idb, "B", "char:arrive", "pvp|here");
        assert_eq!(sent(&mut rx_b, "pvp:zone").as_deref(), Some(""));
        put(b, 0.0, 0.0);
        tick(70_000);
        assert_eq!(sent(&mut rx_b, "pvp:zone"), None);
        put(b, 3000.4, -2000.0);
        tick(71_000);
        assert_eq!(sent(&mut rx_b, "pvp:zone").as_deref(), Some("2700|-2300|3300|-1700|منطقة القتال"));
        rt.on_net_event(&idb, "B", "char:arrive", "story|here");
        put(b, 9000.0, 0.0);
        for ms in 90..100 {
            tick(ms * 1_000);
        }
        assert_eq!(sent(&mut rx_b, "pvp:back"), None, "the story lets everyone go anywhere");
    }

    /// Only opponents are to be seen in PvP, so nobody of the story is sent there.
    #[test]
    fn nobody_goes_to_a_friend_who_is_in_pvp() {
        let (rt, _, players, clients) = runtime_with_clients();
        let ids = [Uuid::new_v4(), Uuid::new_v4()];
        let mut rx = Vec::new();
        for (id, x) in ids.into_iter().zip([1941.0, 300.0]) {
            let (tx, r) = mpsc::unbounded_channel();
            clients.lock().unwrap().insert(id, tx);
            rx.push(r);
            rt.on_player_join(&id.to_string(), "A");
            let st = PlayerState {
                id,
                name: "A".into(),
                pos: Vec3 { x, y: 1154.0, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(id, st);
        }
        let asked = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| {
            rt.on_net_event(&ids[1].to_string(), "A", "radar:request_meetup", "");
            let mut told = Vec::new();
            while let Ok(buf) = rx.try_recv() {
                if let Ok(ServerMsg::LuaEvent { event, .. }) = rfo_shared::decode(&buf[4..]) {
                    if event.starts_with("radar:") {
                        told.push(event);
                    }
                }
            }
            told
        };
        for (first, sent) in [("story|here", "radar:meetup_coords"), ("pvp|beach", "radar:toast"), ("story|here", "radar:meetup_coords")] {
            for (id, mode) in ids.iter().zip([first, "story|here"]) {
                let id = id.to_string();
                rt.on_net_event(&id, "A", "char:arrive", mode);
                rt.on_net_event(&id, "A", "radar:entered_world", "no_meetup");
            }
            while rx[1].try_recv().is_ok() {}
            assert_eq!(asked(&mut rx[1]), [sent], "{first}");
        }
    }

    /// The area goes out before the way there: at the edge of the old one their own game would stop them.
    #[test]
    fn an_admin_takes_the_area_along() {
        let (rt, _, players, clients) = runtime_with_clients();
        let (boss, other) = (Uuid::new_v4(), Uuid::new_v4());
        let mut rx = Vec::new();
        for id in [boss, other] {
            let (tx, r) = mpsc::unbounded_channel();
            clients.lock().unwrap().insert(id, tx);
            rx.push(r);
        }
        let put = |id: Uuid, x: f32, y: f32| {
            let st = PlayerState {
                id,
                name: "A".into(),
                pos: Vec3 { x, y, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(id, st);
        };
        let sent = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| {
            let mut all = Vec::new();
            while let Ok(buf) = rx.try_recv() {
                match rfo_shared::decode(&buf[4..]) {
                    Ok(ServerMsg::LuaEvent { event, payload }) if event.starts_with("smsm:") || event.starts_with("pvp:zone") => {
                        all.push(format!("{event} {payload}"))
                    }
                    _ => {}
                }
            }
            all
        };
        let (ida, idb) = (boss.to_string(), other.to_string());
        let role = format!("rfo.get_role = function(id) return id == '{ida}' and 'admin' or 'player' end");
        exec(&rt.lua.lock().unwrap(), &role).unwrap();
        for (id, name) in [(&ida, "Boss"), (&idb, "Omar")] {
            rt.on_player_join(id, name);
        }
        for (id, uuid, name) in [(&ida, boss, "Boss"), (&idb, other, "Omar")] {
            rt.on_net_event(id, name, "char:arrive", "pvp|beach");
            put(uuid, 1941.0, 1154.0);
        }
        rx.iter_mut().for_each(|r| drop(sent(r)));

        // Within the area nothing changes, out of it the new one comes first.
        rt.on_net_event(&ida, "Boss", "smsm:go", "1914.6|414.8|7");
        assert_eq!(sent(&mut rx[0]), ["smsm:go 1914.60|414.80|7.00"]);
        rt.on_net_event(&ida, "Boss", "smsm:go", "-1077.5|-1303.6|3.8");
        assert_eq!(sent(&mut rx[0]), ["pvp:zone -1300|-1590|-420|-470|تيكيستا", "smsm:go -1077.50|-1303.60|3.80"]);
        put(boss, -1077.0, -1303.0);
        for ms in 20..30 {
            set_clock(&rt, ms * 1_000);
            rt.on_tick(ms * 1_000);
        }
        assert!(sent(&mut rx[0]).is_empty(), "not brought back");

        // Whoever they bring gets their area as well.
        rt.on_net_event(&ida, "Boss", "smsm:bring_player", &format!("{idb}|-1077|-1303|3.8"));
        let brought = sent(&mut rx[1]);
        assert_eq!(brought.len(), 2, "{brought:?}");
        assert!(brought[0].starts_with("pvp:zone -1300|") && brought[1].starts_with("smsm:brought_by_admin -1075.20|"), "{brought:?}");
        assert!(sent(&mut rx[0]).iter().all(|e| e.starts_with("smsm:toast")), "who brings stays where they are");

        // Nobody else goes anywhere this way, and a broken order goes nowhere.
        rt.on_net_event(&idb, "Omar", "smsm:go", "1914.6|414.8|7");
        rt.on_net_event(&ida, "Boss", "smsm:go", "1914.6|here|7");
        assert!(rx.iter_mut().all(|r| sent(r).is_empty()));
        // In the story there is no area.
        rt.on_net_event(&ida, "Boss", "char:arrive", "story|here");
        sent(&mut rx[0]);
        rt.on_net_event(&ida, "Boss", "smsm:go", "1914.6|414.8|7");
        assert_eq!(sent(&mut rx[0]), ["smsm:go 1914.60|414.80|7.00"]);
    }

    #[test]
    fn every_place_lies_well_inside_its_own_area() {
        let (rt, _, _, clients) = runtime_with_clients();
        let id = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(id, tx);
        rt.on_net_event(&id.to_string(), "A", "char:query_saved", "");
        let mut events = HashMap::new();
        while let Ok(buf) = rx.try_recv() {
            if let Ok(ServerMsg::LuaEvent { event, payload }) = rfo_shared::decode(&buf[4..]) {
                events.insert(event, payload);
            }
        }
        let rows = |event: &str| -> Vec<Vec<String>> {
            let list = events[event].split(';').filter(|r| !r.is_empty());
            list.map(|r| r.split('|').map(String::from).collect()).collect()
        };
        let (places, zones) = (rows("char:places"), rows("char:zones"));
        assert_eq!((places.len(), zones.len()), (8, 8));
        for p in places {
            let z = zones.iter().find(|z| z[0] == p[0]).unwrap();
            let n = |s: &String| s.parse::<f32>().unwrap();
            let (x, y) = (n(&p[2]), n(&p[3]));
            let edge = (x - n(&z[1])).min(n(&z[3]) - x).min(y - n(&z[2])).min(n(&z[4]) - y);
            assert!(edge >= 150.0, "{}: {edge} m from the edge", p[0]);
        }
    }

    /// The weapons as the bridge hands them to the scripts, and a bridge that lends them.
    fn loadout_client() -> Lua {
        let lua = menu_client();
        let mut cats: Vec<(String, String)> = Vec::new();
        for w in rfo_shared::Catalog::load().weapons {
            let item = format!("{{ name = {:?}, hash = {} }},", w.name, w.hash);
            match cats.iter_mut().find(|(cat, _)| *cat == w.cat) {
                Some((_, items)) => items.push_str(&item),
                None => cats.push((w.cat, item)),
            }
        }
        let cats: String = cats.iter().map(|(c, items)| format!("{{ name = {c:?}, items = {{ {items} }} }},")).collect();
        exec(&lua, &format!("CATALOG = {{ weapon_cats = {{ {cats} }}, vehicle_cats = {{}} }}")).unwrap();
        let bridge = r#"
            LOADOUT, RIGHT = "الرشاش", 0x27
            lent, times, no = nil, 0, {}
            at = { valid = true, x = 20, y = 20, z = 5, health = 100, speed_kmh = 0 }
            game.state = function() return at end
            game.catalog = function() return CATALOG end
            game.loadout_refused = function() local r = no no = {} return r end
            game.set_loadout = function(picks)
                times, lent = times + 1, picks and "" or nil
                for _, p in ipairs(picks or {}) do
                    lent = lent .. string.format("%08X%s ", p.hash, p.rounds and ("x" .. p.rounds) or "")
                end
                return true
            end
            function wait(n) for _ = 1, n do frame() end end
            function arrive(mode) frame() frame() land(mode) tap(ENTER) end
        "#;
        exec(&lua, bridge).unwrap();
        lua
    }

    #[test]
    fn the_story_keeps_the_games_own_death_and_arrest() {
        let lua = menu_client();
        let code = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/game_events/client/events.lua"),
        )
        .unwrap();
        exec(&lua, &code).unwrap();
        let script = r#"
            local at, downed, sent = { valid = true, x = 9, y = 9, z = 9, health = 100, speed_kmh = 0, wanted_level = 0 }, 0, 0
            local emit = rfo.emit_server
            rfo.emit_server = function(ev, pl) if ev == "events:story_out" then sent = sent + 1 end emit(ev, pl) end
            game.state = function() return at end
            game.set_downed = function(on) if on then downed = downed + 1 end end
            game.reset_arrest = function() calls[#calls + 1] = "reset_arrest" end
            local function wait(n) for _ = 1, n do frame() end end
            wait(80) assert(_rfo_mode == nil and shows(ARRIVAL))
            at.health, at.dead = 0, true wait(10) at.health, at.dead = 100, false wait(5)
            assert(downed == 0 and sent == 1 and not called("events:player_died"), "whoever still chooses is in their story")
            sent, _rfo_mode = 0, "story" wait(80)
            at.health, at.dead = 0, true wait(10)
            assert(downed == 0 and sent == 1 and said["events:story_out"]:find("^dead|") and not called("events:player_died"))
            at.health, at.dead = 100, false wait(5)
            at.being_arrested = true wait(10) at.being_arrested = false wait(5)
            assert(downed == 0 and sent == 2 and said["events:story_out"]:find("^arrested|") and not called("reset_arrest"))
            -- PvP is ours: the countdown and the respawn on the spot
            _rfo_mode = "pvp" at.health, at.dead = 0, true frame()
            assert(downed == 1 and sent == 2 and called("events:player_died"))
        "#;
        exec(&lua, script).unwrap();

        let (rt, _, _, clients) = runtime_with_clients();
        let id = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(id, tx);
        let id = id.to_string();
        set_clock(&rt, 1_000);
        rt.on_player_join(&id, "Ali");
        rt.on_net_event(&id, "Ali", "char:arrive", "story|here");
        rt.on_net_event(&id, "Ali", "events:story_out", "dead|Fall");
        received(&mut rx);
        set_clock(&rt, 20_000);
        rt.on_tick(20_000);
        assert!(!received(&mut rx).iter().any(|e| e == "events:respawn_now" || e == "events:downed_ack"));
    }

    #[test]
    fn everyone_makes_their_own_pvp_loadout() {
        let script = r#"
            arrive("pvp") wait(5)
            assert(called("pvp:get_loadouts") and not shows(LOADOUT), "waits for the server")
            assert(lent == "" and times == 1, "their own guns are away at once")
            net["pvp:loadouts"]("") wait(30)
            assert(shows(LOADOUT) and blocked[ESC] and lent == "" and times == 1)
            for _, gun in ipairs({ "Duke 556", "Fortune & Son Moreland 850", "Duke 1922", "Shrewsbury SMS-01", "رشاشات هجومية" }) do
                assert(shows(gun), gun)
            end
            -- the next rifle, the group of the submachine guns, its first gun; no shotgun
            tap(RIGHT) assert(shows("Hillinger Heathen"))
            tap(0x45) assert(shows("رشاشات خفيفة") and shows("AdB PD-90"))
            tap(RIGHT)
            tap(DOWN) assert(shows("Girardi Verro")) tap(0x58)
            tap(DOWN) assert(shows("مسدسات")) tap(DOWN) assert(shows("Fairview FF-SR"))
            tap(ENTER)
            assert(not shows(LOADOUT) and lent == "78F78BAD 63701876 C4E9D4ED ", lent)
            local saved = said["pvp:save_loadouts"]
            assert(saved:find("^1;78F78BAD|%-|63701876|C4E9D4ED;5EA6E528"), saved)
            -- full again after a death, and only then
            wait(40) assert(times == 2)
            at.downed = true wait(3) assert(times == 2) at.downed = false frame() assert(times == 3)
            -- a weapon the game refuses is named
            no = { 0x78F78BAD } wait(20) assert(shows("AdB PD-90"))
            -- from the pause menu: the third one, then cancelled, then taken
            wait(200) tap(ESC) assert(shows("تجهيزة الأسلحة")) tap(DOWN) tap(DOWN) tap(ENTER) frame()
            assert(shows(LOADOUT) and not shows(PAUSE))
            tap(0x33) assert(shows("AdB M350"))
            tap(ESC) assert(not shows(LOADOUT) and not shows(PAUSE) and times == 3)
            _rfo_open_loadout() frame() tap(0x33) tap(ENTER)
            assert(times == 4 and lent:find("^D1882243") and said["pvp:save_loadouts"]:sub(1, 1) == "3")
            -- back to the story: handed back, and the menu row is gone
            net["char:go"]("story") frame() assert(lent == nil and times == 5)
            wait(60) assert(times == 5) tap(ESC) assert(shows(PAUSE) and not shows("تجهيزة الأسلحة")) tap(ESC)
            -- in PvP again: straight to the weapons, without the page
            net["char:go"]("pvp") wait(30) assert(not shows(LOADOUT) and lent:find("^D1882243"))
        "#;
        exec(&loadout_client(), script).unwrap();
    }

    #[test]
    fn own_guns_come_back_though_no_loadout_was_picked() {
        let script = r#"
            arrive("pvp") net["pvp:loadouts"]("") wait(30) assert(shows(LOADOUT) and lent == "" and times == 1)
            net["char:go"]("story") frame() assert(lent == nil and times == 2 and not shows(LOADOUT))
            wait(60) assert(times == 2)
            net["char:go"]("pvp") frame() assert(lent == "" and times == 3)
        "#;
        exec(&loadout_client(), script).unwrap();
    }

    #[test]
    fn pvp_offers_pistols_shotguns_machine_guns_and_snipers_only() {
        let lua = loadout_client();
        exec(&lua, r#"arrive("pvp") net["pvp:loadouts"]("") wait(30) tap(ENTER) assert(lent ~= "")"#).unwrap();
        for w in rfo_shared::Catalog::load().weapons {
            let fits = match w.cat.as_str() {
                "Assault Rifles" | "SMGs" | "Machine Guns" => 0,
                "Shotguns" => 1,
                "Pistols" | "Revolvers" => 2,
                "Sniper Rifles" => 3,
                _ => 9,
            };
            for slot in 0..4 {
                let mut set = ["-".to_string(), "-".into(), "-".into(), "-".into()];
                set[slot] = format!("{:08X}", w.hash);
                let set = set.join("|");
                let script = format!(
                    r#"net["pvp:loadouts"]("1;{set};-|-|-|-;-|-|-|-") _rfo_open_loadout() frame() tap(ENTER)
                    assert((lent ~= "") == {}, lent)"#,
                    slot == fits
                );
                exec(&lua, &script).unwrap_or_else(|e| panic!("{} in slot {slot}: {e}", w.name));
            }
        }
    }

    #[test]
    fn the_loadout_page_works_with_the_mouse_and_only_in_pvp() {
        let script = r#"
            net["pvp:loadouts"]("2;298D4E30|-|-|-;00000001|F238661C|C24E18BF|-;-|-|-|-")
            arrive("story") wait(60) assert(not shows(LOADOUT) and times == 0)
            net["char:go"]("pvp") wait(30)
            -- a weapon that is not on offer is an empty slot
            assert(shows(LOADOUT) and shows("بدون") and shows("Fortune & Son Moreland 850"))
            click(0.24, 0.144) assert(shows("Duke 556"), "the first tab is on the right")
            click(0.2, 0.438)                         -- second gun of the list
            click(0.2, 0.234)                         -- second slot
            click(0.2, 0.402)                         -- its first gun
            click(0.21, 0.701)                        -- save
            assert(not shows(LOADOUT) and lent == "298D4E30 73C0E6BD ", lent)
            -- nobody is left with nothing after Esc on the first visit
            at.dead = true frame() at.dead = false frame() assert(times == 3)
            -- a bridge from before the loadouts
            game.set_loadout = false net["char:go"]("story") frame() net["char:go"]("pvp") wait(40)
            assert(not shows(LOADOUT)) tap(ESC) assert(shows(PAUSE) and not shows("تجهيزة الأسلحة"))
        "#;
        exec(&loadout_client(), script).unwrap();
    }

    #[test]
    fn loadouts_are_kept_per_player_and_checked() {
        let (rt, kv, _, clients) = runtime_with_clients();
        let id = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        clients.lock().unwrap().insert(id, tx);
        let id = id.to_string();
        rt.on_player_join(&id, "Ali");
        let saved = |kv: &SyncKvStore| kv.lock().unwrap().get("pvp:loadouts:Ali").cloned().unwrap_or_default();
        let good = "2;298D4E30|-|63701876|-;-|-|-|C4E9D4ED;-|F238661C|-|-";
        for bad in ["", "junk", "4;-|-|-|-;-|-|-|-;-|-|-|-", "1;-|-|-|-;-|-|-|-", "1;-|-|-;-|-|-|-;-|-|-|-",
            "1;-|-|-|-;-|-|-|-;-|-|-|-;-|-|-|-", "1;xyz|-|-|-;-|-|-|-;-|-|-|-", "1;298D4E300|-|-|-;-|-|-|-;-|-|-|-"]
        {
            rt.on_net_event(&id, "Ali", "pvp:save_loadouts", bad);
            assert_eq!(saved(&kv), "", "{bad}");
        }
        rt.on_net_event(&id, "Ali", "pvp:save_loadouts", good);
        assert_eq!(saved(&kv), good);
        received(&mut rx);
        rt.on_net_event(&id, "Ali", "pvp:get_loadouts", "");
        assert_eq!(received(&mut rx), ["pvp:loadouts"]);
    }

    #[test]
    fn the_edge_of_the_area_shows_when_close() {
        let script = r#"
            local at, fence, people, lines = { valid = true, x = 20, y = 20, z = 5, health = 100, speed_kmh = 0 }, nil, nil, 0
            game.state = function() return at end
            game.set_fence = function(...) fence = { ... } end
            game.empty_world = function(on) people = not on end
            game.on_screen = function(p)
                local out = {}
                for i = 1, #p / 3 do out[i] = i % 7 == 0 and false or { 0.5, 0.9 - 0.1 * (i % 2 == 0 and 1 or 0) } end
                return out
            end
            enter()
            assert(people == true, "the story keeps its people")
            EDGE = "هنا تنتهي"
            net["pvp:zone"]("-100|-100|100|100|Beach")
            assert(fence[1] == -100 and fence[4] == 100)
            net["char:go"]("pvp") assert(people == false)
            local draw = ui.draw_rect
            ui.draw_rect = function() lines = lines + 1 end
            ui.draw_gradient = function(x, _, w) assert(x >= 0 and w >= 0 and x + w <= 1.0001) lines = lines + 1 end
            local function drawn() lines = 0 frame() return lines end
            for _ = 1, 400 do frame() end
            local quiet = drawn()
            at.x = 70 local wall = drawn() assert(wall > quiet and not shows(EDGE), quiet .. " " .. wall)
            at.x, at.y = 95, 95 local corner = drawn() assert(corner > wall and shows(EDGE) and shows("Beach"))
            at.x = 101 frame() assert(shows("خارج منطقة"))
            at.x, at.y, at.speed_kmh = 40, 0, 200 assert(drawn() > quiet, "seen from further away at speed")
            net["pvp:back"]("1|2|3") assert(moves[#moves] == "1.0 2.0 3.0")
            at.downed = true net["pvp:back"]("4|5|6") assert(moves[#moves] == "1.0 2.0 3.0", "the respawn does it")
            at.downed = false
            net["pvp:zone"]("") net["char:go"]("story")
            assert(#fence == 0 and people == true)
            at.x = 99 frame() assert(not shows(EDGE))
            net["pvp:back"]("7|8|9") assert(moves[#moves] == "1.0 2.0 3.0", "an order that came too late")
            -- a bridge from before the fence
            game.set_fence, game.empty_world, game.on_screen = false, false, false
            net["pvp:zone"]("-100|-100|100|100|Beach") net["char:go"]("pvp") frame() assert(shows(EDGE))
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn pvp_players_neither_lead_the_story_nor_receive_it() {
        let (rt, kv, _) = runtime();
        arrive(&rt, "p", "Fighter", "pvp");
        rt.on_net_event("p", "Fighter", "coop:client_ready", "");
        sync(&rt, 1_000, "p", "0xF1");
        assert_eq!(kv.lock().unwrap().get("coop:active_nodes").cloned(), None);
        arrive(&rt, "a", "Host", "story");
        sync(&rt, 2_000, "a", "0xA1");
        assert_eq!(kv.lock().unwrap().get("coop:active_nodes").map(String::as_str), Some("0xA1"));
        // The leader goes to fight: their story stays where it was, the next story player takes over.
        arrive(&rt, "b", "Guest", "story");
        rt.on_net_event("a", "Host", "char:arrive", "pvp|here");
        sync(&rt, 3_000, "a", "0xA2");
        assert_eq!(kv.lock().unwrap().get("coop:active_nodes").map(String::as_str), Some("0xA1"));
        rt.on_net_event("b", "Guest", "coop:mission_reward", "100|0");
        let kv = kv.lock().unwrap();
        assert_eq!(kv.get("econ:cash:Guest").map(String::as_str), Some("100"));
        assert_eq!(kv.get("econ:cash:Fighter").cloned(), None, "no story pay in PvP");
    }

    #[test]
    fn a_leader_who_was_away_leads_again() {
        let (rt, kv, _) = runtime();
        // Whose list the server takes over tells who leads.
        let leader = |at_ms: u64| {
            for id in ["s", "a", "b"] {
                sync(&rt, at_ms, id, &format!("0x{id}1").replace('s', "c"));
            }
            kv.lock().unwrap().get("coop:active_nodes").cloned().unwrap_or_default()
        };
        let goes = |id: &str, mode: &str| rt.on_net_event(id, id, "char:arrive", &format!("{mode}|here"));
        arrive(&rt, "s", "s", "story");
        assert_eq!(leader(1_000), "0xc1");
        rt.on_player_leave("s", "s");
        arrive(&rt, "a", "a", "story");
        arrive(&rt, "b", "b", "story");
        assert_eq!(leader(2_000), "0xa1");

        goes("a", "pvp");
        assert_eq!(leader(3_000), "0xb1", "somebody stands in");
        goes("a", "story");
        assert_eq!(leader(4_000), "0xa1");
        goes("a", "pvp");
        goes("b", "pvp");
        goes("b", "story");
        assert_eq!(leader(5_000), "0xb1");
        rt.on_net_event("b", "b", "coop:client_ready", "");
        goes("a", "story");
        assert_eq!(leader(6_000), "0xa1", "whoever is back first keeps nothing");
        rt.on_player_leave("a", "a");
        assert_eq!(leader(7_000), "0xb1");
        arrive(&rt, "a", "A", "story");
        assert_eq!(leader(8_000), "0xa1", "a lost connection, and a name in other letters");

        // The one who is saved comes before both, and nobody who stood in was saved instead.
        assert_eq!(kv.lock().unwrap().get("coop:host_name").map(String::as_str), Some("s"));
        arrive(&rt, "s", "s", "story");
        assert_eq!(leader(9_000), "0xc1");
    }

    #[test]
    fn a_location_is_shared_with_the_same_mode_and_moves_nobody() {
        let (rt, _, players, clients) = runtime_with_clients();
        let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
        let mut rx = Vec::new();
        set_clock(&rt, 10_000);
        for (id, mode) in ids.iter().zip(["story", "story", "pvp", ""]) {
            let (tx, r) = mpsc::unbounded_channel();
            clients.lock().unwrap().insert(*id, tx);
            rx.push(r);
            let st = PlayerState {
                id: *id,
                name: "Ali".into(),
                pos: Vec3 { x: 100.5, y: -20.0, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(*id, st);
            rt.on_player_join(&id.to_string(), "Ali");
            if !mode.is_empty() {
                rt.on_net_event(&id.to_string(), "Ali", "char:arrive", &format!("{mode}|here"));
            }
        }
        let mut got = |at_ms: u64, from: usize| {
            let phone = |rx: &mut mpsc::UnboundedReceiver<Vec<u8>>| {
                let mut all = Vec::new();
                while let Ok(buf) = rx.try_recv() {
                    if let Ok(ServerMsg::LuaEvent { event, payload }) = rfo_shared::decode(&buf[4..]) {
                        assert!(event != "radar:meetup_coords");
                        if event.starts_with("phone:") {
                            all.push(format!("{event} {payload}"));
                        }
                    }
                }
                all.join(",")
            };
            rx.iter_mut().for_each(|r| drop(phone(r)));
            set_clock(&rt, at_ms);
            rt.on_net_event(&ids[from].to_string(), "Ali", "phone:share_spot", "9|9|9|fake");
            rx.iter_mut().map(phone).collect::<Vec<_>>()
        };
        let spot = format!("phone:spot {}|100.50|-20.00|5.00|Ali", ids[0]);
        assert_eq!(got(20_000, 0), ["phone:spot_sent 1", spot.as_str(), "", ""]);
        assert_eq!(got(21_000, 0), ["phone:spot_sent wait", "", "", ""]);
        assert_eq!(got(25_100, 0), ["phone:spot_sent 1", spot.as_str(), "", ""]);
        assert_eq!(got(25_200, 2), ["", "", "phone:spot_sent 0", ""], "alone in PvP");
        assert_eq!(got(25_300, 3), ["", "", "", "phone:spot_sent 0"], "still choosing");
        players.lock().unwrap().get_mut(&ids[0]).unwrap().pos = Vec3 { x: 0.0, y: 0.0, z: 0.0 };
        assert_eq!(got(40_000, 0), ["phone:spot_sent 0", "", "", ""], "not in the world yet");
    }

    #[test]
    fn friends_who_choose_each_other_meet() {
        let (rt, _, players, clients) = runtime_with_clients();
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let put = |id: Uuid, x: f32| {
            let st = PlayerState {
                id,
                name: "A".into(),
                pos: Vec3 { x, y: 0.0, z: 5.0 },
                heading: 0.0,
                health: 100.0,
                in_vehicle: false,
                aiming: false,
                last_tick: 0,
                last_input_seq: 0,
                ext: Default::default(),
            };
            players.lock().unwrap().insert(id, st);
        };
        let mut rx = Vec::new();
        for id in [a, b] {
            let (tx, r) = mpsc::unbounded_channel();
            clients.lock().unwrap().insert(id, tx);
            rx.push(r);
        }
        put(a, 1000.0);
        put(b, 3000.0);
        let (ida, idb) = (a.to_string(), b.to_string());
        let mut lands = |at_ms: u64, me: usize, friend: &str| {
            set_clock(&rt, at_ms);
            rt.on_tick(at_ms);
            rt.on_net_event([&ida, &idb][me], "A", "char:arrive", &format!("story|friend:{friend}"));
            let mut x = None;
            while let Ok(buf) = rx[me].try_recv() {
                if let Ok(ServerMsg::LuaEvent { event, payload }) = rfo_shared::decode(&buf[4..]) {
                    if event == "char:go" {
                        x = payload.split('|').nth(1).and_then(|v| v.parse::<f32>().ok());
                    }
                }
            }
            x
        };
        // B has not chosen a mode yet; A is still on the way down when B follows.
        assert!((lands(1_000, 0, &idb).unwrap() - 3000.0).abs() < 10.0);
        assert!((lands(1_500, 1, &ida).unwrap() - 3000.0).abs() < 10.0, "they would change places");
        // Once A stands there, and later wherever A walks, the live position counts again.
        put(a, 3002.0);
        lands(3_000, 1, &ida);
        put(a, 4000.0);
        assert!((lands(4_000, 1, &ida).unwrap() - 4000.0).abs() < 10.0);
        // Someone whose game never went there is looked for where they are after a while.
        lands(20_000, 0, &idb);
        put(a, 7000.0);
        assert!((lands(33_000, 1, &ida).unwrap() - 7000.0).abs() < 10.0);
        assert_eq!(lands(34_000, 1, &Uuid::new_v4().to_string()), None);
    }

    #[test]
    fn mission_rewards_need_host_and_are_capped() {
        let (rt, kv, _) = runtime();
        let total = || kv.lock().unwrap().get("coop:total_earned").cloned();
        arrive(&rt, "a", "Host", "story");
        arrive(&rt, "b", "Guest", "story");

        rt.on_net_event("b", "Guest", "coop:mission_reward", "1000|0");
        assert_eq!(total(), None, "guest must be ignored");

        rt.on_net_event("a", "Host", "coop:mission_reward", "999999999|0");
        assert_eq!(total().as_deref(), Some("500000"), "per-payout cap");

        for _ in 0..20 {
            rt.on_net_event("a", "Host", "coop:mission_reward", "100|0");
        }
        assert_eq!(total().as_deref(), Some("500300"), "4 payouts per minute");
    }

    #[test]
    fn a_page_is_packed_with_its_files_but_never_with_scripts() {
        let dir = std::env::temp_dir().join(format!("rfo-ui-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("ui/img")).unwrap();
        std::fs::create_dir_all(dir.join("server")).unwrap();
        for (p, b) in [
            ("ui/index.html", b"<b>x</b>".as_slice()),
            ("ui/img/a.png", b"\x89PNG\xff"),
            ("server/main.lua", b"secret"),
            ("resource.toml", b""),
        ] {
            std::fs::write(dir.join(p), b).unwrap();
        }
        let paths = |pat: &[&str]| {
            let pat: Vec<String> = pat.iter().map(|s| s.to_string()).collect();
            package_ui(&dir, "menu", "ui/index.html", &pat)
                .map(|u| u.files.into_iter().map(|f| f.path).collect::<Vec<_>>())
        };
        assert_eq!(paths(&[]).unwrap(), ["ui/index.html"]);
        assert_eq!(paths(&["ui/*"]).unwrap(), ["ui/index.html"]);
        assert_eq!(paths(&["**"]).unwrap(), ["ui/img/a.png", "ui/index.html"]);
        assert!(paths(&["../other/*"]).is_err() && paths(&["ui/none.css"]).is_err());
        assert!(package_ui(&dir, "Menu", "ui/index.html", &[]).is_err());
        assert!(package_ui(&dir, "menu", "ui/none.html", &[]).is_err());

        let page = package_ui(&dir, "menu", "ui/index.html", &["ui/**".into()]).unwrap();
        assert!(matches!(&page.files[0].data, UiData::Base64(_)) && matches!(&page.files[1].data, UiData::Text(_)));
        let big = UiFile { path: "x".into(), data: UiData::Text("x".repeat(MAX_CLIENT_BUNDLE_BYTES)) };
        let fat = UiPage { resource: "fat".into(), entry: "x".into(), files: vec![big] };
        let fitted = ClientBundle { scripts: vec![], ui: vec![page, fat] }.fit();
        assert_eq!(fitted.ui.len(), 1, "an oversized page must not cost players the connection");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

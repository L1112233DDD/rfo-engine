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
    pub fn on_admin_revive(&self, id: &str) {
        self.call_hook_list("_rfo_revive_hooks", id);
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
                ) {
                    if let Ok(mut tg) = tp_grace_emit.lock() {
                        tg.insert(id, now_ms().saturating_add(8000));
                    }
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

    let tx_emit_all = tx.clone();
    rfo.set(
        "emit_all_clients",
        lua.create_function(move |_, (event, payload): (String, String)| {
            if let Ok(buf) = encode(&ServerMsg::LuaEvent { event, payload }) {
                let _ = tx_emit_all.send(buf);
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

    fn exec(lua: &Lua, code: &str) -> mlua::Result<()> {
        arm(CALL_BUDGET);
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

    /// Lua events sent to one client since the last call.
    fn received(rx: &mut mpsc::UnboundedReceiver<Vec<u8>>) -> Vec<String> {
        let mut events = Vec::new();
        while let Ok(buf) = rx.try_recv() {
            if let Ok(ServerMsg::LuaEvent { event, .. }) = rfo_shared::decode(&buf[4..]) {
                events.push(event);
            }
        }
        events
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

        rt.on_admin_revive(&id);
        assert_eq!(received(&mut rx[0]), ["events:clear_downed_ui"]);
        rt.on_tick(20_000);
        assert!(received(&mut rx[0]).is_empty(), "timer must not fire after the revive");
        assert!(received(&mut rx[1]).contains(&"events:respawn_now".to_string()), "others keep their timer");

        // A second death starts a new timer, and a revive of a standing player does nothing.
        rt.on_admin_revive(&other);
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
        rt.on_player_join("a", "a");
        for t in 0..5 {
            sync(&rt, t * 10_000, "a", "0xAAAA0001,0xAAAA0002");
        }
        rt.on_player_join("b", "b");
        rt.on_player_leave("a", "a");
        for t in 5..20 {
            sync(&rt, t * 10_000, "b", "0xBBBB0001");
        }
        assert_eq!(completed(&kv), None);
    }

    #[test]
    fn node_completes_only_after_a_lasting_absence() {
        let (rt, kv, _) = runtime();
        rt.on_player_join("a", "a");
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
        rt.on_player_join("a", "Host");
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
                { c = {}, size = {}, pad = 0, radar_bottom = 0, clip = function(s) return s end }, { __index = function() return noop end })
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
        exec(&lua, r#"net["coop:state"]("1|Host||||||||0|0|0|0")"#).unwrap();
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
            rfo = {
                side = "client",
                now_ms = function() return clock end,
                is_connected = function() return true end,
                get_role = function() return role end,
                get_ping = function() return 40 end,
                get_peers = function() return { { name = "Friend", ping_ms = 30, x = 1, y = 1, z = 1 } } end,
                log = noop,
                on_net = function(ev, f) net[ev] = f end,
                on_tick = function(f) ticks[#ticks + 1] = f end,
                emit_server = function(ev, pl) calls[#calls + 1] = ev end,
                leave_game = function() calls[#calls + 1] = "leave" end,
            }
            ui = setmetatable({ draw_text = function(s) texts[#texts + 1] = s end }, { __index = function() return noop end })
            input = {
                is_focused = function() return true end,
                is_key_down = function(vk) return held[vk] == true end,
                block_key = function(vk) blocked[vk] = true end,
                open_game_menu = function() calls[#calls + 1] = "game_menu" return true end,
            }
            valid = true
            game = setmetatable({
                state = function() return { valid = valid, x = 9, y = 9, z = 9, health = 100 } end,
                catalog = function() return { weapon_cats = {}, vehicle_cats = {} } end,
                set_player_model = function() return true end,
                get_player_model = function() return "" end,
            }, { __index = function() return noop end })
            money = stub
            function frame(...)
                clock, held, blocked, texts = clock + 33, {}, {}, {}
                for _, vk in ipairs({ ... }) do held[vk] = true end
                for _, f in ipairs(ticks) do f() end
            end
            function tap(vk) frame(vk) frame() end
            function shows(what)
                for _, s in ipairs(texts) do if s:find(what, 1, true) then return true end end
                return false
            end
            function called(what)
                for _, c in ipairs(calls) do if c == what then return true end end
                return false
            end
            ESC, UP, DOWN, ENTER, F8, F9 = 0x1B, 0x26, 0x28, 0x0D, 0x77, 0x78
            PAUSE, SELECTOR = "قائمة الإيقاف", "الشخصية"
            "#,
        )
        .unwrap();
        for script in ["00_ui_kit/client/kit", "char_select/client/select", "pause_menu/client/pause", "smsm_admin/client/menu"] {
            let path = format!("{}/../resources/{script}.lua", env!("CARGO_MANIFEST_DIR"));
            exec(&lua, &fs::read_to_string(path).unwrap()).unwrap();
        }
        lua
    }

    #[test]
    fn esc_opens_the_smsm_menu_and_never_reaches_the_game() {
        let script = r#"
            frame()                                   -- the selector opens by itself on entering the world
            assert(blocked[ESC] and not shows(PAUSE))
            frame() tap(ESC)
            assert(blocked[ESC] and not shows(PAUSE), "Esc under the selector must do nothing")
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
            frame() frame() tap(ENTER) frame()
            local function open() frame() tap(ESC) assert(shows(PAUSE)) end
            -- the game's own menu: Esc is handed over, and its echo does not reopen ours
            open() tap(DOWN) tap(DOWN) tap(ENTER)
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
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn esc_closes_the_admin_menu_without_opening_the_pause_menu() {
        let script = r#"
            role = "admin"
            frame() frame() tap(ENTER) frame()
            tap(F8) frame()
            assert(shows("قائمة الإدارة"))
            frame(ESC) frame(ESC) frame(ESC) frame() frame()
            assert(not shows("قائمة الإدارة") and not shows(PAUSE))
            tap(ESC) assert(shows(PAUSE) and shows("قائمة الإدارة"))
            tap(DOWN) tap(DOWN) tap(ENTER) assert(called("smsm:check_access"))
        "#;
        exec(&menu_client(), script).unwrap();
    }

    #[test]
    fn all_server_resources_load_in_the_sandbox() {
        let (rt, _, _) = runtime();
        let loaded = rt.script_names();
        let server = loaded.iter().filter(|l| l.contains("[server:")).count();
        assert_eq!(server, 7, "{loaded:?}");
    }

    #[test]
    fn mission_rewards_need_host_and_are_capped() {
        let (rt, kv, _) = runtime();
        let total = || kv.lock().unwrap().get("coop:total_earned").cloned();
        rt.on_player_join("a", "Host");
        rt.on_player_join("b", "Guest");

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

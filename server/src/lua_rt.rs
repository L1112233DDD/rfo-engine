use mlua::{ffi, Function, Lua, LuaOptions, StdLib, Table};
use rfo_shared::{encode, now_ms, ClientScript, PlayerState, ServerMsg};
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
}

pub type DirectSenderMap = Arc<StdMutex<HashMap<Uuid, mpsc::UnboundedSender<Vec<u8>>>>>;
pub type SyncRoleMap = Arc<StdMutex<HashMap<Uuid, String>>>;
pub type SyncPlayerMap = Arc<StdMutex<HashMap<Uuid, PlayerState>>>;
pub type SyncLogQueue = Arc<StdMutex<VecDeque<String>>>;
pub type SyncKvStore = Arc<StdMutex<HashMap<String, String>>>;
pub type SyncKvDirty = Arc<StdMutex<HashMap<String, String>>>;
pub type SyncTeleportGrace = Arc<StdMutex<HashMap<Uuid, u64>>>;

#[derive(Clone)]
pub struct LuaRuntime {
    lua: Arc<StdMutex<Lua>>,
    scripts: Arc<StdMutex<Vec<String>>>,
    client_bundle: Arc<StdMutex<Vec<ClientScript>>>,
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
        kv_dirty: SyncKvDirty,
        teleport_grace: SyncTeleportGrace,
        player_count: Arc<AtomicUsize>,
    ) -> Self {
        let rt = Self {
            // Replaced by `reload` below.
            lua: Arc::new(StdMutex::new(sandboxed_lua().expect("cannot create Lua state"))),
            scripts: Arc::new(StdMutex::new(Vec::new())),
            client_bundle: Arc::new(StdMutex::new(Vec::new())),
        };
        rt.reload(
            dir,
            tx,
            direct_txs,
            roles,
            players,
            event_logs,
            kv_store,
            kv_dirty,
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
        kv_dirty: SyncKvDirty,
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
        let mut client_scripts = Vec::new();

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
            kv_dirty,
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
                                    client_scripts.push(ClientScript {
                                        resource: res_name.clone(),
                                        name: rel.clone(),
                                        code,
                                    });
                                }
                                Err(e) => warn!("Missing client script {}: {e}", cp.display()),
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

        if let Ok(mut g) = self.lua.lock() {
            *g = lua;
        }
        if let Ok(mut s) = self.scripts.lock() {
            *s = loaded_labels.clone();
        }
        if let Ok(mut cb) = self.client_bundle.lock() {
            *cb = client_scripts.clone();
        }

        // Re-hydrate online player tables (`pstate`, `world_players`, `online_names`) across hot-reloads!
        for (pid, pname) in online_snapshot {
            self.on_player_join(&pid, &pname);
        }

        // Broadcast updated client scripts to any already-connected clients (live hot-reload!)
        if let Ok(buf) = encode(&ServerMsg::ClientResources { scripts: client_scripts }) {
            let _ = tx.send(buf);
        }

        loaded_labels
    }

    pub fn script_names(&self) -> Vec<String> {
        self.scripts.lock().map(|s| s.clone()).unwrap_or_default()
    }

    pub fn client_scripts(&self) -> Vec<ClientScript> {
        self.client_bundle.lock().map(|c| c.clone()).unwrap_or_default()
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
    kv_dirty: SyncKvDirty,
    teleport_grace: SyncTeleportGrace,
    player_count: Arc<AtomicUsize>,
) -> mlua::Result<()> {
    let globals = lua.globals();
    globals.set("_rfo_net_handlers", lua.create_table()?)?;
    globals.set("_rfo_join_hooks", lua.create_table()?)?;
    globals.set("_rfo_leave_hooks", lua.create_table()?)?;
    globals.set("_rfo_chat_hooks", lua.create_table()?)?;
    globals.set("_rfo_tick_hooks", lua.create_table()?)?;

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
                m.insert(k.clone(), val.clone());
            }
            if let Ok(mut d) = kv_dirty.lock() {
                d.insert(k, val);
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
        let (tx, _rx) = broadcast::channel(64);
        let kv: SyncKvStore = Default::default();
        let players: SyncPlayerMap = Default::default();
        let rt = LuaRuntime::load_from_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources"),
            tx,
            Default::default(),
            Default::default(),
            players.clone(),
            Default::default(),
            kv.clone(),
            Default::default(),
            Default::default(),
            Default::default(),
        );
        (rt, kv, players)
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
}

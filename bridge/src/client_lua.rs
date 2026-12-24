use mlua::{ffi, Function, Lua, LuaOptions, StdLib, Table, Value};
use rfo_shared::{now_ms, Catalog, ClientScript};
use std::cell::Cell;

const MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const HOOK_STEP: i32 = 1000;
/// Hook firings allowed per chunk load, event handler or tick hook (x `HOOK_STEP` instructions).
const BUDGET_STEPS: u32 = 5000;

thread_local! {
    static STEPS: Cell<u32> = const { Cell::new(0) };
}

/// Raw hook so that coroutines, which inherit it from their creator, are limited too.
unsafe extern "C-unwind" fn budget_hook(state: *mut ffi::lua_State, _ar: *mut ffi::lua_Debug) {
    let used = STEPS.with(|s| {
        s.set(s.get().saturating_add(1));
        s.get()
    });
    if used > BUDGET_STEPS {
        // From here every instruction fails, so a pcall loop cannot swallow the limit.
        ffi::lua_sethook(state, Some(budget_hook), ffi::LUA_MASKCOUNT, 1);
        ffi::lua_pushstring(state, c"instruction limit exceeded".as_ptr());
        ffi::lua_error(state);
    } else if ffi::lua_gethookcount(state) != HOOK_STEP {
        ffi::lua_sethook(state, Some(budget_hook), ffi::LUA_MASKCOUNT, HOOK_STEP);
    }
}

/// Starts a fresh instruction budget on the main thread.
fn arm_budget(lua: &Lua) {
    STEPS.with(|s| s.set(0));
    let armed: mlua::Result<()> = unsafe {
        lua.exec_raw((), |state| {
            ffi::lua_sethook(state, Some(budget_hook), ffi::LUA_MASKCOUNT, HOOK_STEP)
        })
    };
    if let Err(e) = armed {
        crate::log_line(&format!("[Client Lua] instruction limit not armed: {e}"));
    }
}

/// Server-supplied code gets no file, OS, module or loader access.
fn sandboxed_lua() -> mlua::Result<Lua> {
    let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::COROUTINE | StdLib::UTF8;
    let lua = Lua::new_with(libs, LuaOptions::default())?;
    for name in ["load", "loadstring", "loadfile", "dofile", "require"] {
        lua.globals().set(name, Value::Nil)?;
    }
    lua.set_memory_limit(MEMORY_LIMIT_BYTES)?;
    Ok(lua)
}

fn new_client_state() -> mlua::Result<Lua> {
    let lua = sandboxed_lua()?;
    register_client_api(&lua)?;
    Ok(lua)
}

pub struct ClientLuaVm {
    /// `None` when the sandbox could not be built; no script runs then.
    lua: Option<Lua>,
    loaded_count: usize,
}

fn value_to_u64(v: Value) -> mlua::Result<u64> {
    match v {
        Value::Integer(i) => Ok(i as u64),
        Value::Number(n) => Ok(n as u64),
        Value::String(s) => {
            let txt = s.to_str()?;
            let trimmed = txt.trim();
            if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).map_err(mlua::Error::external)
            } else {
                trimmed.parse::<u64>().map_err(mlua::Error::external)
            }
        }
        other => Err(mlua::Error::FromLuaConversionError {
            from: other.type_name(),
            to: "u64".to_string(),
            message: Some("expected integer or hex string hash".to_string()),
        }),
    }
}

impl ClientLuaVm {
    pub fn new() -> Self {
        let lua = new_client_state()
            .map_err(|e| crate::log_line(&format!("[Client Lua] disabled, init error: {e}")))
            .ok();
        Self {
            lua,
            loaded_count: 0,
        }
    }

    pub fn reload_scripts(&mut self, scripts: &[ClientScript]) {
        let lua = match new_client_state() {
            Ok(l) => l,
            Err(e) => {
                crate::log_line(&format!("[Client Lua] disabled, reload init error: {e}"));
                self.lua = None;
                self.loaded_count = 0;
                return;
            }
        };
        #[cfg(not(test))]
        crate::vicehook::clear_script_blips();
        let mut ok_count = 0usize;
        for sc in scripts {
            let chunk_name = format!("{}/client:{}", sc.resource, sc.name);
            arm_budget(&lua);
            crate::watch::label(format_args!("{chunk_name}"));
            let chunk = lua.load(&sc.code).set_name(&chunk_name);
            match crate::vicehook::timed("lua_chunk", || chunk.exec()) {
                Ok(()) => {
                    ok_count += 1;
                    crate::log_line(&format!("[Client Lua] Loaded {chunk_name}"));
                }
                Err(e) => {
                    crate::log_line(&format!("[Client Lua] Error in {chunk_name}: {e}"));
                }
            }
        }
        self.lua = Some(lua);
        self.loaded_count = ok_count;
    }

    pub fn dispatch_net_event(&self, event: &str, payload: &str) {
        let Some(lua) = self.lua.as_ref() else { return };
        let Ok(handlers) = lua.globals().get::<Table>("_rfo_net_handlers") else {
            return;
        };
        let Ok(list) = handlers.get::<Table>(event) else {
            return;
        };
        for pair in list.sequence_values::<Function>() {
            if let Ok(func) = pair {
                arm_budget(lua);
                crate::watch::label(format_args!("event {event}"));
                if let Err(e) = crate::vicehook::timed("lua_event", || func.call::<()>(payload)) {
                    crate::log_line(&format!("[Client Lua] net event '{event}' error: {e}"));
                }
            }
        }
    }

    pub fn tick(&self) {
        if self.loaded_count == 0 {
            return;
        }
        let Some(lua) = self.lua.as_ref() else { return };
        let Ok(hooks) = lua.globals().get::<Table>("_rfo_tick_hooks") else {
            return;
        };
        for pair in hooks.sequence_values::<Function>() {
            if let Ok(func) = pair {
                arm_budget(lua);
                let info = func.info();
                crate::watch::label(format_args!(
                    "{}:{}",
                    info.source.as_deref().unwrap_or("?"),
                    info.line_defined.unwrap_or(0)
                ));
                if let Err(e) = crate::vicehook::timed("lua_hook", || func.call::<()>(())) {
                    crate::log_line(&format!("[Client Lua] tick error: {e}"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(lua: &Lua, code: &str) -> mlua::Result<()> {
        arm_budget(lua);
        lua.load(code).exec()
    }

    #[test]
    fn dangerous_globals_are_absent() {
        let lua = new_client_state().unwrap();
        run(&lua, "assert(not (os or io or package or require or debug or load or loadfile or dofile))").unwrap();
        run(&lua, "assert(table and string and math and coroutine and utf8 and pcall)").unwrap();
    }

    #[test]
    fn runaway_code_is_stopped() {
        let lua = sandboxed_lua().unwrap();
        for code in [
            "while true do end",
            "while true do pcall(function() while true do end end) end",
            "local c = coroutine.wrap(function() while true do end end) c()",
        ] {
            let err = run(&lua, code).unwrap_err().to_string();
            assert!(err.contains("instruction limit"), "{code}: {err}");
        }
        run(&lua, "local s = 0 for i = 1, 100000 do s = s + i end").unwrap();
    }

    #[test]
    fn memory_is_capped() {
        let lua = sandboxed_lua().unwrap();
        assert!(run(&lua, "local s = string.rep('x', 256 * 1024 * 1024)").is_err());
    }
}

fn register_client_api(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    globals.set("_rfo_net_handlers", lua.create_table()?)?;
    globals.set("_rfo_tick_hooks", lua.create_table()?)?;

    // 1. rfo.* (Client core & server networking — NO server DB or server secrets!)
    let rfo = lua.create_table()?;
    rfo.set("side", "client")?;
    rfo.set("now_ms", lua.create_function(|_, ()| Ok(now_ms() as i64))?)?;
    rfo.set(
        "log",
        lua.create_function(|_, msg: String| {
            crate::log_line(&format!("[Client Lua] {msg}"));
            Ok(())
        })?,
    )?;
    rfo.set(
        "leave_game",
        lua.create_function(|_, ()| {
            crate::screen::leave_game();
            Ok(())
        })?,
    )?;
    rfo.set(
        "get_role",
        lua.create_function(|_, ()| Ok(crate::current_role()))?,
    )?;
    rfo.set(
        "is_connected",
        lua.create_function(|_, ()| Ok(crate::is_net_connected()))?,
    )?;
    rfo.set(
        "get_ping",
        lua.create_function(|_, ()| Ok(crate::current_ping_ms()))?,
    )?;
    rfo.set(
        "get_peers",
        lua.create_function(|lua, ()| {
            let peers = crate::current_remote_peers();
            let tbl = lua.create_table()?;
            for (i, p) in peers.into_iter().enumerate() {
                let pt = lua.create_table()?;
                pt.set("id", p.id.to_string())?;
                pt.set("name", p.name)?;
                pt.set("x", p.pos.x)?;
                pt.set("y", p.pos.y)?;
                pt.set("z", p.pos.z)?;
                pt.set("heading", p.heading)?;
                pt.set("health", p.health)?;
                pt.set("in_vehicle", p.in_vehicle)?;
                pt.set("ping_ms", p.ext.ping_ms)?;
                pt.set("model_hash", format!("0x{:016X}", p.ext.model_hash))?;
                tbl.raw_set(i + 1, pt)?;
            }
            Ok(tbl)
        })?,
    )?;
    rfo.set(
        "emit_server",
        lua.create_function(|_, (event, payload): (String, Option<String>)| {
            crate::queue_outbound_lua_event(event, payload.unwrap_or_default());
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
    globals.set("rfo", rfo)?;

    // 2. ui.* (Immediate-mode ViceHook overlay on script fiber — zero flicker)
    let ui = lua.create_table()?;
    ui.set(
        "draw_rect",
        lua.create_function(|_, (x, y, w, h, rgba): (f32, f32, f32, f32, i64)| {
            crate::vicehook::lua_draw_rect(x, y, w, h, rgba as u32);
            Ok(())
        })?,
    )?;
    ui.set(
        "draw_blur",
        lua.create_function(|_, (x, y, w, h, amount, tint_rgba): (f32, f32, f32, f32, f32, i64)| {
            crate::vicehook::lua_draw_blur(x, y, w, h, amount, tint_rgba as u32);
            Ok(())
        })?,
    )?;
    ui.set(
        "set_grayscale",
        lua.create_function(|_, enabled: bool| {
            crate::vicehook::lua_set_grayscale_fx(enabled);
            Ok(())
        })?,
    )?;
    ui.set(
        "draw_text",
        lua.create_function(
            |_, (text, x, y, scale, rgba, align): (String, f32, f32, f32, i64, Option<i32>)| {
                crate::vicehook::lua_draw_text(&text, x, y, scale, rgba as u32, align.unwrap_or(0));
                Ok(())
            },
        )?,
    )?;
    ui.set(
        "notify",
        lua.create_function(|_, msg: String| {
            crate::vicehook::lua_notify(&msg);
            Ok(())
        })?,
    )?;
    globals.set("ui", ui)?;

    // 3. input.* (Keyboard state & game key blocking)
    let input = lua.create_table()?;
    input.set(
        "is_focused",
        lua.create_function(|_, ()| Ok(crate::vicehook::is_game_focused()))?,
    )?;
    input.set(
        "is_key_down",
        lua.create_function(|_, vk: i32| Ok(crate::vicehook::lua_is_key_down(vk)))?,
    )?;
    input.set(
        "block_key",
        lua.create_function(|_, vk: i32| {
            crate::vicehook::lua_block_key(vk);
            Ok(())
        })?,
    )?;
    input.set("open_game_menu", lua.create_function(|_, ()| Ok(crate::screen::open_game_menu()))?)?;
    globals.set("input", input)?;

    // 4. game.* (Verified GTA VI Scarlett 128-bit Ped/Vehicle Native & ViceHook API)
    let game = lua.create_table()?;
    game.set(
        "state",
        lua.create_function(|lua, ()| {
            let st = crate::current_live_state();
            let t = lua.create_table()?;
            t.set("valid", st.active)?;
            t.set("x", st.pos.x)?;
            t.set("y", st.pos.y)?;
            t.set("z", st.pos.z)?;
            t.set("heading", st.heading)?;
            t.set("health", st.health)?;
            t.set("max_health", st.max_health)?;
            t.set("speed_kmh", st.speed_kmh)?;
            t.set("in_vehicle", st.in_vehicle)?;
            t.set("vehicle_model", st.vehicle_model as i64)?;
            t.set("vehicle_engine_hp", st.vehicle_engine_hp)?;
            t.set("vehicle_collided", st.vehicle_collided)?;
            t.set("weapon_hash", st.weapon_hash as i64)?;
            t.set("aiming", st.aiming)?;
            t.set("shooting", st.shooting)?;
            t.set("reloading", st.reloading)?;
            t.set("melee_combat", st.melee_combat)?;
            t.set("in_water", st.in_water)?;
            t.set("underwater", st.underwater)?;
            t.set("on_fire", st.on_fire)?;
            t.set("falling", st.falling)?;
            t.set("wanted_level", st.wanted_level)?;
            t.set("being_arrested", st.being_arrested)?;
            t.set("dead", st.dead)?;
            t.set("downed", st.downed)?;
            t.set("cause_of_death", st.cause_of_death as i64)?;
            Ok(t)
        })?,
    )?;
    game.set(
        "set_outfit",
        lua.create_function(|_, id: i64| {
            Ok(u32::try_from(id).is_ok_and(crate::vicehook::lua_set_outfit))
        })?,
    )?;
    game.set(
        "catalog",
        lua.create_function(|lua, ()| {
            let _at = crate::watch::mark("lua_catalog");
            let cat = Catalog::load();
            let mut w_cats: Vec<(String, Vec<rfo_shared::CatalogWeapon>)> = Vec::new();
            for w in cat.weapons {
                if let Some(entry) = w_cats.iter_mut().find(|(c, _)| c == &w.cat) {
                    entry.1.push(w);
                } else {
                    w_cats.push((w.cat.clone(), vec![w]));
                }
            }
            let mut v_cats: Vec<(String, Vec<rfo_shared::CatalogVehicle>)> = Vec::new();
            for v in cat.vehicles {
                if let Some(entry) = v_cats.iter_mut().find(|(c, _)| c == &v.cat) {
                    entry.1.push(v);
                } else {
                    v_cats.push((v.cat.clone(), vec![v]));
                }
            }

            let root = lua.create_table()?;
            let w_tbl = lua.create_table()?;
            for (ci, (cname, items)) in w_cats.into_iter().enumerate() {
                let ct = lua.create_table()?;
                ct.set("name", cname)?;
                let it_tbl = lua.create_table()?;
                for (ii, w) in items.into_iter().enumerate() {
                    let wt = lua.create_table()?;
                    wt.set("name", w.name)?;
                    wt.set("hash", w.hash as i64)?;
                    it_tbl.raw_set(ii + 1, wt)?;
                }
                ct.set("items", it_tbl)?;
                w_tbl.raw_set(ci + 1, ct)?;
            }
            root.set("weapon_cats", w_tbl)?;

            let v_tbl = lua.create_table()?;
            for (ci, (cname, items)) in v_cats.into_iter().enumerate() {
                let ct = lua.create_table()?;
                ct.set("name", cname)?;
                let it_tbl = lua.create_table()?;
                for (ii, v) in items.into_iter().enumerate() {
                    let vt = lua.create_table()?;
                    vt.set("name", v.name)?;
                    vt.set("model", v.model)?;
                    vt.set("hash", v.hash as i64)?;
                    it_tbl.raw_set(ii + 1, vt)?;
                }
                ct.set("items", it_tbl)?;
                v_tbl.raw_set(ci + 1, ct)?;
            }
            root.set("vehicle_cats", v_tbl)?;
            Ok(root)
        })?,
    )?;
    game.set(
        "give_weapon",
        lua.create_function(|_, hash_val: Value| {
            let hash = value_to_u64(hash_val)? as u32;
            Ok(crate::vicehook::lua_give_weapon(hash))
        })?,
    )?;
    game.set(
        "spawn_vehicle",
        lua.create_function(|_, (hash_val, warp): (Value, Option<bool>)| {
            let hash = value_to_u64(hash_val)?;
            Ok(crate::vicehook::lua_spawn_vehicle(hash, warp.unwrap_or(true)))
        })?,
    )?;
    game.set(
        "heal",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_heal()))?,
    )?;
    game.set(
        "unstuck_revive",
        lua.create_function(|_, (x, y, z): (Option<f32>, Option<f32>, Option<f32>)| {
            Ok(crate::vicehook::lua_unstuck_revive(x, y, z))
        })?,
    )?;
    game.set(
        "teleport",
        lua.create_function(|_, (x, y, z): (f32, f32, f32)| {
            Ok(crate::vicehook::lua_teleport(x, y, z))
        })?,
    )?;
    game.set(
        "set_invincible",
        lua.create_function(|_, enabled: bool| Ok(crate::vicehook::lua_set_invincible(enabled)))?,
    )?;
    game.set(
        "clear_wanted",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_clear_wanted()))?,
    )?;
    game.set(
        "set_downed",
        lua.create_function(|_, enabled: bool| Ok(crate::vicehook::lua_set_downed(enabled)))?,
    )?;
    game.set(
        "reset_arrest",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_reset_arrest()))?,
    )?;
    game.set(
        "get_player_model",
        lua.create_function(|_, ()| Ok(format!("0x{:016X}", crate::vicehook::lua_get_player_model())))?,
    )?;
    game.set(
        "set_player_model",
        lua.create_function(|_, hash_val: Value| {
            let h = value_to_u64(hash_val)?;
            Ok(crate::vicehook::lua_set_player_model(h))
        })?,
    )?;
    game.set(
        "set_char_freeze",
        lua.create_function(|_, freeze: bool| {
            crate::vicehook::lua_set_char_freeze(freeze);
            Ok(())
        })?,
    )?;
    game.set(
        "set_pvp",
        lua.create_function(|_, enabled: bool| {
            crate::set_pvp_enabled(enabled);
            Ok(())
        })?,
    )?;
    game.set(
        "is_pvp",
        lua.create_function(|_, ()| Ok(crate::is_pvp_enabled()))?,
    )?;
    game.set(
        "apply_pvp_damage",
        lua.create_function(|_, dmg_pct: f32| Ok(crate::vicehook::lua_apply_pvp_damage(dmg_pct)))?,
    )?;
    game.set(
        "use_nearest_scenario",
        lua.create_function(|_, radius: Option<f32>| {
            Ok(crate::vicehook::lua_use_nearest_scenario(radius.unwrap_or(4.5)))
        })?,
    )?;
    game.set(
        "clear_tasks",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_clear_ped_tasks()))?,
    )?;
    globals.set("game", game)?;

    // 4b. money.* (GTA VI Wallet Cash & BuckMe Bank via ViceHook)
    let money = lua.create_table()?;
    money.set(
        "get_cash",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_money_get(0)))?,
    )?;
    money.set(
        "get_stash",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_money_get(1)))?,
    )?;
    money.set(
        "get_bank",
        lua.create_function(|_, ()| Ok(crate::vicehook::lua_money_get(2)))?,
    )?;
    money.set(
        "add_cash",
        lua.create_function(|_, amount: i64| Ok(crate::vicehook::lua_money_add(0, amount)))?,
    )?;
    money.set(
        "add_stash",
        lua.create_function(|_, amount: i64| Ok(crate::vicehook::lua_money_add(1, amount)))?,
    )?;
    money.set(
        "add_bank",
        lua.create_function(|_, amount: i64| Ok(crate::vicehook::lua_money_add(2, amount)))?,
    )?;
    globals.set("money", money)?;

    // 5. map.* (GTA VI Pause Map & Minimap Blips via ViceHook)
    let map = lua.create_table()?;
    map.set(
        "add_blip",
        lua.create_function(|_, (x, y, z, sprite): (f32, f32, f32, Option<u32>)| {
            Ok(crate::vicehook::lua_map_add_blip(x, y, z, sprite.unwrap_or(0)))
        })?,
    )?;
    map.set(
        "move_blip",
        lua.create_function(|_, (handle, x, y, z): (i32, f32, f32, f32)| {
            Ok(crate::vicehook::lua_map_move_blip(handle, x, y, z))
        })?,
    )?;
    map.set(
        "set_scale",
        lua.create_function(|_, (handle, scale): (i32, f32)| {
            Ok(crate::vicehook::lua_map_set_scale(handle, scale))
        })?,
    )?;
    map.set(
        "remove_blip",
        lua.create_function(|_, handle: i32| {
            Ok(crate::vicehook::lua_map_remove_blip(handle))
        })?,
    )?;
    globals.set("map", map)?;

    // 6. story.* (Co-op Story Mode Flow Graph, Mission Objectives, Save-File Guard & Clock/Weather Sync)
    let story = lua.create_table()?;
    story.set(
        "active_nodes",
        lua.create_function(|lua, ()| {
            let nodes = crate::vicehook::lua_story_active_nodes();
            let tbl = lua.create_table()?;
            for (i, n) in nodes.into_iter().enumerate() {
                tbl.raw_set(i + 1, format!("0x{n:08X}"))?;
            }
            Ok(tbl)
        })?,
    )?;
    story.set(
        "run_flow",
        lua.create_function(|_, cmd: String| {
            Ok(crate::vicehook::lua_story_run_flow(&cmd))
        })?,
    )?;
    story.set(
        "get_objective",
        lua.create_function(|_, ()| {
            Ok(crate::vicehook::lua_story_get_objective())
        })?,
    )?;
    story.set(
        "set_objective",
        lua.create_function(|_, (text, dur): (String, Option<u32>)| {
            Ok(crate::vicehook::lua_story_set_objective(&text, dur.unwrap_or(8000)))
        })?,
    )?;
    story.set(
        "protect_saves",
        lua.create_function(|_, protect: bool| {
            crate::vicehook::lua_story_protect_saves(protect);
            Ok(())
        })?,
    )?;
    story.set(
        "get_env",
        lua.create_function(|lua, ()| {
            let (h, m, w, wp) = crate::vicehook::lua_story_get_env();
            let t = lua.create_table()?;
            t.set("hour", h)?;
            t.set("minute", m)?;
            t.set("weather", w as i64)?;
            if let Some(p) = wp {
                t.set("has_wp", true)?;
                t.set("wp_x", p.x)?;
                t.set("wp_y", p.y)?;
                t.set("wp_z", p.z)?;
            } else {
                t.set("has_wp", false)?;
            }
            Ok(t)
        })?,
    )?;
    story.set(
        "set_env",
        lua.create_function(|_, (h, m, w): (i32, i32, i64)| {
            crate::vicehook::lua_story_set_env(h, m, w as u32);
            Ok(())
        })?,
    )?;
    globals.set("story", story)?;

    Ok(())
}

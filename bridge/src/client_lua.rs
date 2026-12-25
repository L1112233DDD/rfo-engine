use crate::lua_json;
use crate::pages::{self, Ask};
use crate::paint::{self, Item};
use mlua::{ffi, Function, Lua, LuaOptions, StdLib, Table, Value};
use rfo_nui::Page;
use rfo_shared::{now_ms, Catalog, ClientScript, Vec3};
use std::cell::Cell;
use std::time::{Duration, Instant};

const MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
const HOOK_STEP: i32 = 1000;
/// Hook firings allowed per chunk load, event handler or tick hook (x `HOOK_STEP` instructions).
const BUDGET_STEPS: u32 = 5000;
/// Requests of the pages wait for the next frame after this.
const PAGE_SLICE: Duration = Duration::from_millis(4);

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

/// Between the resource and the file in the name of a chunk.
const CLIENT_CHUNK: &str = "/client:";

pub struct ClientLuaVm {
    /// `None` when the sandbox could not be built; no script runs then.
    lua: Option<Lua>,
    loaded_count: usize,
}

/// The resource whose code is calling: that of the nearest script function on the stack. So it is right in a tick, an
/// event handler and a coroutine too, and in a function that another resource calls.
fn calling_resource(lua: &Lua) -> mlua::Result<String> {
    (0..)
        .map_while(|level| lua.inspect_stack(level))
        .find_map(|frame| Some(frame.source().source?.split_once(CLIENT_CHUNK)?.0.to_string()))
        .ok_or_else(|| mlua::Error::external("nui.* was not called by a script of a resource"))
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

    pub fn reload_scripts(&mut self, scripts: &[ClientScript], pages: Vec<Page>) {
        // First, so that a script finds its own page while it loads, and nothing of the old one.
        pages::load(pages);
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
        crate::vicehook::clear_script_state();
        let mut ok_count = 0usize;
        for sc in scripts {
            let chunk_name = format!("{}{CLIENT_CHUNK}{}", sc.resource, sc.name);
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

    #[cfg(test)]
    pub fn lua(&self) -> &Lua {
        self.lua.as_ref().expect("the sandbox runs")
    }

    /// Whether any script listens to it.
    pub fn dispatch_net_event(&self, event: &str, payload: &str) -> bool {
        let Some(lua) = self.lua.as_ref() else { return false };
        let Ok(handlers) = lua.globals().get::<Table>("_rfo_net_handlers") else {
            return false;
        };
        let Ok(list) = handlers.get::<Table>(event) else {
            return false;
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
        true
    }

    /// Runs what the pages asked for since the last frame.
    pub fn serve_pages(&self) {
        let start = Instant::now();
        while start.elapsed() < PAGE_SLICE {
            match pages::next_ask() {
                Some(Ask::Call { id, resource, name, body }) => {
                    if let Err((status, why)) = self.answer_page(id, &resource, &name, &body) {
                        crate::log_line(&format!("[Client Lua] page {resource}/{name}: {why}"));
                        pages::reply(id, status, "null".into());
                    }
                }
                Some(Ask::Closed { resource }) => {
                    let Some(lua) = self.lua.as_ref() else { continue };
                    let Ok(func) = lua.globals().get::<Table>("_rfo_nui_closed").and_then(|t| t.get::<Function>(&*resource))
                    else {
                        continue;
                    };
                    arm_budget(lua);
                    crate::watch::label(format_args!("page {resource} closed"));
                    if let Err(e) = crate::vicehook::timed("lua_page", || func.call::<()>(())) {
                        crate::log_line(&format!("[Client Lua] page {resource} closed: {e}"));
                    }
                }
                None => return,
            }
        }
    }

    /// The status for the page and the reason for the log when there is no answer from the script.
    fn answer_page(&self, id: u64, resource: &str, name: &str, body: &str) -> Result<(), (u16, String)> {
        let failed = |e: mlua::Error| (500, e.to_string());
        let lua = self.lua.as_ref().ok_or((404, "no scripts run".to_string()))?;
        let handlers: Table = lua.globals().get("_rfo_nui_handlers").map_err(failed)?;
        let func: Function =
            handlers.get(format!("{resource}/{name}")).map_err(|_| (404, "nothing registered with nui.on".to_string()))?;
        let data = lua_json::decode(lua, body).map_err(|e| (400, e.to_string()))?;
        let reply = lua.create_function(move |_, value: Value| {
            pages::reply(id, 200, lua_json::encode(&value)?);
            Ok(())
        });
        arm_budget(lua);
        crate::watch::label(format_args!("page {resource}/{name}"));
        crate::vicehook::timed("lua_page", || func.call::<()>((data, reply.map_err(failed)?)).map_err(failed))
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
                paint::settle();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::fake::{page, stage, take_over, take_over_with, told};
    use rfo_nui::Status;
    use std::sync::atomic::Ordering;

    fn run(lua: &Lua, code: &str) -> mlua::Result<()> {
        arm_budget(lua);
        lua.load(code).exec()
    }

    #[test]
    fn our_own_scripts_compile() {
        let lua = Lua::new();
        let (mut at, mut scripts) = (vec![std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../resources"))], 0);
        while let Some(path) = at.pop() {
            if path.is_dir() {
                at.extend(std::fs::read_dir(path).unwrap().map(|e| e.unwrap().path()));
            } else if path.extension().is_some_and(|e| e == "lua") {
                let text = std::fs::read_to_string(&path).unwrap();
                lua.load(text).set_name(path.to_string_lossy()).into_function().unwrap_or_else(|e| panic!("{e}"));
                scripts += 1;
            }
        }
        assert!(scripts > 20, "{scripts}");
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
    fn the_page_without_a_server_runs_in_the_real_state() {
        let _turn = crate::one_test_at_a_time();
        let mut vm = ClientLuaVm::new();
        vm.reload_scripts(&crate::link::page(), Vec::new());
        assert_eq!(vm.loaded_count, 2);
        let lua = vm.lua.as_ref().unwrap();
        run(lua, "assert(#rfo.servers() == 0 and not rfo.switch_server('elsewhere.example.com:1'))").unwrap();
        run(lua, "assert(_rfo_link.card() == nil) for _, f in ipairs(_rfo_tick_hooks) do f() end").unwrap();
    }

    #[test]
    fn memory_is_capped() {
        let lua = sandboxed_lua().unwrap();
        assert!(run(&lua, "local s = string.rep('x', 256 * 1024 * 1024)").is_err());
    }

    fn scripts(list: &[(&str, &str)]) -> Vec<ClientScript> {
        let script = |(resource, code): &(&str, &str)| ClientScript {
            resource: resource.to_string(),
            name: "client/main.lua".into(),
            code: code.to_string(),
        };
        list.iter().map(script).collect()
    }

    fn call(id: u64, resource: &str, name: &str, body: &str) -> rfo_nui::Event {
        rfo_nui::Event::Callback { id, resource: resource.into(), name: name.into(), body: body.into() }
    }

    #[test]
    fn a_page_belongs_to_the_resource_whose_code_is_running() {
        let stage = stage(Status::Ready);
        let _turn = take_over(&stage);
        let mut vm = ClientLuaVm::new();
        vm.reload_scripts(
            &scripts(&[
                (
                    "shop",
                    "assert(nui.ready() and nui.show(true))
                     function _G.open_shop() nui.send('exported') end
                     rfo.on_tick(function() return nui.send('tick') end)
                     rfo.on_net('shop:open', function(p) pcall(nui.send, p) end)",
                ),
                (
                    "chat",
                    "nui.send('load')
                     local co = coroutine.wrap(function() while true do nui.send('coroutine') coroutine.yield() end end)
                     rfo.on_tick(function() co() open_shop() end)",
                ),
                ("no_page", "assert(not nui.ready() and not nui.send(1) and not nui.show(true) and not nui.focus(true, true))"),
            ]),
            vec![page("shop"), page("chat")],
        );
        assert_eq!(vm.loaded_count, 3);
        assert_eq!(told(&stage), ["pages shop,chat", "show shop true", r#"send chat "load""#]);
        vm.tick();
        assert_eq!(told(&stage), [r#"send shop "tick""#, r#"send chat "coroutine""#, r#"send shop "exported""#]);
        assert!(vm.dispatch_net_event("shop:open", "x"));
        assert!(!vm.dispatch_net_event("shop:closed", "x"), "nobody listens to that");
        assert_eq!(told(&stage), [r#"send shop "x""#]);
    }

    #[test]
    fn a_page_gets_an_answer_whatever_its_script_does() {
        let stage = stage(Status::Ready);
        let _turn = take_over(&stage);
        let mut vm = ClientLuaVm::new();
        vm.reload_scripts(
            &scripts(&[
                (
                    "shop",
                    "local later
                     nui.on('buy', function(data, reply) reply({ ok = data.id == 7 }) end)
                     nui.on('close', function(_, reply) nui.focus(false, false) reply('ok') end)
                     nui.on('broken', function() error('boom') end)
                     nui.on('odd', function(_, reply) reply(print or reply) end)
                     nui.on('loop', function() while true do end end)
                     nui.on('later', function(_, reply) later = reply end)
                     rfo.on_tick(function() if later then later() later = nil end end)",
                ),
                ("chat", "nui.on('buy', function(_, reply) reply('chat') end)"),
            ]),
            vec![page("shop"), page("chat")],
        );
        told(&stage);
        let ask = |event| {
            stage.lock().unwrap().events.push_back(event);
            vm.serve_pages();
            told(&stage)
        };
        assert_eq!(ask(call(1, "shop", "buy", r#"{"id":7}"#)), [r#"reply 1 200 {"ok":true}"#]);
        assert_eq!(ask(call(2, "chat", "buy", "")), [r#"reply 2 200 "chat""#]);
        assert_eq!(ask(call(3, "shop", "buy", "{id:7")), ["reply 3 400 null"]);
        assert_eq!(ask(call(4, "shop", "sell", "{}")), ["reply 4 404 null"]);
        assert_eq!(ask(call(5, "shop", "broken", "{}")), ["reply 5 500 null"]);
        assert_eq!(ask(call(6, "shop", "odd", "{}")), ["reply 6 500 null"]);
        assert_eq!(ask(call(7, "shop", "loop", "{}")), ["reply 7 500 null"]);
        assert!(ask(call(8, "shop", "later", "{}")).is_empty());
        vm.tick();
        assert_eq!(told(&stage), ["reply 8 200 null"]);
        assert_eq!(ask(call(9, "shop", "close", "{}")), [r#"reply 9 200 "ok""#]);
    }

    #[test]
    fn keys_typed_in_a_page_reach_no_script() {
        const TALK: usize = 0x87; // F24, so that nobody presses it during the test
        let stage = stage(Status::Ready);
        let _turn = take_over(&stage);
        let mut vm = ClientLuaVm::new();
        let code = format!(
            "rfo.on_net('open', function() nui.focus(true, true) end)
             nui.on_close(function() closed = true end)
             function _G.look() return input.is_focused(), input.is_key_down({TALK}), closed == true end"
        );
        vm.reload_scripts(&scripts(&[("menu", &code)]), vec![page("menu")]);
        let look = || -> (bool, bool, bool) {
            vm.lua.as_ref().unwrap().globals().get::<Function>("look").unwrap().call(()).unwrap()
        };
        crate::RAW_KEY_DOWN[TALK].store(true, Ordering::Release);
        assert_eq!(look(), (true, true, false));
        vm.dispatch_net_event("open", "");
        assert_eq!(look(), (false, false, false));

        // The key was let go in the page, where the game's window does not hear of it.
        stage.lock().unwrap().events.push_back(rfo_nui::Event::Closed { resource: "menu".into() });
        vm.serve_pages();
        assert_eq!(look(), (true, false, true), "it must not count as held for ever");
    }

    #[test]
    fn a_disconnect_takes_the_pages_away() {
        let stage = stage(Status::Ready);
        let _turn = take_over(&stage);
        let mut vm = ClientLuaVm::new();
        vm.reload_scripts(&scripts(&[("menu", "nui.focus(true, true)")]), vec![page("menu")]);
        assert!(pages::has_keyboard());
        told(&stage);
        pages::close_all();
        assert!(!pages::has_keyboard());
        assert_eq!(told(&stage), ["pages "]);
        vm.reload_scripts(&[], Vec::new());
        assert!(!pages::ready("menu"));
    }

    /// The new scripts do not know of it, and the server that would have ended it was loaded anew as well.
    #[test]
    fn a_player_is_not_left_lying_or_held_when_the_scripts_go() {
        let _turn = crate::one_test_at_a_time();
        crate::vicehook::lua_set_downed(true);
        crate::vicehook::lua_set_char_freeze(true);
        crate::vicehook::lua_set_invincible(true);
        crate::vicehook::clear_script_state();
        let held = [&crate::DOWNED_ACTIVE, &crate::CHAR_SELECT_FREEZE, &crate::GOD_MODE_ACTIVE].map(|f| f.load(Ordering::Acquire));
        assert_eq!(held, [false; 3]);
        assert!(!crate::current_live_state().downed);
    }

    /// `cargo test -p rfo-bridge -- --ignored real_browser`; nothing appears on screen.
    #[test]
    #[ignore = "starts the WebView2 of this computer"]
    fn a_page_in_a_real_browser_talks_to_its_script() {
        let _turn = take_over_with(Box::new(rfo_nui::Nui::start(rfo_nui::Options {
            data_dir: std::env::temp_dir().join("rfo-nui-test"),
            game_class: "",
            log: |line| println!("{line}"),
            only_in_front: true,
            covered: || false,
        })));
        let html = "<!DOCTYPE html><script>
            const ask = (name, body) => fetch(`https://${GetParentResourceName()}/${name}`, { method: 'POST', body });
            addEventListener('message', async ({ data }) => {
                const bought = await (await ask('buy', JSON.stringify({ id: data.id }))).json();
                const status = [];
                for (const [name, body] of [['nobody', '{}'], ['buy', '{bad'], ['broken', '{}']]) {
                    status.push((await ask(name, body)).status);
                }
                ask('done', JSON.stringify({ bought, status, text: data.text }));
            });
            </script>";
        let ui = |resource: &str, html: &str| Page {
            resource: resource.into(),
            entry: "ui/index.html".into(),
            files: [("ui/index.html".to_string(), html.as_bytes().to_vec())].into(),
        };
        let mut vm = ClientLuaVm::new();
        let code = "nui.show(true)
            nui.send({ id = 7, text = 'هلا' })
            nui.on('buy', function(data, reply) reply({ got = data.id }) end)
            nui.on('broken', function() error('boom') end)
            nui.on('done', function(data) done = data end)
            function _G.result()
                return done and string.format('%d %s %s', done.bought.got, table.concat(done.status, ','), done.text)
            end";
        let hang = "<script>while (true) {}</script>";
        vm.reload_scripts(&scripts(&[("shop", code)]), vec![ui("hang", hang), ui("shop", html)]);
        let result: Function = vm.lua.as_ref().unwrap().globals().get("result").unwrap();
        let end = Instant::now() + Duration::from_secs(20);
        let answer = loop {
            pages::frame();
            vm.serve_pages();
            if let Some(text) = result.call::<Option<String>>(()).unwrap() {
                break text;
            }
            assert!(Instant::now() < end, "the page never answered");
            std::thread::sleep(Duration::from_millis(16));
        };
        assert_eq!(answer, "7 404,400,500 هلا");
        pages::close_all();
    }
}

fn register_client_api(lua: &Lua) -> mlua::Result<()> {
    let globals = lua.globals();
    globals.set("_rfo_net_handlers", lua.create_table()?)?;
    globals.set("_rfo_tick_hooks", lua.create_table()?)?;
    globals.set("_rfo_nui_handlers", lua.create_table()?)?;
    globals.set("_rfo_nui_closed", lua.create_table()?)?;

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
    // 0, 1 or 2: how closely the others' characters are held to where their players are.
    rfo.set(
        "set_follow",
        lua.create_function(|_, level: u32| {
            crate::set_follow_level(level);
            Ok(())
        })?,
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
    crate::link::register(lua, &rfo)?;
    globals.set("rfo", rfo)?;

    // 2. ui.* (Immediate-mode ViceHook overlay on script fiber — zero flicker)
    let ui = lua.create_table()?;
    ui.set("visible", lua.create_function(|_, ()| Ok(!crate::cover::up()))?)?;
    ui.set("aspect", lua.create_function(|_, ()| Ok(paint::aspect()))?)?;
    ui.set(
        "enter",
        lua.create_function(
            |_, (name, dx, dy, page, way): (String, Option<f32>, Option<f32>, Option<mlua::String>, Option<f32>)| {
                let page = page.map_or(String::new(), |p| p.to_string_lossy());
                paint::enter(&name, (dx.unwrap_or(0.0), dy.unwrap_or(0.0)), &page, way.unwrap_or(0.0));
                Ok(())
            },
        )?,
    )?;
    ui.set(
        "leave",
        lua.create_function(|_, ()| {
            paint::leave();
            Ok(())
        })?,
    )?;
    ui.set(
        "draw_rect",
        lua.create_function(|_, (x, y, w, h, rgba): (f32, f32, f32, f32, i64)| {
            paint::draw(Item::Rect { at: [x, y, w, h], rgba: rgba as u32 });
            Ok(())
        })?,
    )?;
    ui.set(
        "draw_poly",
        lua.create_function(|_, (xy, rgba): (Vec<f32>, i64)| {
            if xy.len() < 6 || xy.len() > 128 || xy.len() % 2 != 0 {
                return Err(mlua::Error::external("draw_poly needs 3 to 64 points, x and y in turn"));
            }
            paint::draw(Item::Poly { xy, rgba: rgba as u32 });
            Ok(())
        })?,
    )?;
    ui.set(
        "draw_fade",
        lua.create_function(|_, (xy, colors): (Vec<f32>, Vec<i64>)| {
            if xy.len() < 6 || xy.len() > 64 || xy.len() % 2 != 0 || !(1..=8).contains(&colors.len()) {
                return Err(mlua::Error::external("draw_fade needs 3 to 32 points and 1 to 8 colours"));
            }
            paint::draw(Item::Fade { xy, colors: colors.into_iter().map(|c| c as u32).collect() });
            Ok(())
        })?,
    )?;
    ui.set(
        "draw_line",
        lua.create_function(|_, (x1, y1, x2, y2, width, rgba): (f32, f32, f32, f32, f32, i64)| {
            paint::draw(Item::Line { at: [x1, y1, x2, y2], width, rgba: rgba as u32 });
            Ok(())
        })?,
    )?;
    ui.set(
        "clip",
        lua.create_function(|_, (x, y, w, h): (f32, f32, f32, f32)| {
            paint::draw(Item::Clip { at: [x, y, w.max(1e-6), h.max(1e-6)] });
            Ok(())
        })?,
    )?;
    ui.set(
        "unclip",
        lua.create_function(|_, ()| {
            paint::draw(Item::Unclip);
            Ok(())
        })?,
    )?;
    ui.set(
        "text_width",
        lua.create_function(|_, (text, size, font): (String, f32, Option<i32>)| {
            Ok(paint::text_width(&text, size, font.unwrap_or(0)))
        })?,
    )?;
    ui.set(
        "font",
        lua.create_function(|_, (family, weight): (String, Option<i32>)| {
            Ok(crate::vicehook::lua_font(&family, weight.unwrap_or(400)))
        })?,
    )?;
    ui.set(
        "draw_blur",
        lua.create_function(|_, (x, y, w, h, amount, tint_rgba): (f32, f32, f32, f32, f32, i64)| {
            paint::draw(Item::Blur { at: [x, y, w, h], amount, tint: tint_rgba as u32 });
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
            |_, (text, x, y, size, rgba, align, font): (String, f32, f32, f32, i64, Option<i32>, Option<i32>)| {
                let (align, font) = (align.unwrap_or(0), font.unwrap_or(0));
                paint::draw(Item::Text { text, x, y, size, rgba: rgba as u32, align, font });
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
    ui.set(
        "draw_gradient",
        lua.create_function(
            |_, (x, y, w, h, from, to, across, radius): (f32, f32, f32, f32, i64, i64, bool, Option<f32>)| {
                let (from, to, radius) = (from as u32, to as u32, radius.unwrap_or(0.0));
                paint::draw(Item::Gradient { at: [x, y, w, h], from, to, across, radius });
                Ok(())
            },
        )?,
    )?;
    globals.set("ui", ui)?;

    // phone.* (the screen of the phone in the character's hand)
    let phone = lua.create_table()?;
    phone.set("ready", lua.create_function(|_, ()| Ok(crate::vicehook::lua_phone_ready()))?)?;
    phone.set("is_open", lua.create_function(|_, ()| Ok(crate::vicehook::lua_phone_open()))?)?;
    phone.set("hide", lua.create_function(|_, ()| Ok(crate::vicehook::lua_phone_hide()))?)?;
    phone.set("badges", lua.create_function(|_, ()| Ok(crate::vicehook::lua_phone_badges()))?)?;
    phone.set("close", lua.create_function(|_, ()| Ok(crate::screen::close_phone()))?)?;
    phone.set(
        "draw",
        lua.create_function(|_, draw: Function| {
            crate::vicehook::lua_phone_draw(|| draw.call::<()>(())).transpose().map(|drawn| drawn.is_some())
        })?,
    )?;
    globals.set("phone", phone)?;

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
    input.set(
        "mouse",
        lua.create_function(|_, ()| {
            Ok(match crate::vicehook::lua_mouse() {
                Some((x, y, buttons, wheel)) => (Some(x), Some(y), buttons, wheel),
                None => (None, None, 0, 0),
            })
        })?,
    )?;
    input.set(
        "take_mouse",
        lua.create_function(|_, ()| {
            crate::vicehook::lua_take_mouse();
            Ok(())
        })?,
    )?;
    input.set("key_text", lua.create_function(|_, vk: u32| Ok(crate::typing::key_text(vk)))?)?;
    input.set("open_game_menu", lua.create_function(|_, ()| Ok(crate::screen::open_game_menu()))?)?;
    globals.set("input", input)?;

    // nui.* (the HTML page of the resource whose code is running)
    let nui = lua.create_table()?;
    nui.set("ready", lua.create_function(|lua, ()| Ok(pages::ready(&calling_resource(lua)?)))?)?;
    nui.set(
        "send",
        lua.create_function(|lua, value: Value| Ok(pages::send(&calling_resource(lua)?, lua_json::encode(&value)?)))?,
    )?;
    nui.set("show", lua.create_function(|lua, on: bool| Ok(pages::show(&calling_resource(lua)?, on)))?)?;
    nui.set(
        "focus",
        lua.create_function(|lua, (keyboard, cursor): (bool, bool)| {
            Ok(pages::focus(&calling_resource(lua)?, keyboard, cursor))
        })?,
    )?;
    nui.set(
        "on",
        lua.create_function(|lua, (name, func): (String, Function)| {
            let handlers: Table = lua.globals().get("_rfo_nui_handlers")?;
            handlers.set(format!("{}/{name}", calling_resource(lua)?), func)
        })?,
    )?;
    nui.set(
        "on_close",
        lua.create_function(|lua, func: Function| {
            let closed: Table = lua.globals().get("_rfo_nui_closed")?;
            closed.set(calling_resource(lua)?, func)
        })?,
    )?;
    globals.set("nui", nui)?;

    // mic.* (voice chat between players)
    let mic = lua.create_table()?;
    mic.set("talk", lua.create_function(|_, ()| Ok(crate::mic::talk()))?)?;
    mic.set("test", lua.create_function(|_, ()| Ok(crate::mic::test()))?)?;
    mic.set("trouble", lua.create_function(|_, ()| Ok(crate::mic::trouble()))?)?;
    mic.set("own", lua.create_function(|_, ()| Ok(crate::mic::own()))?)?;
    mic.set(
        "set",
        lua.create_function(|_, (always_open, near_only, volume): (bool, bool, u32)| {
            crate::mic::set(always_open, near_only, volume);
            Ok(())
        })?,
    )?;
    mic.set(
        "mute",
        lua.create_function(|_, (id, on): (String, bool)| {
            if let Ok(id) = id.parse() {
                crate::mic::mute(id, on);
            }
            Ok(())
        })?,
    )?;
    mic.set(
        "speaking",
        lua.create_function(|lua, ()| {
            let list = lua.create_table()?;
            for (id, level) in crate::mic::speaking() {
                let t = lua.create_table()?;
                t.set("id", id.to_string())?;
                t.set("level", level)?;
                list.push(t)?;
            }
            Ok(list)
        })?,
    )?;
    globals.set("mic", mic)?;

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
            t.set("on_mission", st.on_mission)?;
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
        "set_pvp_peers",
        lua.create_function(|_, ids: Option<String>| {
            crate::set_pvp_peers(ids.as_deref());
            Ok(())
        })?,
    )?;
    // The PvP weapons: { { hash = 0x.., rounds = 3 }, ... }, the first one goes in the hand and no `rounds` means as
    // many as fit; nothing at all takes them back. False where the game cannot lend weapons.
    game.set(
        "set_loadout",
        lua.create_function(|_, picks: Option<Vec<Table>>| {
            let picks = picks.map(|list| {
                let pick = |t: Table| -> mlua::Result<crate::loadout::Pick> {
                    let weapon = value_to_u64(t.get("hash")?)? as u32;
                    Ok(crate::loadout::Pick { weapon, most: t.get("rounds")? })
                };
                list.into_iter().map(pick).collect::<mlua::Result<Vec<_>>>()
            });
            Ok(crate::vicehook::lua_set_loadout(picks.transpose()?))
        })?,
    )?;
    // Weapons of the loadout the game would not give, since the last call.
    game.set("loadout_refused", lua.create_function(|_, ()| Ok(crate::vicehook::lua_loadout_refused()))?)?;
    // Two long guns fit on the body. A third one of the loadout is in the bag, until this trades it for the one held.
    game.set(
        "swap_weapon",
        lua.create_function(|_, ()| {
            crate::vicehook::lua_swap_weapon();
            Ok(())
        })?,
    )?;
    game.set("loadout_bag", lua.create_function(|_, ()| Ok(crate::vicehook::lua_loadout_bag()))?)?;
    // The PvP area: west, south, east, north; nothing at all takes the fence away.
    game.set(
        "set_fence",
        lua.create_function(|_, (w, s, e, n): (Option<f32>, Option<f32>, Option<f32>, Option<f32>)| {
            let fence = match (w, s, e, n) {
                (Some(w), Some(s), Some(e), Some(n)) => crate::logic::Fence::new(w, s, e, n),
                _ => None,
            };
            crate::vicehook::lua_set_fence(fence);
            Ok(fence.is_some())
        })?,
    )?;
    game.set(
        "empty_world",
        lua.create_function(|_, on: bool| {
            crate::vicehook::lua_empty_world(on);
            Ok(())
        })?,
    )?;
    // The cars parked around the players, the same ones for everybody.
    game.set(
        "share_street_cars",
        lua.create_function(|_, on: bool| {
            crate::vicehook::lua_share_street(on);
            Ok(())
        })?,
    )?;
    // { x, y, z, x, y, z, ... } -> { { x, y } or false, ... }
    game.set(
        "on_screen",
        lua.create_function(|lua, places: Vec<f32>| {
            let places: Vec<Vec3> = places.chunks_exact(3).map(|p| Vec3 { x: p[0], y: p[1], z: p[2] }).collect();
            let out = lua.create_table()?;
            for (i, at) in crate::vicehook::lua_on_screen(&places).into_iter().enumerate() {
                match at {
                    Some((x, y)) => out.raw_set(i + 1, [x, y])?,
                    None => out.raw_set(i + 1, false)?,
                }
            }
            Ok(out)
        })?,
    )?;
    game.set(
        "sky_cam",
        lua.create_function(
            |_, (x, y, z, pitch, yaw, fov, fx, fy, fz): (f32, f32, f32, f32, f32, f32, f32, f32, f32)| {
                let (eye, focus) = (Vec3 { x, y, z }, Vec3 { x: fx, y: fy, z: fz });
                Ok(crate::vicehook::lua_sky_cam(eye, pitch, yaw, fov, focus))
            },
        )?,
    )?;
    game.set(
        "sky_cam_off",
        lua.create_function(|_, ()| {
            crate::vicehook::lua_sky_cam_off();
            Ok(())
        })?,
    )?;
    // Character design: open, poll slots until it is a list, wear, then look (to keep it) and close.
    game.set("wardrobe_open", lua.create_function(|_, ()| Ok(crate::vicehook::lua_wardrobe_open()))?)?;
    game.set(
        "wardrobe_close",
        lua.create_function(|_, ()| {
            crate::wardrobe::close();
            Ok(())
        })?,
    )?;
    // A list, or nil and nothing while still reading, or nil and why it cannot.
    game.set(
        "wardrobe_slots",
        lua.create_function(|lua, ()| {
            let list = match crate::vicehook::lua_wardrobe_slots() {
                Ok(Some(slots)) => slots,
                Ok(None) => return Ok((None, None)),
                Err(why) => return Ok((None, Some(why))),
            };
            let out = lua.create_table()?;
            for s in list {
                let t = lua.create_table()?;
                t.set("id", s.id)?;
                t.set("styles", s.styles)?;
                t.set("style", s.style)?;
                t.set("colors", s.colors)?;
                t.set("color", s.color)?;
                t.set("removable", s.removable)?;
                out.push(t)?;
            }
            Ok((Some(out), None))
        })?,
    )?;
    game.set(
        "wardrobe_wear",
        lua.create_function(|_, (slot, style, color): (String, usize, usize)| {
            Ok(crate::vicehook::lua_wardrobe_wear(&slot, style, color))
        })?,
    )?;
    game.set("wardrobe_undo", lua.create_function(|_, ()| Ok(crate::vicehook::lua_wardrobe_undo()))?)?;
    game.set("wardrobe_look", lua.create_function(|_, ()| Ok(crate::wardrobe::look()))?)?;
    // The same for what is worn without the page, up to two seconds old; nil before the first reading.
    game.set("worn_look", lua.create_function(|_, ()| Ok(crate::worn_look()))?)?;
    // True once it is worn, false while it is not yet (ask again), nil when it was tried often enough.
    game.set(
        "wardrobe_put_on",
        lua.create_function(|_, look: String| Ok(crate::vicehook::lua_wardrobe_put_on(&look)))?,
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
    game.set("dodge", lua.create_function(|_, ()| Ok(crate::vicehook::lua_dodge()))?)?;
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

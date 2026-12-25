-- bridge/gallery/stage.lua
-- The game, the server, the keyboard and the mouse, made up, for the scenes beside this file (see bridge/src/gallery.rs).
-- Loaded before every client script. A scene changes what it needs in `stage` and goes on frame by frame:
--
--   scene("pause", function()
--       stage.tap(0x1B)          -- a key pressed and let go
--       stage.wait(300)          -- milliseconds
--       stage.shot("pause")      -- keeps the picture of this frame
--   end)

local S = {
    clock = 1000000,
    names = {},
    scenes = {},
    shots = {},
    mail = {}, -- { event, text } on their way from the server
    sent = {}, -- { event, text } the scripts sent to the server
    calls = {}, -- what the scripts asked of the game, by name: a list of argument lists
    keys = {},
    pointer = nil, -- { x, y, buttons, wheel }
    connected = true,
    role = "admin",
    ping = 42,
    pvp = false,
    objective = "",
    refused = {},
    bag = nil,
    phone_open = false,
    phone_ready = true,
    badges = 0,
    servers = {
        { name = "SMSM الرئيسي", addr = "play.example.com:30120", current = true },
        { name = "SMSM Two", addr = "two.example.com:30120", current = false },
    },
    wardrobe = {
        { id = "hair", styles = 14, style = 3, colors = 6, color = 2, removable = false },
        { id = "top", styles = 41, style = 12, colors = 4, color = 1, removable = false },
        { id = "legs", styles = 22, style = 5, colors = 3, color = 3, removable = false },
        { id = "feet", styles = 18, style = 1, colors = 2, color = 1, removable = false },
        { id = "hat", styles = 9, style = 0, colors = 1, color = 1, removable = true },
        { id = "glasses", styles = 11, style = 4, colors = 5, color = 2, removable = true },
    },
    state = {
        valid = true, x = -6326.8, y = 3882.9, z = 17.9, heading = 90.0, health = 90.0, max_health = 100.0,
        speed_kmh = 0.0, in_vehicle = false, vehicle_model = 0, vehicle_engine_hp = 0.0, vehicle_collided = false,
        weapon_hash = 0, aiming = false, shooting = false, reloading = false, melee_combat = false, in_water = false,
        underwater = false, on_fire = false, falling = false, wanted_level = 0, being_arrested = false, dead = false,
        downed = false, cause_of_death = 0, on_mission = false,
    },
    peers = {
        { id = "11111111-1111-4111-8111-111111111111", name = "Faisal", x = -6300.0, y = 3890.0, z = 18.0, heading = 10.0,
            health = 92.0, in_vehicle = false, ping_ms = 38, model_hash = "0x0000000000000001" },
        { id = "22222222-2222-4222-8222-222222222222", name = "عادل", x = -6200.0, y = 3700.0, z = 18.0, heading = 200.0,
            health = 40.0, in_vehicle = true, ping_ms = 71, model_hash = "0x0000000000000002" },
        { id = "33333333-3333-4333-8333-333333333333", name = "Noura_99", x = -5200.0, y = 2100.0, z = 30.0, heading = 0.0,
            health = 100.0, in_vehicle = false, ping_ms = 126, model_hash = "0x0000000000000003" },
    },
}
-- What the server tells everyone about them, see resources/01_live.
S.facts = table.concat({
    S.peers[1].id .. "|mode|pvp", S.peers[1].id .. "|area|أوشن بيتش", S.peers[1].id .. "|char|الشرطي",
    S.peers[2].id .. "|mode|story", S.peers[2].id .. "|char|لوسيا", S.peers[3].id .. "|mode|pvp",
    S.peers[3].id .. "|area|تيكيستا", S.peers[3].id .. "|state|down", "*|leader|" .. S.peers[2].id,
}, "\n")
_G.stage = S

function _G.scene(name, play)
    assert(not S.scenes[name], "two scenes are called " .. name)
    S.names[#S.names + 1] = name
    S.scenes[name] = play
end

-- For scenes ------------------------------------------------------------------------------------------------------

function S.step(frames)
    for _ = 1, frames or 1 do
        coroutine.yield()
    end
end

function S.wait(ms)
    S.step(math.ceil(ms / 33))
end

function S.tap(vk)
    S.keys[vk] = true
    S.step(2)
    S.keys[vk] = nil
    S.step(2)
end

function S.click(x, y, button)
    S.pointer = { x, y, 0, 0 }
    S.step(2)
    S.pointer[3] = button or 1
    S.step(1)
    S.pointer[3] = 0
    S.step(1)
end

-- Past the first screens and into the world, with nothing open and no message left on the screen.
function S.into_world(mode)
    S.wait(200)
    S.tap(0x0D)
    S.net("live:all", S.facts)
    S.net("char:go", mode or "story")
    S.wait(1200)
    S.tap(0x0D)
    S.wait(300)
    for _ = 1, 5 do
        if rfo_ui.selector_open then
            S.tap(0x1B)
            S.wait(200)
        end
    end
    assert(not rfo_ui.selector_open, "still in one of the first screens")
    S.wait(5000)
end

-- As if the server had sent it; it arrives in this frame.
function S.net(event, text)
    S.mail[#S.mail + 1] = { event, text or "" }
end

-- Keeps the picture of the frame that is about to be drawn, and lets it be drawn.
function S.shot(name)
    S.shots[#S.shots + 1] = name
    S.step(1)
end

-- The last text the scripts sent to the server under this name, or nil.
function S.last_sent(event)
    for i = #S.sent, 1, -1 do
        if S.sent[i][1] == event then
            return S.sent[i][2]
        end
    end
end

-- How often the scripts called game.<name>, and the arguments of the last time.
function S.called(name)
    local list = S.calls[name] or {}
    return #list, list[#list]
end

-- Whether the next frame writes this text, without the marks that keep digits and Latin words in order.
function S.shows(what)
    local found, draw = false, ui.draw_text
    ui.draw_text = function(s, ...)
        found = found or s:gsub("\226\128[\143\170-\172]", ""):find(what, 1, true) ~= nil
        return draw(s, ...)
    end
    S.step(1)
    ui.draw_text = draw
    return found
end

function S.after() end

-- With RFO_OLD=1: a bridge from before the shapes and the movements.
if OLD_BRIDGE then
    for _, name in ipairs({ "enter", "leave", "draw_poly", "draw_fade", "draw_line", "clip", "unclip", "text_width", "font", "aspect",
        "visible" }) do
        ui[name] = nil
    end
end

-- What the scripts talk to ------------------------------------------------------------------------------------------

local function noted(name, answer)
    return function(...)
        local list = S.calls[name] or {}
        S.calls[name] = list
        list[#list + 1] = table.pack(...)
        if type(answer) == "function" then
            return answer(...)
        end
        return answer
    end
end

rfo.now_ms = function() return S.clock end
rfo.leave_game = noted("leave_game")
rfo.get_role = function() return S.role end
rfo.is_connected = function() return S.connected end
rfo.get_ping = function() return S.ping end
rfo.get_peers = function() return S.peers end
rfo.emit_server = function(event, text) S.sent[#S.sent + 1] = { event, text or "" } end
rfo.servers = function() return S.servers end
rfo.switch_server = noted("switch_server", true)

ui.notify = noted("notify")
ui.set_grayscale = noted("set_grayscale")

input.is_focused = function() return true end
input.is_key_down = function(vk) return S.keys[vk] == true end
local kept = {}
input.block_key = function(vk) kept[vk] = true end
-- Whether the scripts keep a key from the game in the next frame.
function S.blocked(vk)
    kept = {}
    S.step(1)
    return kept[vk] == true
end
input.mouse = function()
    if S.pointer then
        return S.pointer[1], S.pointer[2], S.pointer[3] or 0, S.pointer[4] or 0
    end
    return nil, nil, 0, 0
end
input.take_mouse = function() end
input.key_text = function(vk) return vk >= 0x30 and vk <= 0x5A and string.char(vk):lower() or "" end
input.open_game_menu = noted("open_game_menu", true)

phone.ready = function() return S.phone_ready end
phone.is_open = function() return S.phone_open end
phone.hide = noted("phone_hide")
phone.badges = function() return S.badges end
phone.close = noted("phone_close", function() S.phone_open = false return true end)

mic.talk = function() end
mic.test = function() end
mic.trouble = function() return S.mic_trouble end
mic.own = function() return S.mic_level or 0.0, S.mic_sending or false end
mic.set = noted("mic_set")
mic.mute = noted("mic_mute")
mic.speaking = function() return S.speaking or {} end

local wallet = { cash = 1250, stash = 0, bank = 48300 }
for key in pairs(wallet) do
    money["get_" .. key] = function() return wallet[key] end
    money["add_" .. key] = function(n) wallet[key] = wallet[key] + n return true end
end

local blips = 0
map.add_blip = noted("add_blip", function() blips = blips + 1 return blips end)
map.move_blip = function() return true end
map.set_scale = function() return true end
map.remove_blip = noted("remove_blip", true)

story.active_nodes = function() return S.nodes or {} end
story.run_flow = noted("run_flow", true)
story.get_objective = function() return S.objective end
story.set_objective = noted("set_objective", true)
story.protect_saves = noted("protect_saves")
story.get_env = function() return { hour = 18, minute = 24, weather = 0, has_wp = false } end
story.set_env = noted("set_env")

local model = "0x000000000C5D4A55"
game.state = function() return S.state end
game.is_pvp = function() return S.pvp end
game.set_pvp = noted("set_pvp", function(on) S.pvp = on end)
game.get_player_model = function() return model end
game.set_player_model = noted("set_player_model", function(m) model = m return true end)
game.on_screen = function(places)
    -- A flat map seen from above, so that a fence has a shape.
    local out = {}
    for i = 1, #places, 3 do
        local x, y = 0.5 + (places[i] - S.state.x) * 0.004, 0.55 - (places[i + 1] - S.state.y) * 0.004
        out[#out + 1] = (x > -0.2 and x < 1.2 and y > -0.2 and y < 1.2) and { x, y } or false
    end
    return out
end
game.wardrobe_open = noted("wardrobe_open", true)
game.wardrobe_slots = function() return S.wardrobe, S.wardrobe_why end
game.wardrobe_wear = noted("wardrobe_wear", function(id, style, color)
    for _, slot in ipairs(S.wardrobe) do
        if slot.id == id then
            slot.style, slot.color = style, color
        end
    end
    return true
end)
game.wardrobe_look = function() return "look" end
game.set_loadout = noted("set_loadout", true)
game.loadout_refused = function()
    local list = S.refused
    S.refused = {}
    return list
end
game.loadout_bag = function() return S.bag end
for _, name in ipairs({
    "wardrobe_close", "wardrobe_undo", "wardrobe_put_on", "set_char_freeze", "set_pvp_peers", "set_fence", "empty_world",
    "share_street_cars", "sky_cam", "sky_cam_off", "swap_weapon", "dodge", "give_weapon", "spawn_vehicle", "heal", "unstuck_revive",
    "teleport", "set_invincible", "clear_wanted", "set_downed", "reset_arrest", "apply_pvp_damage", "use_nearest_scenario",
    "clear_tasks", "set_outfit", "clean_pvp",
}) do
    game[name] = noted(name, true)
end

-- For old.lua: nothing but what the published bridge 0.2.9 offers.
if OLD_BRIDGE == "0.2.9" then
    for from, names in pairs({
        [ui] = { "draw_gradient" },
        [input] = { "key_text", "mouse", "take_mouse" },
        [game] = {
            "dodge", "empty_world", "loadout_bag", "loadout_refused", "on_screen", "set_fence", "set_loadout", "set_pvp_peers",
            "share_street_cars", "sky_cam", "sky_cam_off", "swap_weapon", "wardrobe_close", "wardrobe_look", "wardrobe_open",
            "wardrobe_put_on", "wardrobe_slots", "wardrobe_undo", "wardrobe_wear",
        },
    }) do
        for _, name in ipairs(names) do
            from[name] = nil
        end
    end
    mic, nui, phone = nil, nil, nil
end

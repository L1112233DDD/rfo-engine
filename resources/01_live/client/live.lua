-- resources/01_live/client/live.lua
-- CLIENT-SIDE ONLY: the server's table of facts about everyone, always the newest. A menu asks for what it shows in every
-- frame, T.live(player id, "mode"), and so changes by itself while it is open.
--   about a player: mode ("story" or "pvp"), area (the PvP area's name), char (the character's name), state ("down")
--   about the server, under "*": pvp ("1": everyone may fight everyone), leader (the story leader's id)
assert(rfo.side == "client", "01_live/client/live.lua must run on client")

local T = rfo_ui
local facts, hooks, asked = {}, {}, false

-- How closely the others' characters are held to where their players really are. 2: pushed, and moved when that is not
-- enough. 1: pushed only. 0: as before 0.3.1, a jump after falling 2.8 m behind. A bridge older than 0.3.1 has no such switch.
if rfo.set_follow then
    rfo.set_follow(2)
end
-- No frame runs under the game's own menu or map, and of the messages that come meanwhile only the last ones are kept.
local HOLE_MS = 3000
local last_ms = nil

-- What is known, or nil.
function T.live(id, key)
    local mine = facts[id]
    return mine and mine[key]
end

-- f(id, key, value) after every change, for what has to be done once and not in every frame.
function T.on_live(f)
    hooks[#hooks + 1] = f
end

-- What a player is doing, in a few words, with a colour for them: nil while they are still choosing.
function T.doing(id)
    local mode = T.live(id, "mode")
    if T.live(id, "state") == "down" then
        return "طايح", T.c.warn
    elseif mode == "pvp" then
        local area = T.live(id, "area")
        return area and "PvP • " .. area or "PvP", T.c.danger
    elseif mode == "story" then
        return T.live("*", "leader") == id and "قائد القصة" or "قصة", T.c.ok
    end
end

-- How many players are in the mode, this one among them.
function T.count_mode(mode)
    local n = 0
    for _, mine in pairs(facts) do
        if mine.mode == mode then
            n = n + 1
        end
    end
    return n
end

local function set(line)
    local id, key, value = line:match("^([^|]+)|([^|]+)|?(.*)$")
    if not id then
        return
    end
    if not line:find("|", #id + #key + 2, true) then
        value = nil
    end
    facts[id] = facts[id] or {}
    facts[id][key] = value
    for _, f in ipairs(hooks) do
        local ok, err = pcall(f, id, key, value)
        if not ok then
            rfo.log("[live] a listener failed: " .. tostring(err))
        end
    end
end

rfo.on_net("live:all", function(payload)
    facts = {}
    for line in (payload or ""):gmatch("[^\n]+") do
        set(line)
    end
end)

rfo.on_net("live:set", function(payload)
    set(payload or "")
end)

rfo.on_net("live:gone", function(id)
    facts[id or ""] = nil
end)

rfo.on_tick(function()
    local now = rfo.now_ms()
    if last_ms and now - last_ms > HOLE_MS then
        asked = false
    end
    last_ms = now
    if not rfo.is_connected() then
        asked = false
    elseif not asked then
        asked = true
        rfo.emit_server("live:hello", "")
    end
end)

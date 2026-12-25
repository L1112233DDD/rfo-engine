-- resources/char_select/server/main.lua
-- SERVER-SIDE ONLY: Persists each player's chosen GTA VI 64-bit Character Model in MariaDB kv_store
assert(rfo.side == "server", "char_select/server/main.lua must run on server")

rfo.log("Resource [char_select] loaded (Arrival Screen + Character Selector + MariaDB Persistence)")

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

-- Where a player may start: the verified land points the respawn falls back to as well.
local PLACES = {
    { id = "keys",      name = "منزل جيسون • كي لينتو",       x = -2339.1, y = -5535.5, z = 3.2 },
    { id = "beach",     name = "شاطئ أوشن بيتش",              x =  1941.1, y =  1154.6, z = 5.0 },
    { id = "sunlite",   name = "نزل سانلايت • أوشن بيتش",     x =  1914.6, y =   414.8, z = 7.0 },
    { id = "downtown",  name = "وسط فايس سيتي",               x = -1778.3, y =  -513.0, z = 4.0 },
    { id = "majestic",  name = "غراند ماجستيك • تيكيستا",     x = -1077.5, y = -1303.6, z = 3.8 },
    { id = "ambrosia",  name = "نزل بيغ داي • أمبروزيا",      x = -2787.8, y =  4520.2, z = 23.8 },
    { id = "gellhorn",  name = "نزل إيزي إن • بورت غيلهورن",  x = -6105.7, y =  4371.8, z = 16.3 },
    { id = "watson",    name = "جزيرة بلازا • واتسون باي",    x = -5141.3, y = -3120.5, z = 3.8 },
}
local places_payload = ""
for _, p in ipairs(PLACES) do
    places_payload = places_payload .. string.format("%s|%s|%.1f|%.1f|%.1f;", p.id, p.name, p.x, p.y, p.z)
end

-- The area each place stands for in PvP: west, south, east, north in metres. Holds every named shop, street
-- and landmark of the district (rfo-dump/lists/locations.txt) and 40 m more, so an edge is not always a street or a
-- shore. The list has no district for downtown: 400 m around the hotel.
-- The two places on Ocean Beach share one area.
local ZONES = {
    { name = "أوشن بيتش",     places = { beach = true, sunlite = true }, box = { 1310, -370, 2210, 1500 } },
    { name = "كي لينتو",      places = { keys = true },     box = { -3440, -6880, -1860, -5140 } },
    { name = "وسط فايس سيتي", places = { downtown = true }, box = { -2180, -910, -1370, -100 } },
    { name = "تيكيستا",       places = { majestic = true }, box = { -1300, -1590, -420, -470 } },
    { name = "أمبروزيا",      places = { ambrosia = true }, box = { -4280, 2590, -1940, 5110 } },
    { name = "بورت غيلهورن",  places = { gellhorn = true }, box = { -7800, 1920, -5940, 5270 } },
    { name = "واتسون باي",    places = { watson = true },   box = { -5950, -3500, -4040, -2380 } },
}
local AROUND_M = 300 -- half the side of the area around a spot that is in none of them

local zones_payload = ""
for _, spot in ipairs(PLACES) do
    for _, z in ipairs(ZONES) do
        if z.places[spot.id] then
            zones_payload = zones_payload .. spot.id .. "|" .. table.concat(z.box, "|") .. ";"
            z.home = z.home or spot
        end
    end
end

-- The mode each player is in: "story", "pvp", or nothing while they are still choosing. Other resources read it
-- through _rfo_mode_of and follow changes by adding f(id, name, mode) to _rfo_mode_hooks (mode nil: left).
local mode_of = {}
_G._rfo_mode_hooks = {}
_G._rfo_mode_of = function(id)
    return mode_of[id]
end

local function set_mode(id, name, mode)
    if mode_of[id] == mode then
        return
    end
    mode_of[id] = mode
    if mode and _G._rfo_tell then
        _G._rfo_tell(id, "mode", mode)
    end
    for _, hook in ipairs(_G._rfo_mode_hooks) do
        local ok, err = pcall(hook, id, name, mode)
        if not ok then
            rfo.log("[CharSelect] a mode hook failed: " .. tostring(err))
        end
    end
end

local function inside(box, x, y, margin)
    return x >= box[1] - margin and x <= box[3] + margin and y >= box[2] - margin and y <= box[4] + margin
end

-- The area for someone who starts at a spot that is not one of the places.
local function zone_at(at)
    for _, z in ipairs(ZONES) do
        if inside(z.box, at.x, at.y, 0) then
            return z
        end
    end
    local x, y = math.floor(at.x + 0.5), math.floor(at.y + 0.5)
    return {
        name = "منطقة القتال", home = { x = at.x, y = at.y, z = at.z },
        box = { x - AROUND_M, y - AROUND_M, x + AROUND_M, y + AROUND_M },
    }
end

-- Players in PvP stay in the area of the place they picked. Their own game holds them at its edge; this brings back
-- whoever got out all the same: thrown out, on an older bridge, or cheating.
local OUTSIDE_M, OUTSIDE_MS = 5, 3000
local ARRIVE_MS = 12000 -- the way down from the arrival screen, streaming included
local held = {}         -- id -> { zone, check_ms, out_ms }
-- id -> { x, y, z, until_ms }: where the arrival screen has just sent someone, until their own game has put them there.
local sent_to = {}
local THERE_M = 50

local function hold(id, zone)
    held[id] = zone and { zone = zone, check_ms = rfo.now_ms() + ARRIVE_MS } or nil
    if _G._rfo_tell then
        _G._rfo_tell(id, "area", zone and zone.name)
    end
    rfo.emit_client(id, "pvp:zone", zone and (table.concat(zone.box, "|") .. "|" .. zone.name) or "")
end

-- For the other resources: nil outside PvP.
_G._rfo_zone_of = function(id)
    return held[id] and held[id].zone
end

-- An admin has put a player somewhere: that is where they fight from now on, if it is not their area anyway.
_G._rfo_zone_moved = function(id, x, y, z)
    if held[id] and not inside(held[id].zone.box, x, y, 0) then
        hold(id, zone_at({ x = x, y = y, z = z }))
    end
end

rfo.on_tick(function(now_ms)
    -- Whoever stays at their own spot: the area is drawn as soon as the server knows where that is.
    for id, mode in pairs(mode_of) do
        local p = mode == "pvp" and not held[id] and rfo.get_player(id) or nil
        if p and (math.abs(p.x) > 1.0 or math.abs(p.y) > 1.0) then
            hold(id, zone_at(p))
        end
    end
    for id, h in pairs(held) do
        local p = now_ms >= h.check_ms and rfo.get_player(id) or nil
        if not p or inside(h.zone.box, p.x, p.y, OUTSIDE_M) then
            h.out_ms = nil
        elseif not h.out_ms then
            h.out_ms = now_ms
        elseif now_ms - h.out_ms >= OUTSIDE_MS then
            local home = h.zone.home
            h.out_ms, h.check_ms = nil, now_ms + 5000
            rfo.log(string.format("[Zone] %s was outside at (%.0f, %.0f), brought back", p.name, p.x, p.y))
            rfo.emit_client(id, "pvp:back", string.format("%.2f|%.2f|%.2f", home.x, home.y, home.z))
        end
    end
    for id, to in pairs(sent_to) do
        local p = rfo.get_player(id)
        if now_ms >= to.until_ms or (p and math.abs(p.x - to.x) < THERE_M and math.abs(p.y - to.y) < THERE_M) then
            sent_to[id] = nil
        end
    end
end)

rfo.on_leave(function(id, name)
    held[id] = nil
    sent_to[id] = nil
    set_mode(id, name, nil)
end)

rfo.on_net("char:query_saved", function(id, name, _payload)
    local saved_hash = rfo.kv_get("char:model:" .. name) or ""
    local saved_label = rfo.kv_get("char:label:" .. name) or ""
    rfo.emit_client(id, "char:saved_model", saved_hash .. "|" .. saved_label)
    rfo.emit_client(id, "char:places", places_payload)
    rfo.emit_client(id, "char:zones", zones_payload)
    rfo.emit_client(id, "char:last_mode", rfo.kv_get("char:mode:" .. name) or "")
end)

-- Someone who stands in the world, still choosing or not, or is on the way down. Two friends who pick each other at the
-- same time would otherwise change places.
local function friend_at(id, asker)
    local p = id ~= asker and rfo.get_player(id) or nil
    local to = p and sent_to[id]
    if to then
        return { id = id, name = p.name, x = to.x, y = to.y, z = to.z }
    end
    if p and (math.abs(p.x) > 1.0 or math.abs(p.y) > 1.0) then
        return p
    end
    return nil
end

-- "mode|place": the client names what was picked, the server decides where that is. An empty place in the answer
-- means the player stays where they are.
rfo.on_net("char:arrive", function(id, name, payload)
    local p = split_pipe(payload)
    local mode, place = p[1], p[2] or ""
    if mode ~= "story" and mode ~= "pvp" then
        return
    end
    local where, at = "their saved spot", nil
    local friend = friend_at(place:match("^friend:(.+)$") or "", id)
    if friend then
        where, at = "next to " .. friend.name, { x = friend.x + 2.4, y = friend.y + 2.4, z = friend.z + 0.55 }
    end
    local zone = friend and _G._rfo_zone_of(friend.id) or nil
    for _, spot in ipairs(PLACES) do
        if spot.id == place then
            where, at = spot.id, spot
        end
    end
    if mode == "pvp" and not zone and at then
        zone = zone_at(at)
    end
    set_mode(id, name, mode)
    hold(id, mode == "pvp" and zone or nil)
    sent_to[id] = at and { x = at.x, y = at.y, z = at.z, until_ms = rfo.now_ms() + ARRIVE_MS } or nil
    rfo.kv_set("char:mode:" .. name, mode)
    rfo.log(string.format("[Arrival] %s chose %s at %s", name, mode, where))
    rfo.emit_client(id, "char:go", at and string.format("%s|%.2f|%.2f|%.2f", mode, at.x, at.y, at.z) or mode)
end)

-- Saved looks, newest first, one per character, in the clothing sync's form ("2|model|...").
local MAX_LOOKS = 13 -- one for every character of client/select.lua

local function look_model(look)
    return tonumber((look:match("^2|(%x+)|") or ""), 16)
end

local function looks_of(name)
    local out = {}
    for look in (rfo.kv_get("char:looks:" .. name) or ""):gmatch("[^;]+") do
        out[#out + 1] = look
    end
    return out
end

-- Empty when nothing is saved: the design page waits for the answer.
local function send_look(id, name, model)
    local want = tonumber(model)
    for _, look in ipairs(looks_of(name)) do
        if want and look_model(look) == want then
            rfo.emit_client(id, "char:look", look)
            return
        end
    end
    rfo.emit_client(id, "char:look", "")
end

-- The label goes to every player.
local MAX_LABEL = 40 -- characters

local function clean_label(s)
    s = s:gsub("%c", " ")
    local rest = utf8.offset(s, MAX_LABEL + 1)
    return rest and s:sub(1, rest - 1) or s
end

-- "model|label", and "|fix" after it when the chosen character did not load and the player stays who they were.
rfo.on_net("char:confirm_spawn", function(id, name, payload)
    local p = split_pipe(payload)
    local mhash = p[1] or ""
    local mlabel = clean_label(p[2] or "Character")
    if mhash ~= "" then
        rfo.kv_set("char:model:" .. name, mhash)
        rfo.kv_set("char:label:" .. name, mlabel)
    end
    rfo.log(string.format("[CharSelect] %s plays as '%s' (%s)", name, mlabel, mhash))
    if _G._rfo_tell then
        _G._rfo_tell(id, "char", mlabel)
    end
    if p[3] ~= "fix" then
        send_look(id, name, mhash)
    end
end)

rfo.on_net("char:save_look", function(_id, name, payload)
    if type(payload) ~= "string" or not (_G._rfo_valid_clothes and _G._rfo_valid_clothes(payload)) then
        return
    end
    local kept = { payload }
    for _, look in ipairs(looks_of(name)) do
        if #kept < MAX_LOOKS and look_model(look) ~= look_model(payload) then
            kept[#kept + 1] = look
        end
    end
    rfo.kv_set("char:looks:" .. name, table.concat(kept, ";"))
    rfo.log(string.format("[CharDesign] %s saved a look for %s", name, look_model(payload) or "?"))
end)

-- resources/player_radar/client/radar.lua
-- CLIENT-SIDE ONLY: Live GTA VI Map Blips for Friends + Real-Time Ping HUD + Same-Map Auto-Meetup + Friend Teleport
assert(rfo.side == "client", "player_radar/client/radar.lua must run on client")

rfo_ui.bind("meetup", "انتقال لصديق", 0x76) -- F7
local prev_down = false
local announced_world = false
local blips = {} -- peer_id -> blip_handle
local T = rfo_ui
local C = T.c

-- As far from the right edge as the menus are from the left one.
local X, Y, W = 0.780, 0.024, 0.206
local CUT, HEAD_H, ROW_H, MORE_H, HINTS_H, AREA_H, END_H = 0.024, 0.036, 0.0275, 0.022, 0.028, 0.036, 0.005
local MAX_ROWS = 5
local HINTS_MS = 40000
local hints_until, known = 0, -1
local came, last_came = {}, 0

-- `text` may have a second line.
local function show_toast(text, kind)
    local msg, sub = text:match("^([^\n]*)\n?(.*)$")
    T.toast("radar", msg, kind or "info", 3500, sub ~= "" and sub or nil, "people")
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch(s or "", "([^|]+)") do
        out[#out + 1] = part
    end
    return out
end

rfo.on_net("radar:toast", function(msg)
    show_toast(msg)
end)

rfo.on_net("radar:meetup_coords", function(payload)
    local parts = split_pipe(payload)
    local tx = tonumber(parts[1])
    local ty = tonumber(parts[2])
    local tz = tonumber(parts[3])
    local fname = parts[4] or "صديقك"
    if tx and ty and tz then
        game.teleport(tx, ty, tz)
        show_toast("صرت بجانب " .. fname, "ok")
    end
end)

local function cleanup_stale_blips(seen_map)
    if not (map and map.remove_blip) then
        return
    end
    for pid, bh in pairs(blips) do
        if not seen_map[pid] then
            if bh and bh ~= 0 then
                map.remove_blip(bh)
            end
            blips[pid] = nil
        end
    end
end

local function update_friend_blips(peers)
    if not (map and map.add_blip and map.move_blip) then
        return
    end
    local seen = {}
    for _, p in ipairs(peers) do
        local in_world = (math.abs(p.x) > 1.0) or (math.abs(p.y) > 1.0)
        if in_world then
            seen[p.id] = true
            local bh = blips[p.id]
            if not bh or bh == 0 then
                bh = map.add_blip(p.x, p.y, p.z, 0)
                if bh and bh ~= 0 then
                    blips[p.id] = bh
                    if map.set_scale then
                        map.set_scale(bh, 1.35)
                    end
                end
            else
                map.move_blip(bh, p.x, p.y, p.z)
            end
        end
    end
    cleanup_stale_blips(seen)
end


-- Who came first stands first, so that nobody's row moves without a reason: the list itself has no order.
local function in_order(peers)
    local list, here = {}, {}
    for i, p in ipairs(peers) do
        list[i], here[p.id] = p, true
        if not came[p.id] then
            last_came = last_came + 1
            came[p.id] = last_came
        end
    end
    for id in pairs(came) do
        if not here[id] then
            came[id] = nil
        end
    end
    table.sort(list, function(a, b) return came[a.id] < came[b.id] end)
    return list
end

-- The keys are shown at first, when somebody comes, and with the pause menu. Otherwise they are known by now.
local function hints_shown(friends)
    local now = rfo.now_ms()
    if T.visible() then
        if friends > known then
            hints_until = now + HINTS_MS
        end
        known = friends
    end
    return friends > 0 and (T.pause_open or now < hints_until)
end

-- In steps, or the number would never stand still.
local function distance(st, p)
    local m = math.sqrt((st.x - p.x) ^ 2 + (st.y - p.y) ^ 2 + (st.z - p.z) ^ 2)
    if m < 10 then
        return "جنبك"
    elseif m < 1000 then
        local step = m < 100 and 5 or 10
        return string.format("%d م", m // step * step)
    end
    return string.format("%.1f كم", m / 1000)
end

-- What a friend is doing. In PvP it only counts who is in the same fight; the story has no place there.
-- `against`: id -> true for those who fight in the own area.
local function doing(p, against)
    if _G._rfo_mode ~= "pvp" or T.live(p.id, "state") == "down" then
        return T.doing(p.id)
    elseif against[p.id] then
        return "ضدك", C.danger
    elseif T.live(p.id, "mode") ~= "pvp" then
        return "خارج القتال", C.muted
    end
    return T.live(p.id, "area") or "PvP", C.muted
end

local function ping_color(ping)
    return ping <= 0 and C.muted or ping < 80 and C.ok or ping < 160 and C.warn or C.danger
end

-- `text` and `color`: what this friend is doing.
local function draw_friend(p, y, st, speaking, last, text, color)
    local right, left = X + W - T.pad, X + T.pad
    local ping = p.ping_ms or 0
    local at = left + T.icon("signal", left + 0.0040, y, ROW_H, 0.0130, ping_color(ping))
    if at == left then
        local s = ping > 0 and tostring(ping) or "?"
        T.label(s, left, y, ROW_H, T.size.tiny, ping_color(ping), 0, T.font.number)
        at = left + T.width(s, T.size.tiny, T.font.number)
    end

    local in_world = math.abs(p.x) > 1.0 or math.abs(p.y) > 1.0
    local where = in_world and distance(st, p) or "خارج الماب"
    at = at + 0.005
    T.label(where, at, y, ROW_H, T.size.tiny, in_world and C.muted or C.warn, 0)
    at = at + T.width(where, T.size.tiny) + 0.005
    if in_world and p.in_vehicle then
        local w = T.icon("car", at + 0.004, y, ROW_H, 0.0135, C.muted)
        if w == 0 then
            T.label("مركبة", at, y, ROW_H, T.size.tiny, C.muted, 0)
            w = T.width("مركبة", T.size.tiny)
        end
        at = at + w + 0.004
    end

    if not speaking then
        T.slant(right - 0.0065, y + 0.0095, 0.0050, ROW_H - 0.0190, color or C.muted)
    elseif T.icon("mic", right - 0.0040, y, ROW_H, 0.0145, C.ok) == 0 then
        T.slant(right - 0.0065, y + 0.0060, 0.0050, ROW_H - 0.0120, C.ok)
    end
    right = right - 0.0125
    local name = T.fit(p.name, math.max(0.050, right - at - (text and 0.040 or 0)), T.size.small)
    T.label(name, right, y, ROW_H, T.size.small, C.text, 2)
    right = right - T.width(name, T.size.small) - 0.006
    if text then
        -- Rather without the area than with half of its name.
        if T.width(text, T.size.tiny) > right - at then
            text = T.fit(text:match("^(.-) • ") or text, right - at, T.size.tiny)
        end
        T.label(text, right, y, ROW_H, T.size.tiny, color, 2)
    end

    -- The line under the row is the health, as soon as some is missing.
    local health = in_world and math.max(0, math.min(1, (p.health or 100) / 100)) or 1
    if health < 0.95 then
        T.meter(X + T.pad, y + ROW_H - 0.0020, W - 2 * T.pad, 0.0022, health,
            T.faint(health > 0.5 and C.ok or health > 0.25 and C.warn or C.danger, 0.8), T.faint(C.line, 0.7))
    elseif not last then
        T.line(X + T.pad, y + ROW_H - 0.0010, W - 2 * T.pad, T.faint(C.line, 0.7))
    end
end

-- `everyone`: the server lets everyone fight everyone.
local function draw_head(players, everyone, fighting)
    local right, left = X + W - T.pad, X + T.pad
    T.icon("people", right - 0.0040, Y, HEAD_H, 0.0165, C.title)
    right = right - 0.0125
    local s = "المتصلون: " .. players
    T.label(s, right, Y, HEAD_H, T.size.small, C.title, 2)
    T.tag(everyone and "PvP للكل" or fighting and "PvP" or "تعاوني", right - T.width(s, T.size.small) - 0.006, Y + 0.0085,
        HEAD_H - 0.0160, fighting and C.danger or C.ok)
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    local at = left + T.icon("signal", left + 0.0040, Y, HEAD_H, 0.0130, ping_color(ping)) + 0.005
    T.label(ping > 0 and ping .. " ms" or "?", at, Y, HEAD_H, T.size.tiny, C.muted, 0, T.font.number)
end

-- In PvP the place under the list belongs to the area, with how many fight in it. Without `names` the server has not
-- said yet which one it is.
local function draw_area(names, area, y)
    local right = X + W - T.pad
    local note = not names and "نحدد منطقتك" or #names > 0 and #names + 1 .. " يقاتلون" or "ما فيه غيرك"
    T.begin("radar/area", "right")
    T.panel(X, y, W, AREA_H, C.danger, CUT * 0.7)
    T.icon("target", right - 0.0040, y, AREA_H, 0.0165, C.danger)
    T.label(area or "PvP", right - 0.0125, y, AREA_H, T.size.small, C.title, 2)
    T.label(note, X + T.pad, y, AREA_H, T.size.tiny, C.muted, 0)
    T.finish()
end

local function draw_radar_hud(st, peers)
    local everyone = T.live("*", "pvp") == "1"
    local fighting = everyone or _G._rfo_mode == "pvp"
    local friends = in_order(peers)
    local rows = math.min(#friends, MAX_ROWS)
    local more = #friends - rows
    local hints_h = T.ease("radar/hints", hints_shown(#friends) and HINTS_H or 0)
    local h = T.ease("radar/h", HEAD_H + rows * ROW_H + (more > 0 and MORE_H or 0) + (rows > 0 and END_H or 0)) + hints_h
    local speaking = {}
    for _, s in ipairs(mic and mic.speaking() or {}) do
        speaking[s.id] = true
    end
    local names, area, against
    if _G._rfo_mode == "pvp" and _G._rfo_fighters then
        names, area, against = _G._rfo_fighters()
    end

    T.begin("radar", "right")
    T.panel(X, Y, W, h, fighting and C.danger or nil, math.min(CUT, h * 0.45))
    T.clip_in(X, Y, W, h)
    draw_head(#friends + 1, everyone, fighting)
    for i = 1, rows do
        local p = friends[i]
        draw_friend(p, Y + HEAD_H + (T.ease("radar/" .. p.id, i) - 1) * ROW_H, st, speaking[p.id], i == #friends and hints_h == 0,
            doing(p, against or {}))
    end
    local y = Y + HEAD_H + rows * ROW_H
    if more > 0 then
        T.label(string.format("و %d غيرهم", more), X + W - T.pad - 0.0125, y, MORE_H, T.size.tiny, C.muted, 2)
        y = y + MORE_H
    end
    if hints_h > 0 then
        -- In PvP nobody leaves their area with the first key.
        local list = { { T.key_name("character"), "الشخصية" }, { T.key_name("emote"), "تمرين" } }
        if _G._rfo_mode ~= "pvp" then
            table.insert(list, 1, { T.key_name("meetup"), "انتقال لصديق" })
        end
        T.hints(list, X + T.pad, y + 0.0050, W - 2 * T.pad, 1)
    end
    T.clip_out()
    T.finish()

    T.radar_bottom = Y + h
    T.hud_bottom = T.radar_bottom
    if _G._rfo_mode == "pvp" then
        draw_area(names, area, T.radar_bottom + 0.008)
        T.hud_bottom = T.radar_bottom + 0.008 + AREA_H
    end
end

rfo.on_tick(function()
    T.hud_bottom = nil
    local st = game.state()
    if not st.valid then
        return
    end

    -- Wait until player confirms Pre-Spawn Character Selection before announcing world entry
    if not announced_world and (_G._rfo_char_spawn_done ~= false) and rfo.is_connected() and (math.abs(st.x) > 1.0 or math.abs(st.y) > 1.0) then
        announced_world = true
        local mode = _G._rfo_spawn_mode
        rfo.emit_server("radar:entered_world", (mode and mode ~= "friends") and "no_meetup" or "")
    end

    local peers = rfo.get_peers()
    update_friend_blips(peers)
    -- Also under the pages, or a tap there would count when they are gone: bridges before 0.3.0 keep it until it is read.
    local down = input.is_focused() and input.is_key_down(T.key("meetup"))
    local pressed = down and not prev_down
    prev_down = down
    if T.arrival_open or T.page_open == "design" or T.page_open == "loadout" then
        return
    end
    draw_radar_hud(st, peers)

    if pressed and not T.selector_open then
        if #peers == 0 then
            show_toast("ما فيه أحد معك في السيرفر", "warn")
        else
            rfo.emit_server("radar:request_meetup", "")
        end
    end
end)

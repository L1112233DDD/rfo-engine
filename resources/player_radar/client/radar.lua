-- resources/player_radar/client/radar.lua
-- CLIENT-SIDE ONLY: Live GTA VI Map Blips for Friends + Real-Time Ping HUD + Same-Map Auto-Meetup + F7 Friend Teleport
assert(rfo.side == "client", "player_radar/client/radar.lua must run on client")

local VK_F7 = 0x76
local prev_f7 = false
local announced_world = false
local blips = {} -- peer_id -> blip_handle
local T = rfo_ui
local C = T.c
local MAX_ROWS = 5

local function show_toast(msg)
    T.toast("radar", msg, "ok", 3500)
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
        show_toast("تم نقلك في نفس الماب بجانب: " .. fname)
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

local function draw_radar_hud(st, peers)
    local my_ping = (rfo.get_ping and rfo.get_ping()) or 0
    local pvp_on = (game.is_pvp and game.is_pvp()) or false

    local bx, by, bw = 0.775, 0.022, 0.213
    local rows = math.min(#peers, MAX_ROWS)
    local more = #peers - rows
    local bh = 0.034
    if rows > 0 then
        bh = 0.034 + rows * 0.024 + ((more > 0) and 0.020 or 0) + 0.056
    end
    local rx = bx + bw - T.pad
    local lx = bx + T.pad
    T.radar_bottom = by + bh

    T.panel(bx, by, bw, bh, pvp_on and C.danger or C.ok)
    T.text(string.format("المتصلون: %d • %s", #peers + 1, pvp_on and "PvP مفعل" or "تعاوني"),
        rx, by + 0.010, T.size.small, pvp_on and C.danger or C.ok, 2)
    T.text((my_ping > 0) and string.format("%d ms", my_ping) or "...", lx, by + 0.010, T.size.small, C.muted, 0)

    if rows == 0 then
        return
    end

    for i = 1, rows do
        local p = peers[i]
        local ry = by + 0.034 + (i - 1) * 0.024
        local in_world = (math.abs(p.x) > 1.0) or (math.abs(p.y) > 1.0)
        local info, col = "خارج الماب", C.warn
        if in_world then
            local dx, dy, dz = st.x - p.x, st.y - p.y, st.z - p.z
            info = string.format("%.0f م • %s", math.sqrt(dx * dx + dy * dy + dz * dz), p.in_vehicle and "مركبة" or "راجل")
            col = C.text
        end
        ui.draw_rect(bx, ry - 0.003, bw, 0.0010, C.line)
        T.text(T.clip(p.name, 16), rx, ry, T.size.small, col, 2)
        if p.ping_ms and p.ping_ms > 0 then
            info = info .. string.format(" • %d ms", p.ping_ms)
        end
        T.text(info, lx, ry, T.size.tiny, C.muted, 0)
    end

    local y = by + 0.034 + rows * 0.024
    if more > 0 then
        T.text(string.format("+%d لاعبين آخرين", more), rx, y, T.size.tiny, C.muted, 2)
        y = y + 0.020
    end
    T.hints({ { "F7", "انتقال لصديق" }, { "F9", "الشخصية" }, { "F5", "تمرين" } }, lx, y + 0.004, bw - 2 * T.pad, 2)
end

rfo.on_tick(function()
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
    draw_radar_hud(st, peers)

    local f7_down = input.is_focused() and input.is_key_down(VK_F7)
    if f7_down and not prev_f7 then
        if #peers == 0 then
            show_toast("لا يوجد لاعب آخر متصل حالياً في السيرفر")
        else
            rfo.emit_server("radar:request_meetup", "")
        end
    end
    prev_f7 = f7_down
end)

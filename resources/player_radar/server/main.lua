-- resources/player_radar/server/main.lua
-- SERVER-SIDE ONLY: Synchronizes Friends into the Same Map Location & Coordinates Radar Blips
assert(rfo.side == "server", "player_radar/server/main.lua must run on server")

local world_players = {} -- id -> { name = string }

local function split_pipe(s)
    local out = {}
    for part in string.gmatch(s or "", "([^|]+)") do
        out[#out + 1] = part
    end
    return out
end

local function is_valid_world_pos(st)
    if not st then return false end
    return (math.abs(st.x or 0) > 1.0) or (math.abs(st.y or 0) > 1.0)
end

-- Find first other player who is actively inside the 3D Leonida map
local function find_active_friend(exclude_id)
    for pid, info in pairs(world_players) do
        if pid ~= exclude_id then
            local live = rfo.get_player(pid)
            if is_valid_world_pos(live) then
                return live
            end
        end
    end
    return nil
end

rfo.log("Resource [player_radar] loaded (Map Blips + Auto Same-Map Spawn + F7 Friend Teleport)")

rfo.on_leave(function(id, _name)
    world_players[id] = nil
end)

-- Fired once a player actually enters Story Mode 3D world via VODKA (ViceHook active)
rfo.on_net("radar:entered_world", function(player_id, player_name, payload)
    world_players[player_id] = { name = player_name }
    -- The player picked a fixed spawn point; do not move them next to a friend.
    if payload == "no_meetup" then
        return
    end

    local host_friend = find_active_friend(player_id)
    if host_friend then
        local tx = host_friend.x + 2.4
        local ty = host_friend.y + 2.4
        local tz = host_friend.z + 0.55
        rfo.log(string.format(
            "[Radar] Auto-spawning %s next to %s at (%.1f, %.1f, %.1f)",
            player_name, host_friend.name, tx, ty, tz
        ))
        rfo.emit_client(
            player_id,
            "radar:meetup_coords",
            string.format("%.2f|%.2f|%.2f|%s", tx, ty, tz, host_friend.name)
        )
        rfo.emit_client(
            host_friend.id,
            "radar:toast",
            "انضم صديقك " .. player_name .. " معك في نفس الموقع وعلى الخريطة!"
        )
    else
        rfo.log(string.format("[Radar] %s is first player active in 3D map", player_name))
    end
end)

-- Fired when ANY player presses F7 to teleport directly next to their online friend
rfo.on_net("radar:request_meetup", function(player_id, player_name, _payload)
    world_players[player_id] = { name = player_name }
    local friend = find_active_friend(player_id)
    if not friend then
        rfo.emit_client(
            player_id,
            "radar:toast",
            "صديقك لم يدخل الماب عبر VODKA بعد (إحداثياته 0,0)"
        )
        return
    end

    local tx = friend.x + 2.2
    local ty = friend.y + 2.2
    local tz = friend.z + 0.55
    rfo.log(string.format("[Radar] %s pressed F7 -> teleported to %s", player_name, friend.name))
    rfo.emit_client(
        player_id,
        "radar:meetup_coords",
        string.format("%.2f|%.2f|%.2f|%s", tx, ty, tz, friend.name)
    )
    rfo.emit_client(
        friend.id,
        "radar:toast",
        "انتقل صديقك " .. player_name .. " إلى موقعك!"
    )
end)

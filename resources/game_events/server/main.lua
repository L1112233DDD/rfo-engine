-- resources/game_events/server/main.lua
-- SERVER-SIDE ONLY: Master GTA VI Gameplay Event Controller & 5-Second Downed/Respawn Authority
assert(rfo.side == "server", "game_events/server/main.lua must run on server")

local DOWNED_DURATION_MS = 5000 -- 5.0 seconds downed on ground with grayscale screen before respawn
local SAFE_AFTER_SPAWN_MS = 4000 -- no player damage this long after a respawn, an arrival or a change of mode
local CHOOSING_MS = 60000 -- the same on a first visit, while the character page holds the player still, at the longest
local SAFE_AGAIN_MS = 12000 -- another arrival or change of mode sooner than this does not protect again
local STORY_OUT_MS = 5000 -- a death or arrest in the story sooner than this after the last one is not told

-- Verified safe land points across Leonida / Vice City (used if player drowns in water or falls under map)
local SAFE_LAND_SPAWNS = {
    { name = "منزل جيسون • كي لينتو",          x = -2339.1, y = -5535.5, z = 3.2 },
    { name = "شاطئ أوشن بيتش",                 x =  1941.1, y =  1154.6, z = 5.0 },
    { name = "نزل سانلايت • أوشن بيتش",        x =  1914.6, y =   414.8, z = 7.0 },
    { name = "وسط فايس سيتي",                  x = -1778.3, y =  -513.0, z = 4.0 },
    { name = "غراند ماجستيك • تيكيستا",        x = -1077.5, y = -1303.6, z = 3.8 },
    { name = "نزل بيغ داي • أمبروزيا",         x = -2787.8, y =  4520.2, z = 23.8 },
    { name = "نزل إيزي إن • بورت غيلهورن",     x = -6105.7, y =  4371.8, z = 16.3 },
    { name = "جزيرة بلازا • واتسون باي",       x = -5141.3, y = -3120.5, z = 3.8 },
}

-- Per-player authoritative gameplay state tracked on the server
local pstate = {}
local pvp_enabled = (rfo.kv_get("server:pvp") == "1")
local last_hit_ms = {} -- attacker..victim -> ms cooldown

local function ensure_player(id, name)
    local p = pstate[id]
    if not p then
        p = {
            id = id,
            name = name,
            downed = false,
            respawn_at = 0,
            death_x = 0.0,
            death_y = 0.0,
            death_z = 3.0,
            death_cause = "Unknown",
            deaths = 0,
            respawns = 0,
            weapon = "Unarmed",
            vehicle = "None",
            wanted = 0,
            env_state = "normal",
            safe_until = 0,
            safe_again = 0, -- when an arrival protects again
            settled = false, -- has picked a character
        }
        pstate[id] = p
    else
        p.name = name
    end
    return p
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch(s or "", "([^|]+)") do
        out[#out + 1] = part
    end
    return out
end

-- Cuts to at most `max` bytes without splitting a UTF-8 sequence (a split one cannot be sent).
local function clip(s, max)
    if #s <= max then return s end
    local n = max
    while n > 0 and s:byte(n + 1) >= 128 and s:byte(n + 1) < 192 do
        n = n - 1
    end
    return s:sub(1, n)
end

local function nearest_safe_land(x, y)
    local best = SAFE_LAND_SPAWNS[1]
    local best_d2 = 1e18
    for _, sp in ipairs(SAFE_LAND_SPAWNS) do
        local dx = x - sp.x
        local dy = y - sp.y
        local d2 = dx * dx + dy * dy
        if d2 < best_d2 then
            best_d2 = d2
            best = sp
        end
    end
    return best
end

rfo.log("Resource [game_events] v2 loaded (All GTA VI Events + Grayscale 5s Downed Respawn)")

local function in_pvp(id)
    return _G._rfo_mode_of ~= nil and _G._rfo_mode_of(id) == "pvp"
end

-- The admin switch opens fire for everyone; otherwise both players must have picked the PvP mode.
local function may_hurt(a, b)
    return pvp_enabled or (in_pvp(a) and in_pvp(b))
end

-- Who this player can fight: "*" is everyone. Goes out before the switch, so nobody is a target by accident.
local function send_pvp(id)
    local targets = "*"
    if not pvp_enabled then
        local ids = {}
        for pid, _ in pairs(pstate) do
            if pid ~= id and in_pvp(pid) then
                ids[#ids + 1] = pid
            end
        end
        table.sort(ids)
        targets = table.concat(ids, ",")
    end
    rfo.emit_client(id, "pvp:players", targets)
    rfo.emit_client(id, "pvp:state", (pvp_enabled or in_pvp(id)) and "1" or "0")
end

local function send_pvp_to_all()
    for id, _ in pairs(pstate) do
        send_pvp(id)
    end
end

rfo.on_join(function(id, name)
    ensure_player(id, name)
    send_pvp(id)
end)

rfo.on_net("pvp:query", function(id, name, _payload)
    ensure_player(id, name)
    send_pvp(id)
end)

-- Whoever arrives over and over, or right after opening fire, would never be a target.
local function protect_arrival(p)
    local now = rfo.now_ms()
    if now >= p.safe_again then
        p.safe_until, p.safe_again = now + SAFE_AFTER_SPAWN_MS, now + SAFE_AGAIN_MS
    end
end

if _G._rfo_mode_hooks then
    _G._rfo_mode_hooks[#_G._rfo_mode_hooks + 1] = function(id, name, mode)
        if mode then
            protect_arrival(ensure_player(id, name))
        end
        send_pvp_to_all()
        if mode == "pvp" then
            rfo.emit_all_clients("pvp:banner", name .. " دخل طور PvP")
        end
    end
end

-- After char_select's own handler (resources load by name), so the mode is already the new one.
rfo.on_net("char:arrive", function(id, name, payload)
    if in_pvp(id) and tostring(payload):find("^pvp|") then
        local p = ensure_player(id, name)
        if p.armed then
            protect_arrival(p)
        else -- one minute in all, however often they go back to the arrival screen
            p.choosing_until = p.choosing_until or rfo.now_ms() + CHOOSING_MS
            p.safe_until = math.max(p.safe_until, p.choosing_until)
        end
    end
end)

rfo.on_net("char:confirm_spawn", function(id, name, _payload)
    local p = ensure_player(id, name)
    if not p.settled then
        p.settled = true
        -- In PvP the weapons page comes next and holds them still: the short protection begins once they are armed.
        if not in_pvp(id) or p.armed then
            p.safe_until = rfo.now_ms() + SAFE_AFTER_SPAWN_MS
        end
    end
end)

rfo.on_net("pvp:armed", function(id, name, _payload)
    local p = ensure_player(id, name)
    if not p.armed and in_pvp(id) then
        p.armed = true
        p.safe_until = rfo.now_ms() + SAFE_AFTER_SPAWN_MS -- once, however long the choice took
    end
end)

rfo.on_net("pvp:toggle", function(id, name, _payload)
    if rfo.get_role(id) ~= "admin" then
        return
    end
    pvp_enabled = not pvp_enabled
    rfo.kv_set("server:pvp", pvp_enabled and "1" or "0")
    rfo.log(string.format("[PvP] Admin %s toggled Server PvP -> %s", name, tostring(pvp_enabled)))
    send_pvp_to_all()
    rfo.emit_all_clients(
        "pvp:banner",
        pvp_enabled
            and ("قام المشرف " .. name .. " بتفعيل وضع القتال بين اللاعبين (PvP)!")
            or ("قام المشرف " .. name .. " بتعطيل وضع PvP (وضع تعاوني آمن)")
    )
end)

rfo.on_net("pvp:hit", function(attacker_id, attacker_name, payload)
    local attacker_p = ensure_player(attacker_id, attacker_name)
    if attacker_p.downed then
        return
    end
    local parts = split_pipe(payload)
    local victim_id = parts[1] or ""
    local dmg = tonumber(parts[2]) or 15.0
    local weap = parts[3] or "0x0"
    if victim_id == "" or victim_id == attacker_id then
        return
    end
    local victim_p = pstate[victim_id]
    if not victim_p or victim_p.downed or not may_hurt(attacker_id, victim_id) then
        return
    end
    -- Authoritative server-side 3D distance & liveness validation against remote PvP spoofing!
    local att_live = rfo.get_player(attacker_id)
    local vic_live = rfo.get_player(victim_id)
    if not att_live or not vic_live then
        return
    end
    local att_in_map = (math.abs(att_live.x or 0) > 1.0) or (math.abs(att_live.y or 0) > 1.0)
    local vic_in_map = (math.abs(vic_live.x or 0) > 1.0) or (math.abs(vic_live.y or 0) > 1.0)
    if not att_in_map or not vic_in_map or (att_live.health or 0) <= 0.5 then
        return
    end
    local dx = att_live.x - vic_live.x
    local dy = att_live.y - vic_live.y
    local dz = att_live.z - vic_live.z
    local dist = math.sqrt(dx * dx + dy * dy + dz * dz)
    local is_melee = (not att_live.in_vehicle) and (weap == "0x0" or weap == "0x5595784F" or weap == "0xA2719263")
    local max_dist = is_melee and 14.0 or 380.0
    if dist > max_dist then
        return
    end
    local now = rfo.now_ms()
    -- Opening fire gives up the attacker's own protection.
    attacker_p.safe_until, attacker_p.settled, attacker_p.armed = 0, true, true
    if now < victim_p.safe_until then
        return
    end
    local key = attacker_id .. "->" .. victim_id
    if last_hit_ms[key] and (now - last_hit_ms[key] < 95) then
        return
    end
    last_hit_ms[key] = now
    local max_dmg = is_melee and 45.0 or 100.0
    dmg = math.max(5.0, math.min(max_dmg, dmg))
    rfo.log(string.format("[PvP] %s hit %s (-%.0f%% HP, dist=%.1fm, weapon=%s)", attacker_name, victim_p.name, dmg, dist, weap))
    rfo.emit_client(victim_id, "pvp:take_damage", string.format("%.1f|%s", dmg, attacker_name))
end)

rfo.on_leave(function(id, _name)
    pstate[id] = nil
    local prefix = id .. "->"
    local suffix = "->" .. id
    for k, _ in pairs(last_hit_ms) do
        if string.sub(k, 1, #prefix) == prefix or string.sub(k, -#suffix) == suffix then
            last_hit_ms[k] = nil
        end
    end
end)

-- 1. Initial World Spawn & Post-Death Respawn Confirmation
rfo.on_net("events:player_spawned", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    local z = tonumber(parts[3]) or 0.0
    p.downed = false
    p.respawns = p.respawns + 1
    rfo.log(string.format("[Event:Spawn] %s spawned in world at (%.1f, %.1f, %.1f)", player_name, x, y, z))
end)

rfo.on_net("events:player_respawned", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    local z = tonumber(parts[3]) or 0.0
    local spot = parts[4] or "Ground"
    p.respawns = p.respawns + 1
    rfo.log(string.format("[Event:RespawnConfirmed] %s active at %s (%.1f, %.1f, %.1f) | Total Respawns: %d", player_name, spot, x, y, z, p.respawns))
end)

-- 2. Player Died -> Server locks 5-Second Downed Timer
rfo.on_net("events:player_died", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    if p.downed then
        return
    end

    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    local z = tonumber(parts[3]) or 3.0
    local cause_hash = parts[4] or "0x0"
    local in_veh = (parts[5] == "1")
    local cause_label = clip(parts[6] or (in_veh and "حادث مركبة" or "إصابة قاتلة"), 120)

    local now = rfo.now_ms()
    p.downed = true
    p.respawn_at = now + DOWNED_DURATION_MS
    p.death_x = x
    p.death_y = y
    p.death_z = z
    p.death_cause = cause_label
    p.deaths = p.deaths + 1

    rfo.log(string.format(
        "[Event:Death] %s DOWNED (%s [%s] | deaths=%d) -> Respawn in %.1fs",
        player_name, cause_label, cause_hash, p.deaths, DOWNED_DURATION_MS / 1000.0
    ))

    rfo.emit_client(player_id, "events:downed_ack", string.format("%d|%s", DOWNED_DURATION_MS, cause_label))
    rfo.emit_all_clients("events:killfeed", string.format("%s طاح\n%s", player_name, cause_label)) -- who, and why
end)

-- In the story the game itself brings the player back; the others are only told.
rfo.on_net("events:story_out", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local now = rfo.now_ms()
    if in_pvp(player_id) or (p.story_out_ms and now - p.story_out_ms < STORY_OUT_MS) then
        return
    end
    p.story_out_ms = now
    local parts = split_pipe(payload)
    if parts[1] == "arrested" then
        rfo.log(string.format("[Event:Arrest] %s busted by police in the story", player_name))
        rfo.emit_all_clients("events:killfeed", string.format("%s مسكته الشرطة", player_name))
    else
        p.deaths = p.deaths + 1
        rfo.log(string.format("[Event:Death] %s died in the story (%s | deaths=%d)", player_name, clip(parts[2] or "", 120), p.deaths))
        rfo.emit_all_clients("events:killfeed", string.format("%s مات\n%s", player_name, clip(parts[2] or "", 120)))
    end
end)

local function cancel_downed(player_id)
    local p = pstate[player_id]
    if not p or not p.downed then
        return false
    end
    p.downed = false
    p.respawn_at = 0
    p.safe_until = math.max(p.safe_until, rfo.now_ms() + SAFE_AFTER_SPAWN_MS)
    rfo.emit_client(player_id, "events:clear_downed_ui", "")
    return true
end
_G._rfo_cancel_downed = cancel_downed

-- The server sent heal_fix / safe_respawn / respawn_here to this player. Not a net event: clients cannot trigger it.
rfo.on_admin_revive(function(player_id, kind)
    if kind == "safe_respawn" and _G._rfo_zone_moved then
        -- Where that button puts them; their PvP area goes along, or it would bring them back.
        local home = SAFE_LAND_SPAWNS[1]
        _G._rfo_zone_moved(player_id, home.x, home.y, home.z)
    end
    if cancel_downed(player_id) then
        rfo.log(string.format("[Event:AdminRevive] %s revived by admin action, respawn timer cancelled", pstate[player_id].name))
    end
end)

-- 3. Admin Early Revive Override via F8
rfo.on_net("events:admin_revive", function(player_id, player_name, _payload)
    if rfo.get_role(player_id) ~= "admin" then
        return
    end
    ensure_player(player_id, player_name)
    if cancel_downed(player_id) then
        rfo.log(string.format("[Event:AdminRevive] Admin %s force-revived early", player_name))
    end
end)

-- 4. Damage Events (Combat, Fall, Fire, Crash)
rfo.on_net("events:player_damaged", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    if p.downed then return end
    local parts = split_pipe(payload)
    local loss = tonumber(parts[1]) or 0
    local hp_after = tonumber(parts[2]) or 0
    local source = parts[6] or "Damage"
    if loss >= 12 then
        rfo.log(string.format("[Event:Damage] %s took -%.0f%% (%s) -> HP %.0f%%", player_name, loss, source, hp_after))
    end
end)

-- 5. Weapon & Combat Events (Switch, Fire, Reload, Melee)
rfo.on_net("events:weapon_changed", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local wname = parts[1] or "Unknown Weapon"
    local whash = parts[2] or "0x0"
    p.weapon = wname
    rfo.log(string.format("[Event:Weapon] %s equipped %s (%s)", player_name, wname, whash))
end)

rfo.on_net("events:weapon_fired", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    local z = tonumber(parts[3]) or 0.0
    local wname = parts[4] or p.weapon
    rfo.log(string.format("[Event:Gunfire] %s firing %s at (%.0f, %.0f, %.0f)", player_name, wname, x, y, z))
end)

rfo.on_net("events:weapon_reloading", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local wname = (payload ~= "" and payload) or p.weapon
    rfo.log(string.format("[Event:Reload] %s reloading %s", player_name, wname))
end)

rfo.on_net("events:melee_combat", function(player_id, player_name, payload)
    ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    rfo.log(string.format("[Event:Melee] %s engaged in melee combat at (%.0f, %.0f)", player_name, x, y))
end)

-- 6. Vehicle Events (Enter, Exit/Bailout, Crash, Engine Destroyed, High Speed)
rfo.on_net("events:vehicle_entered", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local model = parts[1] or "0x0"
    local x = tonumber(parts[2]) or 0.0
    local y = tonumber(parts[3]) or 0.0
    local vname = parts[5] or model
    p.vehicle = vname
    rfo.log(string.format("[Event:VehicleEnter] %s entered %s (%s) at (%.0f, %.0f)", player_name, vname, model, x, y))
end)

rfo.on_net("events:vehicle_exited", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local prev = p.vehicle
    p.vehicle = "None"
    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    local spd = tonumber(parts[4]) or 0.0
    if spd >= 45.0 then
        rfo.log(string.format("[Event:VehicleBailout] %s jumped out of %s at %.0f km/h!", player_name, prev, spd))
    else
        rfo.log(string.format("[Event:VehicleExit] %s exited %s at (%.0f, %.0f)", player_name, prev, x, y))
    end
end)

rfo.on_net("events:vehicle_crashed", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local vname = parts[1] or p.vehicle
    local spd = tonumber(parts[2]) or 0.0
    local dmg = tonumber(parts[3]) or 0.0
    local eng_hp = tonumber(parts[4]) or 0.0
    rfo.log(string.format("[Event:VehicleCrash] %s crashed %s at %.0f km/h (-%.0f eng, remaining %.0f)", player_name, vname, spd, dmg, eng_hp))
end)

rfo.on_net("events:vehicle_destroyed", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local vname = parts[1] or p.vehicle
    local x = tonumber(parts[2]) or 0.0
    local y = tonumber(parts[3]) or 0.0
    rfo.log(string.format("[Event:VehicleDestroyed] %s totaled vehicle %s at (%.0f, %.0f)", player_name, vname, x, y))
end)

rfo.on_net("events:high_speed", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local vname = parts[1] or p.vehicle
    local spd = tonumber(parts[2]) or 0.0
    rfo.log(string.format("[Event:HighSpeed] %s reached %.0f km/h in %s", player_name, spd, vname))
end)

-- 7. Environment Events (Water, Diving, On Fire, High Freefall)
rfo.on_net("events:environment", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local kind = parts[1] or "normal"
    local x = tonumber(parts[2]) or 0.0
    local y = tonumber(parts[3]) or 0.0
    local z = tonumber(parts[4]) or 0.0
    p.env_state = kind
    rfo.log(string.format("[Event:Environment] %s -> %s at (%.0f, %.0f, %.1f)", player_name, kind, x, y, z))
end)

-- 8. Police Wanted & Arrest Events
rfo.on_net("events:wanted_changed", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    local parts = split_pipe(payload)
    local old_w = tonumber(parts[1]) or 0
    local new_w = tonumber(parts[2]) or 0
    p.wanted = new_w
    rfo.log(string.format("[Event:Police] %s wanted level: %d -> %d stars", player_name, old_w, new_w))
end)

rfo.on_net("events:player_arrested", function(player_id, player_name, payload)
    local p = ensure_player(player_id, player_name)
    if p.downed then return end
    local parts = split_pipe(payload)
    local x = tonumber(parts[1]) or 0.0
    local y = tonumber(parts[2]) or 0.0
    local z = tonumber(parts[3]) or 3.0

    p.downed = true
    p.respawn_at = rfo.now_ms() + DOWNED_DURATION_MS
    p.death_x = x
    p.death_y = y
    p.death_z = z
    p.death_cause = "انتهت المطاردة"
    rfo.log(string.format("[Event:Arrest] %s busted by police -> Server holding 5.0s before respawn", player_name))
    rfo.emit_client(player_id, "events:downed_ack", string.format("%d|%s", DOWNED_DURATION_MS, p.death_cause))
    rfo.emit_all_clients("events:killfeed", string.format("%s مسكته الشرطة", player_name))
end)

-- Authoritative 10Hz Server Scheduler: Respawns downed players ONLY after 5.0 seconds!
rfo.on_tick(function(now_ms)
    if _G._rfo_tell then
        _G._rfo_tell("*", "pvp", pvp_enabled and "1" or nil)
        for id, p in pairs(pstate) do
            _G._rfo_tell(id, "state", p.downed and "down" or nil)
        end
    end
    for id, p in pairs(pstate) do
        if p.downed and now_ms >= p.respawn_at then
            p.downed = false
            p.respawn_at = 0
            p.safe_until = now_ms + SAFE_AFTER_SPAWN_MS

            local rx, ry, rz, spot_label
            local zone = _G._rfo_zone_of and _G._rfo_zone_of(id)
            local box = zone and zone.box
            -- Back into the PvP area, whatever threw them out of it. The step beside the body must not cross its edge.
            local left_zone = box and (p.death_x < box[1] or p.death_x > box[3] - 2 or p.death_y < box[2] or p.death_y > box[4] - 2)
            if left_zone or p.death_z <= 0.8 or p.env_state == "water_entered" or p.env_state == "underwater" then
                local sp = zone and zone.home or nearest_safe_land(p.death_x, p.death_y)
                rx, ry, rz = sp.x, sp.y, sp.z
                spot_label = zone and zone.name or sp.name
            else
                rx = p.death_x + 1.2
                ry = p.death_y + 1.2
                rz = p.death_z + 0.85
                spot_label = "قريب من مكانك"
            end

            rfo.log(string.format(
                "[Event:Respawn] Server respawned %s after 5.0s -> %s (%.1f, %.1f, %.1f)",
                p.name, spot_label, rx, ry, rz
            ))
            rfo.emit_client(id, "events:respawn_now", string.format("%.2f|%.2f|%.2f|%s", rx, ry, rz, spot_label))
        end
    end
end)

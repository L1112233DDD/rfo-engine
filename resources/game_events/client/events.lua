-- resources/game_events/client/events.lua
-- CLIENT-SIDE ONLY: Full GTA VI Event Sensor Suite + Grayscale Death Screen & Front-Center 5s Countdown
assert(rfo.side == "client", "game_events/client/events.lua must run on client")

local spawned_once = false
local is_downed = false
local downed_start_ms = 0
local downed_duration_ms = 5000
local downed_cause_label = "Fatal Injury"
local grace_until_ms = 0
local last_pvp_attacker = nil
local last_pvp_hit_ms = 0
local T = rfo_ui
local C = T.c

-- Sensor state trackers for edge-triggered gameplay events
local last_health = 100.0
local last_damage_sent_ms = 0
local last_in_vehicle = false
local last_veh_model = 0
local last_veh_name = "Vehicle"
local last_veh_eng_hp = 1000.0
local last_veh_destroyed = false
local last_crash_sent_ms = 0
local last_highspeed_sent_ms = 0
local last_speed_kmh = 0.0

local last_weapon_hash = -1
local last_shooting_sent_ms = 0
local last_reload_sent_ms = 0
local last_melee_sent_ms = 0

local last_in_water = false
local last_underwater = false
local last_on_fire = false
local last_falling = false
local fall_started_ms = 0
local freefall_reported = false
local last_wanted = 0

-- Hash -> Name lookup maps built once from catalog
local weapon_names = nil
local vehicle_names = nil

local function ensure_lookup_maps()
    if weapon_names and vehicle_names then
        return
    end
    weapon_names = {
        [0] = "Unarmed",
        [0xA2719263] = "Unarmed / Melee",
    }
    vehicle_names = {}
    local cat = game.catalog()
    if cat then
        for _, wc in ipairs(cat.weapon_cats or {}) do
            for _, w in ipairs(wc.items or {}) do
                local h32 = w.hash % 0x100000000
                weapon_names[h32] = w.name
                weapon_names[w.hash] = w.name
            end
        end
        for _, vc in ipairs(cat.vehicle_cats or {}) do
            for _, v in ipairs(vc.items or {}) do
                local h32 = v.hash % 0x100000000
                vehicle_names[h32] = v.name
                vehicle_names[v.hash] = v.name
            end
        end
    end
end

local function resolve_weapon_name(h)
    ensure_lookup_maps()
    if not h or h == 0 then return "Unarmed" end
    return weapon_names[h] or weapon_names[h % 0x100000000] or string.format("Weapon 0x%X", h)
end

local function resolve_vehicle_name(h)
    ensure_lookup_maps()
    if not h or h == 0 then return "Vehicle" end
    return vehicle_names[h] or vehicle_names[h % 0x100000000] or string.format("Model 0x%X", h)
end

local function classify_death_cause(st)
    if last_pvp_attacker and (rfo.now_ms() - last_pvp_hit_ms < 7000) then
        return "قتال PvP على يد: " .. last_pvp_attacker
    end
    if st.on_fire then return "حريق أو انفجار" end
    if st.underwater or st.in_water then return "غرق في الماء" end
    if st.in_vehicle and (st.vehicle_engine_hp <= 50.0 or last_speed_kmh > 60.0) then
        return "حادث مركبة (" .. last_veh_name .. ")"
    end
    if last_falling and (rfo.now_ms() - fall_started_ms > 900) then
        return "سقوط من مرتفع"
    end
    local ch = st.cause_of_death or 0
    if ch ~= 0 then
        ensure_lookup_maps()
        local wn = weapon_names[ch] or weapon_names[ch % 0x100000000]
        if wn then return "إصابة بسلاح: " .. wn end
    end
    if st.in_vehicle then return "إصابة قاتلة داخل مركبة" end
    return "إصابة قاتلة"
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch(s or "", "([^|]+)") do
        out[#out + 1] = part
    end
    return out
end

-- Server confirms authoritative 5000ms downed timer & cause
rfo.on_net("events:downed_ack", function(payload)
    local parts = split_pipe(payload)
    local d = tonumber(parts[1])
    if d and d > 0 then
        downed_duration_ms = d
    end
    if parts[2] and parts[2] ~= "" then
        downed_cause_label = parts[2]
    end
end)

-- Server clears downed UI (Admin F8 early revive or an admin panel revive action)
rfo.on_net("events:clear_downed_ui", function(_payload)
    is_downed = false
    ui.set_grayscale(false)
    -- heal_fix / safe_respawn leave the downed invincibility on; this removes it.
    game.set_downed(false)
    grace_until_ms = rfo.now_ms() + 1500
end)

-- Broadcast killfeed notification
rfo.on_net("events:killfeed", function(msg)
    T.toast("killfeed", msg, "danger", 4200)
end)

rfo.on_net("pvp:state", function(flag)
    local on = (flag == "1")
    if game.set_pvp then
        game.set_pvp(on)
    end
    _G._rfo_pvp_enabled = on
end)

rfo.on_net("pvp:banner", function(msg)
    T.toast("pvp", msg, "danger", 4200)
end)

rfo.on_net("pvp:take_damage", function(payload)
    local parts = split_pipe(payload)
    local dmg = tonumber(parts[1]) or 15.0
    local att = parts[2] or "لاعب"
    last_pvp_attacker = att
    last_pvp_hit_ms = rfo.now_ms()
    if game.apply_pvp_damage then
        game.apply_pvp_damage(dmg)
    end
end)

-- Authoritative Server Respawn Order (arrives after 5.0 seconds!)
rfo.on_net("events:respawn_now", function(payload)
    local parts = split_pipe(payload)
    local rx = tonumber(parts[1])
    local ry = tonumber(parts[2])
    local rz = tonumber(parts[3])
    local label = parts[4] or "Safe Spot"

    is_downed = false
    grace_until_ms = rfo.now_ms() + 2000
    ui.set_grayscale(false)
    game.set_downed(false)
    game.clear_wanted()
    if rx and ry and rz then
        game.teleport(rx, ry, rz)
    else
        game.unstuck_revive()
    end
    game.heal()
    last_health = 100.0
    ui.notify("RFO: Respawned (" .. label .. ")")
    local st = game.state()
    rfo.emit_server("events:player_respawned", string.format("%.2f|%.2f|%.2f|%s", rx or st.x, ry or st.y, rz or st.z, label))
end)

-- Full-Screen Grayscale Effect + Front-and-Center Countdown Timer in Front of the Player
local function draw_grayscale_death_screen(now_ms)
    local elapsed = math.max(0, now_ms - downed_start_ms)
    local remain_ms = math.max(0, downed_duration_ms - elapsed)
    local remain_sec_ceil = math.max(0, math.ceil(remain_ms / 1000.0))
    local remain_sec_exact = remain_ms / 1000.0
    local pct = math.min(1.0, elapsed / math.max(1, downed_duration_ms))

    if ui.draw_blur then
        ui.draw_blur(0.0, 0.0, 1.0, 1.0, 0.42, 0x26292EC4)
    end
    ui.draw_rect(0.0, 0.0, 1.0, 1.0, 0x3A3D4254)
    ui.draw_rect(0.0, 0.0, 1.0, 0.045, 0x0D0F13D8)
    ui.draw_rect(0.0, 0.955, 1.0, 0.045, 0x0D0F13D8)

    local cx, pw, ph, py = 0.50, 0.330, 0.224, 0.375
    local px = cx - pw * 0.5
    T.panel(px, py, pw, ph, C.danger)
    T.text("أنت مسقط على الأرض", cx, py + 0.016, T.size.title, C.title, 1)
    T.text("السبب: " .. T.clip(downed_cause_label, 44), cx, py + 0.048, T.size.body, C.muted, 1)

    local num_col = (remain_sec_ceil <= 2) and C.warn or C.text
    ui.draw_text(tostring(remain_sec_ceil), cx, py + 0.072, 0.048, num_col, 1)

    local sub_txt = "يقوم السيرفر بإعادة رسبنتك الآن..."
    if remain_ms > 0 then
        sub_txt = string.format("إعادة الرسبنة خلال %.1f ثانية", remain_sec_exact)
    end
    T.text(sub_txt, cx, py + 0.144, T.size.body, C.text, 1)

    local bar_x, bar_y, bar_w = px + 0.024, py + 0.186, pw - 0.048
    ui.draw_rect(bar_x, bar_y, bar_w, 0.012, C.inset)
    if pct > 0.01 then
        ui.draw_rect(bar_x, bar_y, bar_w * pct, 0.012, C.accent)
    end
end

rfo.on_tick(function()
    local st = game.state()
    if not st.valid then
        return
    end
    local now = rfo.now_ms()
    -- 1. First World Spawn Event
    if not spawned_once and rfo.is_connected() then
        spawned_once = true
        rfo.emit_server("pvp:query", "")
        last_health = st.health
        last_in_vehicle = st.in_vehicle
        last_veh_model = st.vehicle_model
        last_veh_name = resolve_vehicle_name(st.vehicle_model)
        last_veh_eng_hp = st.vehicle_engine_hp or 1000.0
        last_weapon_hash = st.weapon_hash or 0
        last_wanted = st.wanted_level or 0
        rfo.emit_server("events:player_spawned", string.format("%.2f|%.2f|%.2f", st.x, st.y, st.z))
    end

    -- Sync if Admin used F8 Unstuck / Teleport to cancel downed state
    if is_downed and not st.downed and (now - downed_start_ms > 300) then
        is_downed = false
        ui.set_grayscale(false)
        grace_until_ms = now + 1500
    end

    -- 2. Active Downed State: Render Grayscale Screen + Front-Center 5s Countdown Timer
    if is_downed then
        draw_grayscale_death_screen(now)
        -- Offline failsafe ONLY if disconnected from server for >8.5s
        if not rfo.is_connected() and (now - downed_start_ms > 8500) then
            is_downed = false
            grace_until_ms = now + 2000
            ui.set_grayscale(false)
            game.set_downed(false)
            game.unstuck_revive(st.x, st.y, st.z + 0.9)
            game.heal()
            ui.notify("RFO Offline Failsafe: Respawned")
        end
        return
    end

    if now < grace_until_ms then
        last_health = st.health
        return
    end

    -- 3. Death Event -> Enter Grayscale Downed State on Ground & Notify Server for 5.0s Timer
    if st.dead then
        downed_cause_label = classify_death_cause(st)
        is_downed = true
        downed_start_ms = now
        downed_duration_ms = 5000
        ui.set_grayscale(true)
        game.set_downed(true)
        rfo.emit_server(
            "events:player_died",
            string.format(
                "%.2f|%.2f|%.2f|0x%X|%d|%s",
                st.x, st.y, st.z,
                st.cause_of_death or 0,
                st.in_vehicle and 1 or 0,
                downed_cause_label
            )
        )
        return
    end

    -- 4. Police Arrest ("Busted") -> Grayscale 5s Server-Controlled Downed State
    if st.being_arrested then
        game.reset_arrest()
        downed_cause_label = "Police Arrest"
        is_downed = true
        downed_start_ms = now
        downed_duration_ms = 5000
        ui.set_grayscale(true)
        game.set_downed(true)
        rfo.emit_server("events:player_arrested", string.format("%.2f|%.2f|%.2f", st.x, st.y, st.z))
        return
    end

    -- 5. Damage Event (with cause classification)
    if st.health < last_health then
        local loss = last_health - st.health
        if loss >= 10.0 and (now - last_damage_sent_ms > 750) then
            last_damage_sent_ms = now
            local dmg_src = "Combat"
            if st.on_fire then dmg_src = "Fire"
            elseif st.underwater then dmg_src = "Drowning"
            elseif st.falling then dmg_src = "Fall"
            elseif st.in_vehicle and st.vehicle_collided then dmg_src = "Vehicle Impact"
            end
            rfo.emit_server(
                "events:player_damaged",
                string.format("%.1f|%.1f|%.1f|%.1f|%.1f|%s", loss, st.health, st.x, st.y, st.z, dmg_src)
            )
        end
    end
    last_health = st.health

    -- 6. Weapon Equipped / Switched, Gunfire, Reloading, and Melee Events
    local cur_w = st.weapon_hash or 0
    if cur_w ~= last_weapon_hash then
        last_weapon_hash = cur_w
        local wname = resolve_weapon_name(cur_w)
        rfo.emit_server("events:weapon_changed", string.format("%s|0x%X", wname, cur_w))
    end

    if st.shooting and (now - last_shooting_sent_ms > 4000) then
        last_shooting_sent_ms = now
        rfo.emit_server(
            "events:weapon_fired",
            string.format("%.1f|%.1f|%.1f|%s", st.x, st.y, st.z, resolve_weapon_name(cur_w))
        )
    end

    if st.reloading and (now - last_reload_sent_ms > 3000) then
        last_reload_sent_ms = now
        rfo.emit_server("events:weapon_reloading", resolve_weapon_name(cur_w))
    end

    if st.melee_combat and (now - last_melee_sent_ms > 4000) then
        last_melee_sent_ms = now
        rfo.emit_server("events:melee_combat", string.format("%.1f|%.1f", st.x, st.y))
    end

    -- 7. Vehicle Enter, Exit/Bailout, Collision Crash, Engine Totaled, and High-Speed Events
    local cur_spd = st.speed_kmh or 0.0
    if st.in_vehicle and not last_in_vehicle then
        last_in_vehicle = true
        last_veh_model = st.vehicle_model or 0
        last_veh_name = resolve_vehicle_name(last_veh_model)
        last_veh_eng_hp = st.vehicle_engine_hp or 1000.0
        last_veh_destroyed = (last_veh_eng_hp <= 0.0)
        rfo.emit_server(
            "events:vehicle_entered",
            string.format("0x%X|%.1f|%.1f|%.1f|%s", last_veh_model, st.x, st.y, st.z, last_veh_name)
        )
    elseif not st.in_vehicle and last_in_vehicle then
        last_in_vehicle = false
        rfo.emit_server(
            "events:vehicle_exited",
            string.format("%.1f|%.1f|%.1f|%.1f", st.x, st.y, st.z, last_speed_kmh)
        )
        last_veh_model = 0
        last_veh_destroyed = false
    elseif st.in_vehicle then
        local eng_hp = st.vehicle_engine_hp or 1000.0
        local eng_drop = last_veh_eng_hp - eng_hp
        if (st.vehicle_collided and (eng_drop >= 25.0 or (last_speed_kmh - cur_spd >= 45.0)))
            and (now - last_crash_sent_ms > 1500)
        then
            last_crash_sent_ms = now
            rfo.emit_server(
                "events:vehicle_crashed",
                string.format("%s|%.0f|%.0f|%.0f", last_veh_name, math.max(cur_spd, last_speed_kmh), math.max(0.0, eng_drop), eng_hp)
            )
        end
        if eng_hp <= 0.0 and not last_veh_destroyed then
            last_veh_destroyed = true
            rfo.emit_server("events:vehicle_destroyed", string.format("%s|%.1f|%.1f", last_veh_name, st.x, st.y))
        end
        if cur_spd >= 180.0 and (now - last_highspeed_sent_ms > 12000) then
            last_highspeed_sent_ms = now
            rfo.emit_server("events:high_speed", string.format("%s|%.0f", last_veh_name, cur_spd))
        end
        last_veh_eng_hp = eng_hp
    end
    last_speed_kmh = cur_spd

    -- 8. Environment Events (Water, Underwater Diving, Fire, High Freefall)
    if st.in_water ~= last_in_water then
        last_in_water = st.in_water
        rfo.emit_server(
            "events:environment",
            string.format("%s|%.1f|%.1f|%.1f", st.in_water and "water_entered" or "water_exited", st.x, st.y, st.z)
        )
    end
    if st.underwater ~= last_underwater then
        last_underwater = st.underwater
        if st.underwater then
            rfo.emit_server("events:environment", string.format("underwater|%.1f|%.1f|%.1f", st.x, st.y, st.z))
        end
    end
    if st.on_fire ~= last_on_fire then
        last_on_fire = st.on_fire
        if st.on_fire then
            rfo.emit_server("events:environment", string.format("on_fire|%.1f|%.1f|%.1f", st.x, st.y, st.z))
        end
    end
    if st.falling and not last_falling then
        last_falling = true
        freefall_reported = false
        fall_started_ms = now
    elseif not st.falling and last_falling then
        last_falling = false
    elseif st.falling and not freefall_reported and (now - fall_started_ms > 1400) then
        freefall_reported = true
        rfo.emit_server("events:environment", string.format("high_freefall|%.1f|%.1f|%.1f", st.x, st.y, st.z))
    end

    -- 9. Police Wanted Stars Event
    if st.wanted_level ~= last_wanted then
        rfo.emit_server("events:wanted_changed", string.format("%d|%d", last_wanted, st.wanted_level))
        last_wanted = st.wanted_level
    end
end)

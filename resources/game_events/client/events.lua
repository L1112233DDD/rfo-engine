-- resources/game_events/client/events.lua
-- CLIENT-SIDE ONLY: Full GTA VI Event Sensor Suite + Grayscale Death Screen & Front-Center 5s Countdown
assert(rfo.side == "client", "game_events/client/events.lua must run on client")

local spawned_once = false
-- After a hole in the frames (the game's own menu or map) the last word on PvP may have been lost.
local HOLE_MS = 3000
local last_tick_ms = nil
local is_downed = false
local downed_start_ms = 0
local downed_duration_ms = 5000
local downed_cause_label = "إصابة قاتلة"
local arrested = false -- by the police, not dead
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
local story_out = false -- dead or arrested in the story, already told to the others

-- The story keeps the game's own death and arrest: the hospital, the police station, the mission's restart.
-- Ours, with the countdown and the respawn on the spot, is for PvP. Whoever is still choosing on the arrival screen
-- stands in their own story.
local function story_rules()
    return _G._rfo_mode == "story" or (_G._rfo_mode == nil and _G._rfo_open_arrival ~= nil)
end

-- Hash -> Name lookup maps built once from catalog
local weapon_names = nil
local vehicle_names = nil

local function ensure_lookup_maps()
    if weapon_names and vehicle_names then
        return
    end
    weapon_names = {
        [0] = "Unarmed",
        [0x5595784F] = "Unarmed / Melee",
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

-- Kill feed: who, and why in a second line of the text
local FEED_MS, MAX_FEED = 6000, 4
local feed, fed = {}, 0

local function feed_icon(msg)
    return msg:find("على يد", 1, true) and "target" or msg:find("الشرطة", 1, true) and "shield"
        or msg:find("مركبة", 1, true) and "car" or "pulse"
end

rfo.on_net("events:killfeed", function(msg)
    local what, why = tostring(msg):match("^([^\n]*)\n?(.*)$")
    fed = fed + 1
    feed[#feed + 1] = { id = "feed/" .. fed, what = what, why = why, icon = feed_icon(msg) }
    if #feed > MAX_FEED then
        table.remove(feed, 1)
    end
end)

-- "*" is everyone, otherwise the ids of the friends who picked PvP too.
rfo.on_net("pvp:players", function(ids)
    if game.set_pvp_peers then
        game.set_pvp_peers(ids ~= "*" and (ids or "") or nil)
    end
end)

rfo.on_net("pvp:state", function(flag)
    local on = (flag == "1")
    if game.set_pvp then
        game.set_pvp(on)
    end
    _G._rfo_pvp_enabled = on
end)

rfo.on_net("pvp:banner", function(msg)
    T.toast("pvp", msg, "danger", 4200, nil, "target")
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
    T.toast("respawn", "رجعت للعب", "ok", 3500, label:find("[\216-\219]") and label or nil)
    local st = game.state()
    rfo.emit_server("events:player_respawned", string.format("%.2f|%.2f|%.2f|%s", rx or st.x, ry or st.y, rz or st.z, label))
end)

-- Grey world, and in front of it the seconds until the player is back
local function draw_downed(now)
    local gone = math.max(0, now - downed_start_ms)
    local seconds = math.ceil(math.max(0, downed_duration_ms - gone) / 1000)
    local x, y, w, h, slab = 0.320, 0.390, 0.360, 0.164, 0.112

    T.begin("downed")
    if ui.draw_blur then
        ui.draw_blur(0.0, 0.0, 1.0, 1.0, 0.42, 0x26292EC4)
    end
    ui.draw_rect(0.0, 0.0, 1.0, 1.0, 0x3A3D4254)
    if ui.draw_gradient then
        ui.draw_gradient(0.0, 0.0, 1.0, 0.220, 0x0D0F13D8, 0x0D0F1300, false)
        ui.draw_gradient(0.0, 0.780, 1.0, 0.220, 0x0D0F1300, 0x0D0F13D8, false)
    end
    T.panel(x, y, w, h, C.danger)

    -- The slab of a menu's head, for the seconds.
    local lean, cut = T.lean(h), T.cut
    T.poly({ x, y + cut, x + T.lean(cut), y, x + slab, y, x + slab - lean, y + h, x, y + h }, C.danger)
    for i, part in ipairs({ 0.42, 0.22, 0.10 }) do
        T.slant(x + slab - lean + 0.0050 + (i - 1) * 0.0095, y, lean + 0.0050, h, T.faint(C.danger, part))
    end
    T.turn("downed/seconds", seconds, -seconds, x, y, slab - lean * 0.5, h)
    T.label(tostring(seconds), x + 0.0465, y + 0.004, 0.132, 0.1300, C.on_accent, 1, T.font.number)
    T.turned()
    T.label(seconds > 2 and "ثواني" or "ثانية", x + 0.0385, y + 0.120, 0.030, T.size.small, C.on_accent, 1)

    local right = x + w - T.pad - 0.004
    local room = right - x - slab - 0.026
    T.label(arrested and "مسكتك الشرطة" or "طحت", right, y + 0.014, 0.046, 0.0340, C.text, 2, T.font.bold)
    T.label(arrested and "انتهت المطاردة" or T.fit(downed_cause_label, room, T.size.body), right, y + 0.062, 0.028, T.size.body, C.muted, 2)
    T.label(seconds > 0 and "ترجع للعب بعد شوي" or "نرجعك الحين", right, y + 0.098, 0.024, T.size.small, C.title, 2)
    T.meter(x + slab + 0.004, y + 0.130, right - x - slab - 0.004, 0.0120, gone / math.max(1, downed_duration_ms), C.danger)
    T.finish()
end

rfo.on_tick(function()
    local now = rfo.now_ms()
    if spawned_once and now - last_tick_ms > HOLE_MS and rfo.is_connected() then
        rfo.emit_server("pvp:query", "")
    end
    last_tick_ms = now
    local st = game.state()
    if not st.valid then
        return
    end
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
        draw_downed(now)
        -- Offline failsafe ONLY if disconnected from server for >8.5s
        if not rfo.is_connected() and (now - downed_start_ms > 8500) then
            is_downed = false
            grace_until_ms = now + 2000
            ui.set_grayscale(false)
            game.set_downed(false)
            game.unstuck_revive(st.x, st.y, st.z + 0.9)
            game.heal()
            T.toast("respawn", "رجعناك للعب", "warn", 5000, "السيرفر ما يرد")
        end
        return
    end

    if now < grace_until_ms then
        last_health = st.health
        return
    end

    if story_rules() then
        local out = st.dead or st.being_arrested or false
        if out and not story_out then
            local cause = st.dead and classify_death_cause(st) or "Police Arrest"
            rfo.emit_server("events:story_out", string.format("%s|%s", st.dead and "dead" or "arrested", cause))
        end
        story_out = out
        if out then
            last_health = st.health
            return
        end
    end

    -- 3. Death Event -> Enter Grayscale Downed State on Ground & Notify Server for 5.0s Timer
    if st.dead then
        downed_cause_label = classify_death_cause(st)
        is_downed, arrested = true, false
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
        is_downed, arrested = true, true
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

-- Under the panels on the right, the newest below; also for whoever is down.
rfo.on_tick(function()
    if not T.visible() then
        return
    end
    local now = rfo.now_ms()
    for i = #feed, 1, -1 do
        feed[i].until_ms = feed[i].until_ms or now + FEED_MS
        if now >= feed[i].until_ms then
            table.remove(feed, i)
        end
    end
    local right, h, y = 0.986, 0.032, (T.hud_bottom or 0.016) + 0.008
    local lean = T.lean(h)
    local badge = 0.018 + lean
    for _, f in ipairs(feed) do
        local at = T.ease(f.id, y)
        local what = T.fit(f.what, 0.126, T.size.small)
        local why = T.fit(f.why, 0.114, T.size.tiny)
        local what_w, why_w = T.width(what, T.size.small), why ~= "" and T.width(why, T.size.tiny) + 0.007 or 0
        local w = badge + 0.006 + what_w + why_w + lean + 0.008
        T.begin(f.id, "right")
        T.slant(right - w, at, w, h, C.bg)
        T.slant(right - badge, at, badge, h, C.danger)
        T.icon(f.icon, right - badge * 0.5, at, h, 0.0160, C.on_accent)
        T.label(what, right - badge - 0.006, at, h, T.size.small, C.text, 2)
        if why ~= "" then
            T.label(why, right - badge - 0.013 - what_w, at, h, T.size.tiny, C.muted, 2)
        end
        T.finish()
        y = y + h + 0.006
    end
end)

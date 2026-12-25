-- resources/story_coop/client/coop.lua
-- CLIENT-SIDE ONLY: Safe Co-op Story Flow Sync, Mission Objective & Waypoint Blip, Clock/Weather Sync & Guest Save-Guard
assert(rfo.side == "client", "story_coop/client/coop.lua must run on client")

rfo_ui.bind("coop", "مزامنة المهمة", 0x75) -- F6
local prev_down = false
local announced_ready = false

local coop = {
    is_host = false,
    leader_name = "بانتظار القائد",
    primary_node = "",
    nodes_csv = "",
    passed_count = 0,
    objective = "",
    hour = 12,
    minute = 0,
    weather = 0,
    has_wp = false,
    wp_x = 0.0,
    wp_y = 0.0,
    wp_z = 0.0,
}

local wp_blip = 0
local save_guard_active = false
local last_save_guard_ms = 0
local last_host_poll_ms = 0
local last_host_sent_sig = ""
local last_host_sent_ms = 0
local last_env_apply_ms = 0
local last_obj_apply_ms = 0
local last_flow_cmd_ms = 0
local last_jumped_node = ""
local T = rfo_ui
local C = T.c
local MONEY_KINDS = { "cash", "stash", "bank" }
local MIN_PAYOUT = 20
local last_money = nil       -- last complete reading: kind -> balance, nil for an unreadable account
local money_gap_since = nil  -- when an account that used to be readable stopped being so
local leftover_grant, leftover_since = 0, 0

_G._rfo_expected_cash_grant = _G._rfo_expected_cash_grant or 0
_G._rfo_expected_bank_grant = _G._rfo_expected_bank_grant or 0

local function reset_money_tracking()
    last_money, money_gap_since = nil, nil
    leftover_grant, leftover_since = 0, 0
    _G._rfo_expected_cash_grant, _G._rfo_expected_bank_grant = 0, 0
end

-- Income is the net change over wallet, stash and bank, so moving money between them is not income.
-- A negative reading means unknown. Returns the wallet/stash part and the bank part.
local function take_earned_money(cur, now)
    local prev = last_money
    local same_accounts = prev ~= nil
    for _, kind in ipairs(MONEY_KINDS) do
        if cur[kind] and cur[kind] < 0 then cur[kind] = nil end
        if prev and prev[kind] and not cur[kind] then
            -- Wait for the account to come back: the comparison then covers the whole gap.
            money_gap_since = money_gap_since or now
            if now - money_gap_since < 30000 then
                return 0, 0
            end
            same_accounts = false
        elseif prev and cur[kind] and not prev[kind] then
            same_accounts = false
        end
    end
    if not same_accounts then
        reset_money_tracking()
        last_money = cur
        return 0, 0
    end
    money_gap_since = nil
    last_money = cur

    local function delta(kind)
        return (cur[kind] or 0) - (prev[kind] or 0)
    end
    local bank = delta("bank")
    local net = delta("cash") + delta("stash") + bank

    -- Take out money the server granted (shared rewards, admin grants).
    local exp_c = _G._rfo_expected_cash_grant or 0
    local exp_b = _G._rfo_expected_bank_grant or 0
    local used = math.min(math.max(net, 0), exp_c + exp_b)
    local used_b = math.min(used, exp_b, math.max(bank, 0))
    local used_c = math.min(used - used_b, exp_c)
    used_b = used - used_c
    exp_c, exp_b = exp_c - used_c, exp_b - used_b

    -- A grant is paid at once. What is still open after 10 s was never paid (full wallet) or was
    -- spent, and must not swallow later income.
    local open = exp_c + exp_b
    if open > leftover_grant or open == 0 then
        leftover_since = now
    elseif now - leftover_since > 10000 then
        exp_c, exp_b, open = 0, 0, 0
    end
    leftover_grant = open
    _G._rfo_expected_cash_grant, _G._rfo_expected_bank_grant = exp_c, exp_b

    local income = net - used
    if income < MIN_PAYOUT then
        return 0, 0
    end
    local income_b = math.min(income, math.max(bank - used_b, 0))
    return income - income_b, income_b
end

-- `text` may have a second line.
local function show_coop_toast(text, kind)
    local msg, sub = text:match("^([^\n]*)\n?(.*)$")
    T.toast("coop", msg, kind or "warn", 3800, sub ~= "" and sub or nil, "flag")
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

local function has_local_node(target_hex)
    if not target_hex or target_hex == "" or not (story and story.active_nodes) then
        return false
    end
    local list = story.active_nodes()
    for _, n in ipairs(list) do
        if n == target_hex then
            return true
        end
    end
    return false
end

local function update_save_guard(should_protect, now)
    if not (story and story.protect_saves) then
        return
    end
    if should_protect then
        if (not save_guard_active) or (now - last_save_guard_ms > 25000) then
            story.protect_saves(true)
            save_guard_active = true
            last_save_guard_ms = now
        end
    else
        if save_guard_active then
            story.protect_saves(false)
            save_guard_active = false
        end
    end
end

local function update_mission_blip()
    if not (map and map.add_blip and map.move_blip and map.remove_blip) then
        return
    end
    -- Guests see Leader's active mission waypoint directly on their map & minimap
    if (not coop.is_host) and coop.has_wp and (math.abs(coop.wp_x) > 1.0 or math.abs(coop.wp_y) > 1.0) then
        if wp_blip == 0 then
            wp_blip = map.add_blip(coop.wp_x, coop.wp_y, coop.wp_z, 0)
            if wp_blip ~= 0 and map.set_scale then
                map.set_scale(wp_blip, 1.45)
            end
        else
            map.move_blip(wp_blip, coop.wp_x, coop.wp_y, coop.wp_z)
        end
    else
        if wp_blip ~= 0 then
            map.remove_blip(wp_blip)
            wp_blip = 0
        end
    end
end

rfo.on_net("coop:toast", function(msg)
    show_coop_toast(msg)
end)

rfo.on_net("coop:grant_shared_reward", function(payload)
    local p = split_pipe(payload)
    local add_c = math.floor(tonumber(p[1]) or 0)
    local add_b = math.floor(tonumber(p[2]) or 0)
    local leader = p[3] or coop.leader_name

    if add_c > 0 and money and money.add_cash then
        if money.add_cash(add_c) then
            _G._rfo_expected_cash_grant = (_G._rfo_expected_cash_grant or 0) + add_c
        end
    end
    if add_b > 0 and money and money.add_bank then
        local ok_b = money.add_bank(add_b)
        if ok_b then
            _G._rfo_expected_bank_grant = (_G._rfo_expected_bank_grant or 0) + add_b
        end
        if not ok_b and money.add_cash then
            -- If guest save hasn't unlocked BuckMe app yet, credit wallet cash so they still get paid in-game!
            local fallback_c = math.min(add_b, 20000)
            if money.add_cash(fallback_c) then
                _G._rfo_expected_cash_grant = (_G._rfo_expected_cash_grant or 0) + fallback_c
            end
        end
    end

    show_coop_toast(string.format("مكافأة المهمة مع %s\n+$%d كاش • +$%d بنك", leader, add_c, add_b), "ok")
end)

rfo.on_net("coop:state", function(payload)
    local p = split_pipe(payload)
    local was_host = coop.is_host
    coop.is_host      = (p[1] == "1")
    coop.leader_name  = (p[2] ~= "" and p[2]) or "القائد"
    coop.primary_node = p[3] or ""
    coop.nodes_csv    = p[4] or ""
    coop.passed_count = tonumber(p[5]) or 0
    coop.objective    = p[6] or ""
    coop.hour         = tonumber(p[7]) or 12
    coop.minute       = tonumber(p[8]) or 0
    coop.weather      = tonumber(p[9]) or 0
    coop.has_wp       = (p[10] == "1")
    coop.wp_x         = tonumber(p[11]) or 0.0
    coop.wp_y         = tonumber(p[12]) or 0.0
    coop.wp_z         = tonumber(p[13]) or 0.0

    local now = rfo.now_ms()
    update_save_guard(not coop.is_host, now)
    update_mission_blip()

    if coop.is_host and not was_host then
        -- Money received while a guest must not be reported as a fresh mission payout.
        reset_money_tracking()
        show_coop_toast("أنت قائد القصة\nمهامك وتقدمك توصل لأصدقائك وتنحفظ")
    elseif (not coop.is_host) and was_host then
        show_coop_toast("القصة مع القائد: " .. coop.leader_name .. "\nتخزينتك الخاصة محمية")
    end
end)

-- Leader completed a story flow stage -> mark passed safely on Guest
rfo.on_net("coop:node_passed", function(payload)
    if coop.is_host then
        return
    end
    local p = split_pipe(payload)
    local passed_node = p[1] or ""
    local total_passed = tonumber(p[2]) or coop.passed_count
    local leader = p[3] or coop.leader_name
    coop.passed_count = total_passed

    local st = game.state()
    local now = rfo.now_ms()
    update_save_guard(true, now)

    if passed_node ~= "" and story and story.run_flow and st.valid and not st.dead and not st.downed then
        if now - last_flow_cmd_ms >= 3500 then
            last_flow_cmd_ms = now
            local ok, res = story.run_flow("pass " .. passed_node .. " 0")
            rfo.log(string.format("[StoryCoop] Guest synced stage pass %s -> ok=%s (%s)", passed_node, tostring(ok), tostring(res)))
        end
    end

    show_coop_toast(string.format("خلصتوا مرحلة مع %s\nالمراحل المختومة: %d", leader, total_passed), "ok")
end)

-- Explicit mission node + party position sync (F6 by Guest or F8 by Admin Leader)
rfo.on_net("coop:force_sync", function(payload)
    if coop.is_host then
        return
    end
    local p = split_pipe(payload)
    local target_node = p[1] or ""
    local hx = tonumber(p[2]) or 0.0
    local hy = tonumber(p[3]) or 0.0
    local hz = tonumber(p[4]) or 0.0
    local leader = p[5] or coop.leader_name
    local obj = p[6] or ""

    local st = game.state()
    if not st.valid or st.dead or st.downed then
        show_coop_toast("انتظر لين ترجع للعب\nبعدها اضغط " .. T.key_name("coop") .. " لمزامنة المهمة")
        return
    end

    local now = rfo.now_ms()
    update_save_guard(true, now)

    -- 1. Sync environment immediately
    if story and story.set_env then
        story.set_env(coop.hour, coop.minute, coop.weather)
    end

    -- 2. Teleport safely beside Leader if far (> 20m) and Leader has valid Leonida coords
    if math.abs(hx) > 1.0 or math.abs(hy) > 1.0 then
        local dx = st.x - hx
        local dy = st.y - hy
        if (dx * dx + dy * dy) > (20.0 * 20.0) then
            game.teleport(hx + 2.2, hy + 2.2, hz + 0.5)
        end
    end

    -- 3. Sync active Story Flow Node safely (12s cooldown & skip if already on the exact same node!)
    if target_node ~= "" and story and story.run_flow then
        if has_local_node(target_node) then
            show_coop_toast("أنت على نفس مرحلة القائد\n" .. leader)
        elseif now - last_flow_cmd_ms >= 12000 then
            last_flow_cmd_ms = now
            last_jumped_node = target_node
            local ok, res = story.run_flow("jump " .. target_node .. " flags=30 restart=0")
            rfo.log(string.format("[StoryCoop] Guest flow jump %s -> ok=%s (%s)", target_node, tostring(ok), tostring(res)))
            show_coop_toast("صرت مع القائد في مهمته\n" .. leader, "ok")
        else
            show_coop_toast("انتقلت لمكان المهمة\nمع القائد: " .. leader, "ok")
        end
    else
        show_coop_toast("صرت عند القائد\n" .. leader, "ok")
    end

    if obj ~= "" and story and story.set_objective then
        story.set_objective(obj, 8000)
    end
end)

local function poll_and_send_host_state(st, now)
    if not (story and story.active_nodes and story.get_objective and story.get_env) then
        return
    end
    if now - last_host_poll_ms < 1500 then
        return
    end
    last_host_poll_ms = now

    local nodes = story.active_nodes()
    local nodes_csv = table.concat(nodes, ",")
    local obj = story.get_objective() or ""
    local env = story.get_env()

    -- Detect genuine Story Mission / Loot money earned by Leader and share with ALL players!
    if money and money.get_cash and money.get_bank then
        local earned_c, earned_b = take_earned_money({
            cash = money.get_cash(),
            stash = money.get_stash and money.get_stash() or nil,
            bank = money.get_bank(),
        }, now)
        if earned_c > 0 or earned_b > 0 then
            rfo.emit_server("coop:mission_reward", string.format("%d|%d", earned_c, earned_b))
        end
    end
    local hwp = env.has_wp and 1 or 0
    local wpx = env.wp_x or 0.0
    local wpy = env.wp_y or 0.0
    local wpz = env.wp_z or 0.0

    -- Quantize waypoint to 4m buckets in signature so tiny float jitter doesn't spam packets
    local sig = string.format(
        "%s|%s|%d|%d|%d|%d|%.0f|%.0f",
        nodes_csv, obj, env.hour, env.minute, env.weather, hwp, wpx * 0.25, wpy * 0.25
    )

    if sig ~= last_host_sent_sig or (now - last_host_sent_ms > 8000) then
        last_host_sent_sig = sig
        last_host_sent_ms = now
        coop.nodes_csv = nodes_csv
        coop.primary_node = nodes[1] or coop.primary_node
        coop.objective = obj

        local clean_obj = string.gsub(obj, "|", " ")
        local payload = table.concat({
            nodes_csv,
            clean_obj,
            tostring(env.hour),
            tostring(env.minute),
            tostring(env.weather),
            tostring(hwp),
            string.format("%.2f", wpx),
            string.format("%.2f", wpy),
            string.format("%.2f", wpz),
            string.format("%.2f", st.x),
            string.format("%.2f", st.y),
            string.format("%.2f", st.z),
        }, "|")
        rfo.emit_server("coop:host_sync", payload)
    end
end

local function maintain_guest_world(st, now)
    update_save_guard(true, now)

    -- Sync clock & weather smoothly every 12s if drifted
    if story and story.get_env and story.set_env and (now - last_env_apply_ms > 12000) then
        last_env_apply_ms = now
        local my_env = story.get_env()
        local my_mins = (my_env.hour or 12) * 60 + (my_env.minute or 0)
        local host_mins = coop.hour * 60 + coop.minute
        local diff = math.abs(my_mins - host_mins)
        if diff > 720 then diff = 1440 - diff end
        if diff >= 15 or (coop.weather ~= 0 and my_env.weather ~= coop.weather) then
            story.set_env(coop.hour, coop.minute, coop.weather)
        end
    end

    -- Refresh Leader's active HUD objective on Guest screen
    if coop.objective ~= "" and story and story.set_objective and (now - last_obj_apply_ms > 5500) then
        last_obj_apply_ms = now
        if not st.dead and not st.downed then
            story.set_objective(coop.objective, 6500)
        end
    end
end

-- The last line, the key and the player's own save, is shown for a while when something about it is new, and with the
-- pause menu.
local FOOT_MS = 40000
local foot_until, foot_about = 0, nil

local function foot_shown(now)
    local about = string.format("%s|%s|%s", coop.is_host, coop.leader_name, coop.objective ~= "")
    if about ~= foot_about and T.visible() then
        foot_until, foot_about = now + FOOT_MS, about
    end
    return T.pause_open or now < foot_until
end

-- The bridge keeps the story from saving while the player wears another body than its own two.
local STORY_BODY = { ["0xFBF1DAE41545B75D"] = true, ["0x6B13B6B43F959856"] = true, ["0x0000000000000000"] = true }
local function saving_is_held()
    local worn = game.get_player_model and game.get_player_model() or ""
    return worn ~= "" and not STORY_BODY[worn]
end

local function draw_coop_hud(now)
    -- Docked under the list of friends (player_radar), which publishes where it ends.
    local x, y, w = 0.780, (T.radar_bottom or 0.056) + 0.008, 0.206
    local right, left = x + w - T.pad - 0.0125, x + T.pad
    local foot_h = T.ease("coop/foot", foot_shown(now) and 0.030 or 0)
    local h = 0.062 + foot_h

    T.begin("coop", "right")
    T.panel(x, y, w, h, nil, 0.024)
    T.clip_in(x, y, w, h)
    T.icon("flag", right + 0.0085, y, 0.036, 0.0160, C.title)
    local passed = string.format("مختوم: %d", coop.passed_count)
    T.label(passed, left, y, 0.036, T.size.tiny, C.muted, 0)
    local leader = coop.is_host and "أنت قائد القصة" or coop.leader_name
    if not coop.is_host and leader ~= "بانتظار القائد" then
        leader = "القائد: " .. leader
    end
    T.label(T.fit(leader, right - left - 0.006 - T.width(passed, T.size.tiny), T.size.small), right, y, 0.036, T.size.small, C.title, 2)

    local mission = "تجول حر • بانتظار بدء مهمة"
    if coop.objective ~= "" then
        mission = coop.objective
    elseif coop.primary_node ~= "" then
        mission = "المهمة جارية"
    end
    T.label(T.fit(mission, right - left, T.size.tiny), right, y + 0.033, 0.024, T.size.tiny, C.text, 2)

    if foot_h > 0 then
        T.hints({ coop.is_host and { T.key_name("admin"), "سحب الفريق" } or { T.key_name("coop"), "مزامنة المهمة" } },
            left, y + 0.0625, w - 2 * T.pad, 1)
        local held = coop.is_host and saving_is_held()
        local color = held and C.warn or coop.is_host and C.ok or C.info
        T.label(held and "الحفظ موقف مع هالشخصية" or coop.is_host and "تقدمك ينحفظ" or "تخزينتك محمية",
            left + T.icon("shield", left + 0.0040, y + 0.0625, 0.0225, 0.0130, color) + 0.003, y + 0.0625, 0.0225, T.size.tiny, color, 0)
    end
    T.clip_out()
    T.finish()
    T.hud_bottom = y + h
end

rfo.on_tick(function()
    local st = game.state()
    if not st.valid then
        return
    end

    local now = rfo.now_ms()
    if _G._rfo_mode ~= "story" then
        -- Still choosing, or in PvP: nothing done here belongs in the player's own story save.
        if coop.is_host or announced_ready then
            coop.is_host, announced_ready = false, false
            coop.has_wp, coop.objective = false, ""
            update_mission_blip()
        end
        update_save_guard(true, now)
        return
    end
    if not announced_ready and rfo.is_connected() then
        announced_ready = true
        rfo.emit_server("coop:client_ready", "")
    end

    if coop.is_host then
        update_save_guard(false, now)
        poll_and_send_host_state(st, now)
    else
        maintain_guest_world(st, now)
    end

    update_mission_blip()

    if not T.arrival_open and T.page_open ~= "design" and T.page_open ~= "loadout" then
        draw_coop_hud(now)
    end

    -- Quick Story Mission Sync hotkey for Guests (or status check for Host)
    local down = input.is_focused() and input.is_key_down(T.key("coop"))
    if down and not prev_down and not T.selector_open then
        rfo.emit_server("coop:guest_request_sync", "")
    end
    prev_down = down
end)

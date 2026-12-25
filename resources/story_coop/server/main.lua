-- resources/story_coop/server/main.lua
-- SERVER-SIDE ONLY: Authoritative Co-op Story Mode Campaign Progression & MariaDB Persistence
assert(rfo.side == "server", "story_coop/server/main.lua must run on server")

local online_names = {} -- id -> name
local host_id = nil
local host_name = rfo.kv_get("coop:host_name") or ""

-- The game's name for a weather is a 32-bit hash; anything else cannot be set in the others' games.
local function weather_hash(s)
    local n = math.tointeger(tonumber(s))
    return n and n >= 0 and n <= 0xFFFFFFFF and n or nil
end

local state = {
    nodes_csv       = rfo.kv_get("coop:active_nodes") or "",
    primary_node    = rfo.kv_get("coop:primary_node") or "",
    last_passed     = rfo.kv_get("coop:last_passed") or "",
    passed_count    = tonumber(rfo.kv_get("coop:passed_count") or "0") or 0,
    completed_csv   = rfo.kv_get("coop:completed_nodes") or "",
    objective       = rfo.kv_get("coop:objective") or "",
    hour            = tonumber(rfo.kv_get("coop:hour") or "12") or 12,
    minute          = tonumber(rfo.kv_get("coop:minute") or "0") or 0,
    weather         = weather_hash(rfo.kv_get("coop:weather") or "0") or 0,
    has_wp          = 0,
    wp_x            = 0.0,
    wp_y            = 0.0,
    wp_z            = 0.0,
    host_x          = 0.0,
    host_y          = 0.0,
    host_z          = 0.0,
}

local completed_set = {}
for node in string.gmatch(state.completed_csv, "(0x[%x]+)") do
    completed_set[node] = true
end

-- A node counts as completed only after the leader's list lacked it this often and this long.
-- The bridge rescans its list at most every 10 s, so the time must cover one more rescan.
local MISSING_SYNCS, MISSING_MS = 3, 15000

-- Nodes seen active on the CURRENT leader: node -> { misses, since }. Another leader (or the same one
-- after a reconnect) is on their own story save, so nothing carries over.
local tracked = {}

local function set_host(id, name)
    if host_id ~= id then
        tracked = {}
    end
    host_id = id
    if name then
        host_name = name
    end
    if _G._rfo_tell then
        _G._rfo_tell("*", "leader", id)
    end
end

-- Returns the nodes that are now confirmed as completed.
local function track_nodes(list, set)
    local passed = {}
    -- An empty list is a failed or not yet finished scan, not proof that every node ended.
    if #list == 0 then
        return passed
    end
    local now = rfo.now_ms()
    for _, node in ipairs(list) do
        tracked[node] = { misses = 0, since = now }
    end
    for node, t in pairs(tracked) do
        if not set[node] then
            if t.misses == 0 then
                t.since = now
            end
            t.misses = t.misses + 1
            if t.misses >= MISSING_SYNCS and now - t.since >= MISSING_MS then
                tracked[node] = nil
                if not completed_set[node] then
                    completed_set[node] = true
                    passed[#passed + 1] = node
                end
            end
        end
    end
    return passed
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

local function clean_field(s)
    if not s then return "" end
    return (string.gsub(tostring(s), "|", " "))
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

local function parse_nodes(csv)
    local list = {}
    local set = {}
    for node in string.gmatch(csv or "", "(0x[%x]+)") do
        if not set[node] then
            set[node] = true
            list[#list + 1] = node
        end
    end
    return list, set
end

local function serialize_completed()
    local arr = {}
    for k, _ in pairs(completed_set) do
        arr[#arr + 1] = k
        if #arr >= 256 then break end
    end
    table.sort(arr)
    return table.concat(arr, ",")
end

local function build_state_payload(for_id)
    local is_host_flag = (host_id ~= nil and for_id == host_id) and "1" or "0"
    local leader = (host_name ~= "" and host_name) or "بانتظار القائد"
    return table.concat({
        is_host_flag,
        clean_field(leader),
        clean_field(state.primary_node),
        clean_field(state.nodes_csv),
        tostring(state.passed_count),
        clean_field(state.objective),
        tostring(state.hour),
        tostring(state.minute),
        tostring(state.weather),
        tostring(state.has_wp),
        string.format("%.2f", state.wp_x),
        string.format("%.2f", state.wp_y),
        string.format("%.2f", state.wp_z),
    }, "|")
end

local function send_state_to_all()
    for pid, _ in pairs(online_names) do
        rfo.emit_client(pid, "coop:state", build_state_payload(pid))
    end
end

-- Who leads when several are in the story: admins before others, then by place: the saved leader, then whoever came
-- first. A visit to PvP or a lost connection costs nobody their place; whoever leads meanwhile only stands in.
-- In lower case: the name saved by older versions can differ in case from the account name.
local place, last_place = {}, 0
local saved_name = host_name
if saved_name ~= "" then
    place[string.lower(saved_name)] = 0
end
local first_place = 0

local function rank(id, name)
    name = string.lower(name)
    if not place[name] then
        last_place = last_place + 1
        place[name] = last_place
    end
    return place[name] + (rfo.get_role(id) == "admin" and 0 or 1000000)
end

local function save_leader(name)
    saved_name = name
    first_place = first_place - 1
    place[string.lower(name)] = first_place
    rfo.kv_set("coop:host_name", name)
end

local function lead(id, name)
    set_host(id, name)
    if saved_name == "" then
        save_leader(name)
    end
    rfo.log(string.format("[StoryCoop] Story Leader active: %s", host_name))
end

local function elect_host_if_needed()
    if host_id and online_names[host_id] then
        return
    end
    set_host(nil)
    local best, best_id = math.huge, nil
    for pid, pname in pairs(online_names) do
        local r = rank(pid, pname)
        if r < best then
            best, best_id = r, pid
        end
    end
    if best_id then
        lead(best_id, online_names[best_id])
    end
end

-- Only players in the story mode take part. Without the arrival screen (char_select) everyone does.
local function join_story(id, name)
    online_names[id] = name
    local r = rank(id, name)
    elect_host_if_needed()
    if host_id ~= id and r < rank(host_id, host_name) then
        lead(id, name)
    end
end

local function leave_story(id)
    online_names[id] = nil
    if host_id == id then
        set_host(nil)
        elect_host_if_needed()
        send_state_to_all()
    end
end

local function plays_story(id)
    return _G._rfo_mode_of == nil or _G._rfo_mode_of(id) == "story"
end

rfo.on_join(function(id, name)
    if plays_story(id) then
        join_story(id, name)
    end
end)

rfo.on_leave(function(id, _name)
    leave_story(id)
end)

if _G._rfo_mode_hooks then
    _G._rfo_mode_hooks[#_G._rfo_mode_hooks + 1] = function(id, name, mode)
        if mode == "story" then
            join_story(id, name)
            send_state_to_all()
        else
            leave_story(id)
        end
    end
end

rfo.on_net("coop:client_ready", function(id, name, _payload)
    if plays_story(id) then
        join_story(id, name)
        send_state_to_all()
    end
end)

-- Host -> Server periodic delta sync of active story nodes, HUD objective, waypoint, and clock/weather
rfo.on_net("coop:host_sync", function(id, name, payload)
    if not plays_story(id) then
        return
    end
    online_names[id] = name
    if host_id ~= id then
        if rfo.get_role(id) == "admin" and (not host_id or not online_names[host_id]) then
            lead(id, name)
        else
            return
        end
    end

    local p = split_pipe(payload)
    local new_csv   = p[1] or ""
    local new_obj   = p[2] or ""
    local new_hour  = tonumber(p[3]) or state.hour
    local new_min   = tonumber(p[4]) or state.minute
    local new_weath = weather_hash(p[5] or "") or state.weather
    local new_hwp   = tonumber(p[6]) or 0
    local new_wpx   = tonumber(p[7]) or 0.0
    local new_wpy   = tonumber(p[8]) or 0.0
    local new_wpz   = tonumber(p[9]) or 0.0
    local hx        = tonumber(p[10]) or 0.0
    local hy        = tonumber(p[11]) or 0.0
    local hz        = tonumber(p[12]) or 0.0

    local new_list, new_set = parse_nodes(new_csv)

    -- Detect completed story stages: any node previously active on Host that exited cleanly while Host is in-world
    local newly_passed = {}
    if math.abs(hx) > 1.0 or math.abs(hy) > 1.0 then
        newly_passed = track_nodes(new_list, new_set)
    end

    state.nodes_csv = table.concat(new_list, ",")
    if #new_list > 0 then
        state.primary_node = new_list[1]
    end
    state.objective = clip(new_obj, 200)
    state.hour = math.max(0, math.min(23, math.floor(new_hour)))
    state.minute = math.max(0, math.min(59, math.floor(new_min)))
    state.weather = new_weath
    state.has_wp = (new_hwp == 1) and 1 or 0
    state.wp_x = new_wpx
    state.wp_y = new_wpy
    state.wp_z = new_wpz
    if math.abs(hx) > 1.0 or math.abs(hy) > 1.0 then
        state.host_x = hx
        state.host_y = hy
        state.host_z = hz
    end

    -- Persist campaign state asynchronously to MariaDB kv_store
    rfo.kv_set("coop:active_nodes", state.nodes_csv)
    if state.primary_node ~= "" then
        rfo.kv_set("coop:primary_node", state.primary_node)
    end
    rfo.kv_set("coop:objective", state.objective)
    rfo.kv_set("coop:hour", tostring(state.hour))
    rfo.kv_set("coop:minute", tostring(state.minute))
    rfo.kv_set("coop:weather", tostring(state.weather))

    if #newly_passed > 0 then
        state.passed_count = state.passed_count + #newly_passed
        state.last_passed = newly_passed[#newly_passed]
        state.completed_csv = serialize_completed()
        rfo.kv_set("coop:passed_count", tostring(state.passed_count))
        rfo.kv_set("coop:last_passed", state.last_passed)
        rfo.kv_set("coop:completed_nodes", state.completed_csv)

        rfo.log(string.format(
            "[StoryCoop] Leader %s completed story stage %s (total=%d saved in MariaDB)",
            host_name, state.last_passed, state.passed_count
        ))

        local pass_payload = table.concat({
            state.last_passed,
            tostring(state.passed_count),
            clean_field(host_name),
        }, "|")
        for pid, _ in pairs(online_names) do
            if pid ~= host_id then
                rfo.emit_client(pid, "coop:node_passed", pass_payload)
            end
        end
    end

    send_state_to_all()
end)

-- Guest F6 hotkey -> sync this guest to Leader's active mission node & position
rfo.on_net("coop:guest_request_sync", function(id, name, _payload)
    if not plays_story(id) then
        return
    end
    online_names[id] = name
    elect_host_if_needed()
    if host_id == id then
        rfo.emit_client(id, "coop:toast", "أنت قائد القصة\nمهامك وتقدمك توصل لأصدقائك لحالها")
        return
    end

    local hx, hy, hz = state.host_x, state.host_y, state.host_z
    if host_id then
        local hp = rfo.get_player(host_id)
        if hp and (math.abs(hp.x) > 1.0 or math.abs(hp.y) > 1.0) then
            hx, hy, hz = hp.x, hp.y, hp.z
        end
    end

    local sync_payload = table.concat({
        clean_field(state.primary_node),
        string.format("%.2f", hx),
        string.format("%.2f", hy),
        string.format("%.2f", hz),
        clean_field(host_name ~= "" and host_name or "القائد"),
        clean_field(state.objective),
    }, "|")
    rfo.emit_client(id, "coop:state", build_state_payload(id))
    rfo.emit_client(id, "coop:force_sync", sync_payload)
    rfo.log(string.format("[StoryCoop] Synced guest '%s' to Leader '%s' (node=%s)", name, host_name, state.primary_node))
end)

-- Admin F8 action -> Claim Story Leader + Sync Mission & Summon Entire Party safely
rfo.on_net("coop:claim_or_sync_party", function(id, name, _payload)
    if rfo.get_role(id) ~= "admin" then
        rfo.emit_client(id, "coop:toast", "مزامنة الفريق مخصصة للمشرف فقط")
        return
    end
    if not plays_story(id) then
        rfo.emit_client(id, "coop:toast", "ادخل طور القصة أول، ثم اجمع الفريق")
        return
    end
    online_names[id] = name
    set_host(id, name)
    save_leader(name)

    local hx, hy, hz = state.host_x, state.host_y, state.host_z
    local hp = rfo.get_player(id)
    if hp and (math.abs(hp.x) > 1.0 or math.abs(hp.y) > 1.0) then
        hx, hy, hz = hp.x, hp.y, hp.z
        state.host_x, state.host_y, state.host_z = hx, hy, hz
    end

    send_state_to_all()

    local sync_payload = table.concat({
        clean_field(state.primary_node),
        string.format("%.2f", hx),
        string.format("%.2f", hy),
        string.format("%.2f", hz),
        clean_field(host_name),
        clean_field(state.objective),
    }, "|")

    local count = 0
    for pid, _ in pairs(online_names) do
        if pid ~= id then
            count = count + 1
            rfo.emit_client(pid, "coop:force_sync", sync_payload)
        end
    end

    rfo.log(string.format(
        "[StoryCoop] Admin '%s' claimed Story Leader & synced %d party member(s) (node=%s)",
        name, count, state.primary_node
    ))
    rfo.emit_client(id, "coop:toast", string.format("صرت قائد القصة\nالمهمة وصلت لـ %d من أصدقائك", count))
end)

-- Shared Mission Reward: Any money earned from Story Missions / Objectives is granted to ALL connected players!
-- Client amounts are untrusted: host only, capped per payout, per minute and per hour.
local MAX_CASH_PER_PAYOUT, MAX_BANK_PER_PAYOUT = 500000, 5000000
local MAX_CASH_PER_HOUR, MAX_BANK_PER_HOUR = 1500000, 10000000
local MAX_PAYOUTS_PER_MINUTE = 4
local reward_log = {} -- { at = ms, cash = n, bank = n } for the last hour

local function limit_reward(cash, bank)
    local now = rfo.now_ms()
    local kept, recent, hour_cash, hour_bank = {}, 0, 0, 0
    for _, r in ipairs(reward_log) do
        if now - r.at < 3600000 then
            kept[#kept + 1] = r
            hour_cash = hour_cash + r.cash
            hour_bank = hour_bank + r.bank
            if now - r.at < 60000 then recent = recent + 1 end
        end
    end
    reward_log = kept
    if recent >= MAX_PAYOUTS_PER_MINUTE then
        return 0, 0
    end
    cash = math.min(cash, MAX_CASH_PER_PAYOUT, MAX_CASH_PER_HOUR - hour_cash)
    bank = math.min(bank, MAX_BANK_PER_PAYOUT, MAX_BANK_PER_HOUR - hour_bank)
    if cash > 0 or bank > 0 then
        kept[#kept + 1] = { at = now, cash = cash, bank = bank }
    end
    return cash, bank
end

rfo.on_net("coop:mission_reward", function(id, name, payload)
    if id ~= host_id then
        return
    end
    local p = split_pipe(payload)
    local earned_cash = math.max(0, math.floor(tonumber(p[1]) or 0))
    local earned_bank = math.max(0, math.floor(tonumber(p[2]) or 0))
    if earned_cash <= 0 and earned_bank <= 0 then
        return
    end
    earned_cash, earned_bank = limit_reward(earned_cash, earned_bank)
    if earned_cash <= 0 and earned_bank <= 0 then
        rfo.log(string.format("[StoryCoop:Reward] Rate limit: payout from '%s' ignored", name))
        return
    end
    earned_cash, earned_bank = math.floor(earned_cash), math.floor(earned_bank)

    local total_earned = (tonumber(rfo.kv_get("coop:total_earned") or "0") or 0) + earned_cash + earned_bank
    rfo.kv_set("coop:total_earned", tostring(total_earned))

    local recipients = 0
    local reward_pl = string.format("%d|%d|%s", earned_cash, earned_bank, clean_field(name))
    for pid, pname in pairs(online_names) do
        -- Update MariaDB ledger for every connected player
        if earned_cash > 0 then
            local cur_c = tonumber(rfo.kv_get("econ:cash:" .. pname) or "0") or 0
            rfo.kv_set("econ:cash:" .. pname, tostring(cur_c + earned_cash))
        end
        if earned_bank > 0 then
            local cur_b = tonumber(rfo.kv_get("econ:bank:" .. pname) or "0") or 0
            rfo.kv_set("econ:bank:" .. pname, tostring(cur_b + earned_bank))
        end
        -- Leader already received the native mission payout; grant it to every connected friend!
        if pid ~= id then
            recipients = recipients + 1
            rfo.emit_client(pid, "coop:grant_shared_reward", reward_pl)
        end
    end

    rfo.log(string.format(
        "[StoryCoop:Reward] Leader '%s' earned mission payout (+$%d Cash, +$%d Bank) -> shared with %d friend(s)!",
        name, earned_cash, earned_bank, recipients
    ))
    if recipients > 0 then
        rfo.emit_client(
            id,
            "coop:toast",
            string.format("مكافأة المهمة وصلت للكل\nكاش: $%d • بنك: $%d", earned_cash, earned_bank)
        )
    end
end)

rfo.log(string.format(
    "[StoryCoop] Server Lua 5.4 Story Co-op ready (leader=%s, stages_saved=%d, node=%s)",
    host_name ~= "" and host_name or "auto", state.passed_count, state.primary_node ~= "" and state.primary_node or "none"
))

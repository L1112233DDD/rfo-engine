-- resources/smsm_admin/server/main.lua
-- SERVER-SIDE ONLY: Authoritative Admin Role Verification, Bring Player, Cash & Bank Economy Grants & Audit Log
assert(rfo.side == "server", "smsm_admin/server/main.lua must run on server")

-- 1250000 -> "$1,250,000"
local function dollars(n)
    local s, more = string.format("%d", n), 1
    while more > 0 do
        s, more = s:gsub("^(%d+)(%d%d%d)", "%1,%2")
    end
    return "$" .. s
end

rfo.log("Resource [smsm_admin] v3 loaded (Admin Guard + Bring Player + Cash/Bank Economy + PvP)")

local function verify_is_admin(player_id)
    return rfo.get_role(player_id) == "admin"
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

-- Authoritative F8 open/verify check
rfo.on_net("smsm:check_access", function(player_id, player_name, mode)
    local role = rfo.get_role(player_id)
    if role == "admin" then
        rfo.emit_client(player_id, "smsm:access_result", "allow:" .. (mode or "verify"))
    else
        rfo.log(string.format("[smsm_admin] Denied F8 menu to %s (role=%s)", player_name, role))
        rfo.emit_client(player_id, "smsm:access_result", "deny:" .. role)
    end
end)

-- Audit log & continuous role enforcement
rfo.on_net("smsm:audit", function(player_id, player_name, action_desc)
    if not verify_is_admin(player_id) then
        local role = rfo.get_role(player_id)
        rfo.log(string.format("[smsm_admin] Unauthorized action blocked from %s (role=%s): %s", player_name, role, action_desc))
        rfo.emit_client(player_id, "smsm:access_result", "deny:" .. role)
        return
    end
    rfo.log(string.format("[smsm_admin] %s executed: %s", player_name, action_desc))
end)

-- Admin Bring Player: Teleports target online player directly to Admin's coordinates
rfo.on_net("smsm:bring_player", function(admin_id, admin_name, payload)
    if not verify_is_admin(admin_id) then
        return
    end
    local p = split_pipe(payload)
    local target_id = p[1] or ""
    local ax = tonumber(p[2])
    local ay = tonumber(p[3])
    local az = tonumber(p[4])

    if not (ax and ay and az) then
        local ap = rfo.get_player(admin_id)
        if ap then
            ax, ay, az = ap.x, ap.y, ap.z
        end
    end

    if target_id == "" or not (ax and ay and az) or (math.abs(ax) < 1.0 and math.abs(ay) < 1.0) then
        rfo.emit_client(admin_id, "smsm:toast", "تعذر جلب اللاعب: تأكد أنك داخل الماب")
        return
    end

    local tp = rfo.get_player(target_id)
    if not tp then
        rfo.emit_client(admin_id, "smsm:toast", "تعذر جلب اللاعب: لم يعد متصلاً")
        return
    end
    local tname = tp.name
    -- The area first: their game stops them at the edge of the one it knows.
    if _G._rfo_zone_moved then
        _G._rfo_zone_moved(target_id, ax + 1.8, ay + 1.8, az + 0.5)
    end
    -- Somebody who is down is up from now on, instead of being taken back to where they fell.
    if _G._rfo_cancel_downed then
        _G._rfo_cancel_downed(target_id)
    end
    rfo.emit_client(
        target_id,
        "smsm:brought_by_admin",
        string.format("%.2f|%.2f|%.2f|%s", ax + 1.8, ay + 1.8, az + 0.5, admin_name)
    )
    rfo.emit_client(admin_id, "smsm:toast", "تم جلب اللاعب إليك: " .. tname)
    rfo.log(string.format("[smsm_admin] Admin %s brought player %s to (%.1f, %.1f, %.1f)", admin_name, tname, ax, ay, az))
end)

-- An admin in PvP goes somewhere: they fight there from now on, as those do whom an admin brings.
rfo.on_net("smsm:go", function(admin_id, _name, payload)
    local p = split_pipe(payload)
    local x, y, z = tonumber(p[1]), tonumber(p[2]), tonumber(p[3])
    if not verify_is_admin(admin_id) or not (x and y and z) then
        return
    end
    if _G._rfo_zone_moved then
        _G._rfo_zone_moved(admin_id, x, y, z)
    end
    rfo.emit_client(admin_id, "smsm:go", string.format("%.2f|%.2f|%.2f", x, y, z))
end)

-- Admin Cash & Bank Economy Grant (self, target player, or ALL connected players + MariaDB persistence)
rfo.on_net("smsm:grant_money", function(admin_id, admin_name, payload)
    if not verify_is_admin(admin_id) then
        return
    end
    local p = split_pipe(payload)
    local scope = p[1] or "self"   -- "self" | "all" | player_uuid
    local kind  = p[2] or "cash"   -- "cash" | "bank"
    local amt   = math.floor(tonumber(p[3]) or 0)
    if (kind ~= "cash" and kind ~= "bank") or amt <= 0 or amt > 16000000 then
        return
    end

    local kv_prefix = (kind == "bank") and "econ:bank:" or "econ:cash:"
    local kind_ar = (kind == "bank") and "بنك" or "كاش"

    if scope == "self" then
        local cur = tonumber(rfo.kv_get(kv_prefix .. admin_name) or "0") or 0
        rfo.kv_set(kv_prefix .. admin_name, tostring(cur + amt))
        rfo.emit_client(admin_id, "smsm:receive_money", string.format("%s|%d|%s", kind, amt, admin_name))
        rfo.log(string.format("[Economy] Admin %s added +$%d %s to self (saved to MariaDB)", admin_name, amt, kind))
    elseif scope == "all" then
        local list = (rfo.get_players and rfo.get_players()) or {}
        local count = 0
        for _, pl in ipairs(list) do
            count = count + 1
            local cur = tonumber(rfo.kv_get(kv_prefix .. pl.name) or "0") or 0
            rfo.kv_set(kv_prefix .. pl.name, tostring(cur + amt))
            rfo.emit_client(pl.id, "smsm:receive_money", string.format("%s|%d|%s", kind, amt, admin_name))
        end
        rfo.emit_client(admin_id, "smsm:toast", string.format("أعطيت كل اللاعبين (%d): %s %s", count, dollars(amt), kind_ar))
        rfo.log(string.format("[Economy] Admin %s granted +$%d %s to ALL %d player(s) (saved to MariaDB)", admin_name, amt, kind, count))
    else
        local tp = rfo.get_player(scope)
        if tp then
            local cur = tonumber(rfo.kv_get(kv_prefix .. tp.name) or "0") or 0
            rfo.kv_set(kv_prefix .. tp.name, tostring(cur + amt))
            rfo.emit_client(scope, "smsm:receive_money", string.format("%s|%d|%s", kind, amt, admin_name))
            rfo.emit_client(admin_id, "smsm:toast", string.format("أعطيت %s: %s %s", tp.name, dollars(amt), kind_ar))
            rfo.log(string.format("[Economy] Admin %s granted +$%d %s to %s (saved to MariaDB)", admin_name, amt, kind, tp.name))
        end
    end
end)

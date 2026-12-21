-- resources/char_select/server/main.lua
-- SERVER-SIDE ONLY: Persists each player's chosen GTA VI 64-bit Character Model in MariaDB kv_store
assert(rfo.side == "server", "char_select/server/main.lua must run on server")

rfo.log("Resource [char_select] loaded (Pre-Spawn Character Selector + MariaDB Persistence)")

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

rfo.on_net("char:query_saved", function(id, name, _payload)
    local saved_hash = rfo.kv_get("char:model:" .. name) or ""
    local saved_label = rfo.kv_get("char:label:" .. name) or ""
    rfo.emit_client(id, "char:saved_model", saved_hash .. "|" .. saved_label)
end)

rfo.on_net("char:confirm_spawn", function(id, name, payload)
    local p = split_pipe(payload)
    local mhash = p[1] or ""
    local mlabel = p[2] or "Character"
    local slabel = p[3] or "World"
    if mhash ~= "" then
        rfo.kv_set("char:model:" .. name, mhash)
        rfo.kv_set("char:label:" .. name, mlabel)
    end
    rfo.log(string.format("[CharSelect] %s spawned as '%s' (%s) at %s", name, mlabel, mhash, slabel))
end)

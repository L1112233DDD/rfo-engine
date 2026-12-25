-- resources/key_binds/server/main.lua
-- SERVER-SIDE ONLY: keeps each player's shortcut keys, so they follow the player to any computer.
assert(rfo.side == "server", "key_binds/server/main.lua must run on server")

rfo.log("Resource [key_binds] loaded (Changeable Shortcut Keys)")

local MAX_KEYS = 24

-- "action=key;action=key;", keys as Windows virtual-key numbers. Returns it cleaned up, or nil.
local function valid(payload)
    if type(payload) ~= "string" or #payload > 40 * MAX_KEYS then
        return nil
    end
    local out, count = "", 0
    for id, vk in payload:gmatch("([%w_]+)=(%d+);") do
        vk = tonumber(vk)
        count = count + 1
        if count > MAX_KEYS or #id > 24 or vk < 1 or vk > 254 then
            return nil
        end
        out = out .. string.format("%s=%d;", id, vk)
    end
    return out == payload and out or nil
end

rfo.on_net("keys:get", function(id, name, _payload)
    rfo.emit_client(id, "keys:saved", rfo.kv_get("keys:" .. name) or "")
end)

rfo.on_net("keys:save", function(_id, name, payload)
    local keys = valid(payload)
    if keys then
        rfo.kv_set("keys:" .. name, keys)
    end
end)

-- resources/char_select/server/loadout.lua
-- SERVER-SIDE ONLY: keeps every player's own PvP loadouts, next to their looks. Which weapons may be picked is
-- decided by the page (client/loadout.lua, SLOTS).
assert(rfo.side == "server", "char_select/server/loadout.lua must run on server")

local LOADOUTS, SLOTS = 3, 4

-- "2;298D4E30|F238661C|63701876|C4E9D4ED;...;..." : the one in use, then every loadout, "-" for an empty slot.
local function valid(payload)
    if type(payload) ~= "string" or #payload > 160 then
        return false
    end
    local used, rest = payload:match("^(%d);(.+)$")
    used = tonumber(used)
    if not used or used < 1 or used > LOADOUTS then
        return false
    end
    local count = 0
    for loadout in (rest .. ";"):gmatch("([^;]*);") do
        local slots = 0
        for weapon in (loadout .. "|"):gmatch("([^|]*)|") do
            if weapon ~= "-" and not weapon:match("^%x%x%x%x%x%x%x%x$") then
                return false
            end
            slots = slots + 1
        end
        if slots ~= SLOTS then
            return false
        end
        count = count + 1
    end
    return count == LOADOUTS
end

rfo.on_net("pvp:get_loadouts", function(id, name, _payload)
    rfo.emit_client(id, "pvp:loadouts", rfo.kv_get("pvp:loadouts:" .. name) or "")
end)

rfo.on_net("pvp:save_loadouts", function(_id, name, payload)
    if valid(payload) then
        rfo.kv_set("pvp:loadouts:" .. name, payload)
        rfo.log(string.format("[Loadout] %s saved their PvP loadouts", name))
    end
end)

-- resources/01_live/server/main.lua
-- SERVER-SIDE ONLY: one table of facts, { player id or "*" for the server itself -> { key = text } }. Whatever changes in
-- it goes to every player at once, so no menu has to ask again and all of them show the same.
-- The other resources tell it through _rfo_tell(id, key, value); the menus read it with rfo_ui.live (client/live.lua).
-- Must sort before the resources that use it.
assert(rfo.side == "server", "01_live/server/main.lua must run on server")

local facts = {}

-- `value` nil: nobody knows any more.
_G._rfo_tell = function(id, key, value)
    local mine = facts[id] or {}
    value = value ~= nil and tostring(value):gsub("[|\r\n]", " ") or nil
    if mine[key] == value then
        return
    end
    facts[id] = mine
    mine[key] = value
    rfo.emit_all_clients("live:set", value and (id .. "|" .. key .. "|" .. value) or (id .. "|" .. key))
end

-- Asked by every game once its scripts run, also after a lost connection.
rfo.on_net("live:hello", function(id, _name, _payload)
    local lines = {}
    for who, mine in pairs(facts) do
        for key, value in pairs(mine) do
            lines[#lines + 1] = who .. "|" .. key .. "|" .. value
        end
    end
    rfo.emit_client(id, "live:all", table.concat(lines, "\n"))
end)

rfo.on_leave(function(id, _name)
    if facts[id] then
        facts[id] = nil
        rfo.emit_all_clients("live:gone", id)
    end
end)

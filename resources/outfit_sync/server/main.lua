-- resources/outfit_sync/server/main.lua
-- Stores each player's outfit and relays it. The bridge handles both events in Rust.
-- "rfo:outfit" from a client: 1|<model hex16>|<outfit hex8>
-- "rfo:outfit" to clients:    <sender id>|<the same>
assert(rfo.side == "server", "outfit_sync/server/main.lua must run on server")

local RELAY_INTERVAL_MS = 2000
local SYNC_INTERVAL_MS = 2000

local outfits = {}
local pending = {}
local relayed_at = {}
local synced_at = {}

local function valid(payload)
    if type(payload) ~= "string" or #payload ~= 27 then
        return false
    end
    local model, outfit = payload:match("^1|(%x+)|(%x+)$")
    if not model or #model ~= 16 or #outfit ~= 8 then
        return false
    end
    return model ~= "0000000000000000" and outfit ~= "00000000" and outfit:sub(5):upper() ~= "FFFF"
end

local function due(times, id, interval)
    local now = rfo.now_ms()
    if times[id] and now - times[id] < interval then
        return false
    end
    times[id] = now
    return true
end

local function flush(id)
    if pending[id] and due(relayed_at, id, RELAY_INTERVAL_MS) then
        pending[id] = nil
        rfo.emit_all_clients("rfo:outfit", id .. "|" .. outfits[id])
    end
end

rfo.on_net("rfo:outfit", function(id, _name, payload)
    if not valid(payload) then
        return
    end
    outfits[id] = payload
    pending[id] = true
    flush(id)
end)

-- A change that arrived inside the interval is sent once it has passed.
rfo.on_tick(function()
    for id in pairs(pending) do
        flush(id)
    end
end)

rfo.on_net("rfo:outfit_sync", function(id)
    if not due(synced_at, id, SYNC_INTERVAL_MS) then
        return
    end
    for other, payload in pairs(outfits) do
        if other ~= id then
            rfo.emit_client(id, "rfo:outfit", other .. "|" .. payload)
        end
    end
end)

rfo.on_leave(function(id)
    outfits[id] = nil
    pending[id] = nil
    relayed_at[id] = nil
    synced_at[id] = nil
end)

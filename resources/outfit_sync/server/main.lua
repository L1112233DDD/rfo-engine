-- resources/outfit_sync/server/main.lua
-- Stores each player's outfit and relays it. The bridge handles both events in Rust.
-- "rfo:outfit" from a client: 1|<model hex16>|<outfit hex8>
--                            2|<model hex16>|<flags hex2>|<count hex2>|<count * 24 hex>  (worn items)
-- "rfo:outfit" to clients:    <sender id>|<the same>
assert(rfo.side == "server", "outfit_sync/server/main.lua must run on server")

local RELAY_INTERVAL_MS = 2000
local SYNC_INTERVAL_MS = 2000

local MAX_ITEMS = 96

-- One table per payload version so an outfit id and a clothing list do not replace each other.
local stores = { ["1"] = {}, ["2"] = {} }
local pending = { ["1"] = {}, ["2"] = {} }
local relayed_at = { ["1"] = {}, ["2"] = {} }
local synced_at = {}

local function valid_outfit(payload)
    if #payload ~= 27 then
        return false
    end
    local model, outfit = payload:match("^1|(%x+)|(%x+)$")
    if not model or #model ~= 16 or #outfit ~= 8 then
        return false
    end
    return model ~= "0000000000000000" and outfit ~= "00000000" and outfit:sub(5):upper() ~= "FFFF"
end

local function valid_clothes(payload)
    if #payload > 25 + 24 * MAX_ITEMS then
        return false
    end
    local model, flags, count, body = payload:match("^2|(%x+)|(%x%x)|(%x%x)|(%x+)$")
    if not model or #model ~= 16 or model == "0000000000000000" or tonumber(flags, 16) > 1 then
        return false
    end
    local n = tonumber(count, 16)
    return n >= 1 and n <= MAX_ITEMS and #body == n * 24
end

-- The character design keeps looks in the same form.
_G._rfo_valid_clothes = valid_clothes

local function kind_of(payload)
    if type(payload) ~= "string" then
        return nil
    end
    if valid_outfit(payload) then
        return "1"
    end
    if valid_clothes(payload) then
        return "2"
    end
    return nil
end

local function due(times, id, interval)
    local now = rfo.now_ms()
    if times[id] and now - times[id] < interval then
        return false
    end
    times[id] = now
    return true
end

local function flush(kind, id)
    if pending[kind][id] and due(relayed_at[kind], id, RELAY_INTERVAL_MS) then
        pending[kind][id] = nil
        rfo.emit_all_clients("rfo:outfit", id .. "|" .. stores[kind][id])
    end
end

rfo.on_net("rfo:outfit", function(id, _name, payload)
    local kind = kind_of(payload)
    if not kind then
        return
    end
    stores[kind][id] = payload
    pending[kind][id] = true
    flush(kind, id)
end)

-- A change that arrived inside the interval is sent once it has passed.
rfo.on_tick(function()
    for kind, waiting in pairs(pending) do
        for id in pairs(waiting) do
            flush(kind, id)
        end
    end
end)

rfo.on_net("rfo:outfit_sync", function(id)
    if not due(synced_at, id, SYNC_INTERVAL_MS) then
        return
    end
    for _, kind in ipairs({ "1", "2" }) do
        for other, payload in pairs(stores[kind]) do
            if other ~= id then
                rfo.emit_client(id, "rfo:outfit", other .. "|" .. payload)
            end
        end
    end
end)

rfo.on_leave(function(id)
    for _, kind in ipairs({ "1", "2" }) do
        stores[kind][id] = nil
        pending[kind][id] = nil
        relayed_at[kind][id] = nil
    end
    synced_at[id] = nil
end)

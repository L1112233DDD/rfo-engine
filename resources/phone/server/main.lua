-- resources/phone/server/main.lua
-- SERVER-SIDE ONLY: keeps each player's phone theme and the last message they have read. The messages themselves are
-- the launcher's: the server answers "phone:news" and "phone:send" on its own, and tells the games of a new one
-- ("launcher:message" for a private one, "launcher:everyone").
assert(rfo.side == "server", "phone/server/main.lua must run on server")

rfo.log("Resource [phone] loaded (SMSM Phone)")

rfo.on_net("phone:get", function(id, name, _payload)
    rfo.emit_client(id, "phone:saved", rfo.kv_get("phone:" .. name) or "")
end)

rfo.on_net("phone:save", function(_id, name, payload)
    if type(payload) == "string" and #payload <= 48 and payload:match("^theme=%l+;seen=%d+;$") then
        rfo.kv_set("phone:" .. name, payload)
    end
end)

-- "Send my location to everyone": where the sender stands is what this server knows, not what their client says, and
-- only players in the same mode get it.
local SPOT_EVERY_MS = 5000
local spot_ms = {} -- id -> when they last sent it

rfo.on_leave(function(id, _name)
    spot_ms[id] = nil
end)

rfo.on_net("phone:share_spot", function(id, name, _payload)
    local now = rfo.now_ms()
    if spot_ms[id] and now - spot_ms[id] < SPOT_EVERY_MS then
        rfo.emit_client(id, "phone:spot_sent", "wait")
        return
    end
    local mode_of = _G._rfo_mode_of or function() return "all" end
    local mode, me = mode_of(id), rfo.get_player(id)
    local count = 0
    if mode and me and (math.abs(me.x) > 1.0 or math.abs(me.y) > 1.0) then
        local spot = string.format("%s|%.2f|%.2f|%.2f|%s", id, me.x, me.y, me.z, name)
        for _, p in ipairs(rfo.get_players()) do
            if p.id ~= id and mode_of(p.id) == mode then
                rfo.emit_client(p.id, "phone:spot", spot)
                count = count + 1
            end
        end
    end
    if count > 0 then
        spot_ms[id] = now
    end
    rfo.emit_client(id, "phone:spot_sent", tostring(count))
end)

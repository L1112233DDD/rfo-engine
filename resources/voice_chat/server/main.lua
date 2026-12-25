-- resources/voice_chat/server/main.lua
-- SERVER-SIDE ONLY: keeps each player's voice settings. The voices themselves go through the server's UDP channel and
-- are never stored.
assert(rfo.side == "server", "voice_chat/server/main.lua must run on server")

rfo.log("Resource [voice_chat] loaded (Voice Chat Between Players)")

rfo.on_net("voice:get", function(id, name, _payload)
    rfo.emit_client(id, "voice:saved", rfo.kv_get("voice:" .. name) or "")
end)

rfo.on_net("voice:save", function(_id, name, payload)
    local volume = type(payload) == "string" and payload:match("^mode=%l+;to=%l+;volume=(%d%d?%d?);$")
    if volume and #payload <= 48 and tonumber(volume) <= 200 then
        rfo.kv_set("voice:" .. name, payload)
    end
end)

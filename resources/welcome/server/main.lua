-- resources/welcome/server/main.lua
-- SERVER-SIDE ONLY (Runs on EU VPS rfo-server; never sent to clients)
assert(rfo.side == "server", "welcome/server/main.lua must run on server")

rfo.log("Resource [welcome] server script loaded")

rfo.on_join(function(id, name)
    rfo.log(string.format("Player joined: %s (%s) | Online: %d", name, id, rfo.player_count()))
end)

rfo.on_leave(function(id, name)
    rfo.log(string.format("Player left: %s (%s) | Online: %d", name, id, rfo.player_count()))
end)

rfo.on_chat(function(name, text)
    if text == "/ping" then
        rfo.broadcast("Pong from RFO EU Milan (Lua 5.4 Server) -> " .. name)
    end
end)

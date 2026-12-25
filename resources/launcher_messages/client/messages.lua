-- resources/launcher_messages/client/messages.lua
-- CLIENT-SIDE ONLY: a message written in the launcher or on somebody's phone, shown on top of the game at once.
-- The server sends `sender\ntext`; everything stays readable later on the phone and in the launcher's messages page.
assert(rfo.side == "client", "launcher_messages/client/messages.lua must run on client")

local T = rfo_ui
local MAX_CHARS = 64
local number = 0

local function show(payload, whose)
    local from, text = tostring(payload):match("^([^\n]+)\n(.+)$")
    if from then
        number = number + 1
        T.toast("launcher_message_" .. number, T.clip(text, MAX_CHARS), "accent", 7000, whose .. from, "chat")
    end
end

rfo.on_net("launcher:message", function(payload)
    show(payload, "رسالة من ")
end)

-- One to everyone. Whoever holds the phone reads it there.
rfo.on_net("launcher:everyone", function(payload)
    if T.page_open ~= "phone" then
        show(payload, "للكل من ")
    end
end)

-- resources/welcome/client/main.lua
-- CLIENT-SIDE ONLY: one greeting per connection, with the ping
assert(rfo.side == "client", "welcome/client/main.lua must run on client")

local T = rfo_ui
local SHOWN_MS = 7500
local until_ms = nil

rfo.on_tick(function()
    if not rfo.is_connected() then
        until_ms = nil
        return
    end
    local now = rfo.now_ms()
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    if not until_ms and ping > 0 and T.visible() then
        until_ms = now + SHOWN_MS
    end
    if not until_ms or now >= until_ms or ping <= 0 then
        return
    end
    local quality, kind = "بنق مرتفع", "danger"
    if ping <= 85 then
        quality, kind = "اتصال ممتاز", "ok"
    elseif ping <= 145 then
        quality, kind = "اتصال مستقر", "warn"
    end
    T.toast("welcome", "أهلاً بك في SMSM", kind, until_ms - now, string.format("%s • البنق: %d ms", quality, ping), "signal")
end)

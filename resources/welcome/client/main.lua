-- resources/welcome/client/main.lua
-- CLIENT-SIDE ONLY: Immediate Join Ping Display & Welcome Banner
assert(rfo.side == "client", "welcome/client/main.lua must run on client")

local sent_ready = false
local ping_announced = false
local banner_until_ms = 0
local join_ping_ms = 0
local T = rfo_ui

rfo.on_net("welcome:banner", function(msg)
    ui.notify(msg)
end)

rfo.on_tick(function()
    local now = rfo.now_ms()
    if rfo.is_connected() then
        local st = game.state()
        if not sent_ready and st.valid then
            sent_ready = true
            rfo.emit_server("welcome:client_ready", "")
        end

        local p = (rfo.get_ping and rfo.get_ping()) or 0
        if not ping_announced and p > 0 then
            ping_announced = true
            join_ping_ms = p
            banner_until_ms = now + 7500
        end
    else
        ping_announced = false
    end

    if now < banner_until_ms then
        local live_p = (rfo.get_ping and rfo.get_ping()) or join_ping_ms
        if live_p <= 0 then live_p = join_ping_ms end
        local quality, kind = "بنق مرتفع", "danger"
        if live_p <= 85 then
            quality, kind = "اتصال ممتاز", "ok"
        elseif live_p <= 145 then
            quality, kind = "اتصال مستقر", "warn"
        end
        T.toast("welcome", "متصل بسيرفر RFO ميلانو الأوروبي", kind, banner_until_ms - now,
            string.format("%s • البنق: %d ms", quality, live_p))
    end
end)

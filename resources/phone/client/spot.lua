-- resources/phone/client/spot.lua
-- CLIENT-SIDE ONLY: "My location for everyone" of another player: a toast and a marker on the map that goes away by itself
assert(rfo.side == "client", "phone/client/spot.lua must run on client")

local T = rfo_ui
local KEEP_MS = 120000
local SCALE = 1.7 -- larger than the marker that follows a friend around (player_radar)

local spots = {} -- sender -> { blip, until_ms, mode }

local function forget(id)
    if spots[id] then
        map.remove_blip(spots[id].blip)
        spots[id] = nil
    end
end

rfo.on_net("phone:spot", function(payload)
    local id, x, y, z, name = tostring(payload):match("^([^|]+)|([^|]+)|([^|]+)|([^|]+)|(.+)$")
    x, y, z = tonumber(x), tonumber(y), tonumber(z)
    if not (x and y and z) then
        return
    end
    local blip = 0
    if map and map.add_blip and map.remove_blip then
        forget(id)
        blip = map.add_blip(x, y, z, 0) or 0
        if blip ~= 0 then
            spots[id] = { blip = blip, until_ms = rfo.now_ms() + KEEP_MS, mode = _G._rfo_mode }
            if map.set_scale then
                map.set_scale(blip, SCALE)
            end
        end
    end
    local st = game.state()
    local far = ""
    if st.valid then
        local dx, dy = st.x - x, st.y - y
        far = string.format(" • %.0f م", math.sqrt(dx * dx + dy * dy))
    end
    T.toast("spot:" .. id, T.clip(name, 18) .. " أرسل لك مكانه" .. far, "accent", 6000,
        blip ~= 0 and "علامته على خريطتك دقيقتين" or nil, "pin")
end)

rfo.on_net("live:gone", forget)

rfo.on_tick(function()
    local now = rfo.now_ms()
    for id, s in pairs(spots) do
        if now >= s.until_ms or s.mode ~= _G._rfo_mode then
            forget(id)
        end
    end
end)

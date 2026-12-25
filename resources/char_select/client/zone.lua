-- resources/char_select/client/zone.lua
-- CLIENT-SIDE ONLY: the edge of the PvP area. The server says which area; the bridge holds the player inside it and
-- this file shows where it ends. On a bridge without the fence the server alone brings players back.
assert(rfo.side == "client", "char_select/client/zone.lua must run on client")

local T = rfo_ui
local C = T.c

local SEEN_M, SEEN_MAX_M = 55.0, 150.0 -- the fence shows from here, from further away at speed
local WARN_M = 12.0
-- The posts lean as everything in the menus does. Older bridges draw upright boxes only.
local SHAPES = ui.draw_poly ~= nil
local POST_M, POST_UP_M, LEAN_M = 5.0, 5.0, SHAPES and 2.5 or 0.0

local zone = nil -- { west, south, east, north, name = }
local announce = false

rfo.on_net("pvp:zone", function(payload)
    local w, s, e, n, name = (payload or ""):match("^([^|]+)|([^|]+)|([^|]+)|([^|]+)|(.*)$")
    w, s, e, n = tonumber(w), tonumber(s), tonumber(e), tonumber(n)
    zone = (w and s and e and n) and { w, s, e, n, name = name } or nil
    announce = zone ~= nil
    if game.set_fence then
        if zone then
            game.set_fence(w, s, e, n)
        else
            game.set_fence()
        end
    end
end)

rfo.on_net("pvp:back", function(payload)
    local x, y, z = (payload or ""):match("^([^|]+)|([^|]+)|([^|]+)$")
    x, y, z = tonumber(x), tonumber(y), tonumber(z)
    if not zone or not (x and y and z) or game.state().downed then
        return
    end
    game.teleport(x, y, z)
    T.toast("zone", "رجعناك لمنطقة القتال: " .. zone.name, "danger", 4200, nil, "undo")
end)

-- The others who are fighting in this player's area at this moment, what it is called, and their ids as id -> true.
-- Nil outside PvP. By where they stand and not by the name: every area around a spot outside the known ones has the same.
_G._rfo_fighters = function()
    if not zone then
        return nil
    end
    local names, ids = {}, {}
    for _, p in ipairs(rfo.get_peers()) do
        if T.live(p.id, "mode") == "pvp" and p.x >= zone[1] and p.x <= zone[3] and p.y >= zone[2] and p.y <= zone[4] then
            names[#names + 1], ids[p.id] = p.name, true
        end
    end
    return names, zone.name, ids
end

-- Where the line from `a` to `b` comes onto the screen: `a` itself when that is on it.
local function onto_screen(a, b)
    local x, run = math.max(-0.1, math.min(1.1, a[1])), b[1] - a[1]
    local part = math.abs(run) > 0.001 and math.max(0.0, math.min(1.0, (x - a[1]) / run)) or 0.0
    return a[1] + run * part, a[2] + (b[2] - a[2]) * part
end

-- The light between two posts, each { foot, head }, and the line it stands on.
local function draw_veil(a, b, light)
    local x1, y1 = onto_screen(a[1], b[1])
    local x2, y2 = onto_screen(b[1], a[1])
    local x3, y3 = onto_screen(b[2], a[2])
    local x4, y4 = onto_screen(a[2], b[2])
    if math.max(x1, x2, x3, x4) > 0.0 and math.min(x1, x2, x3, x4) < 1.0 then
        T.poly({ x1, y1, x2, y2, x3, y3, x4, y4 }, T.faint(C.danger, 0.14 * light))
        if ui.draw_line then
            ui.draw_line(x1, y1, x2, y2, 0.0022, T.faint(C.danger, 0.6 * light))
        end
    end
end

local function draw_post(p, m, light)
    local low, high = p[1], p[2]
    if math.max(low[1], high[1]) > 0.0 and math.min(low[1], high[1]) < 1.0 then
        local w = math.max(0.0014, math.min(0.0040, 0.035 / math.max(4.0, m)))
        T.poly({ high[1] - w * 0.5, high[2], high[1] + w * 0.5, high[2], low[1] + w * 0.5, low[2], low[1] - w * 0.5, low[2] },
            T.faint(C.danger, 0.85 * light))
        ui.draw_rect(high[1] - w * 1.5, high[2], w * 3.0, w * 3.0 * T.aspect(), T.faint(C.title, 0.9 * light))
    end
end

-- The fence along one edge, near the player. `along` is where its posts stand, `across` where the edge is; their heads
-- lean over by `lean` metres, but for those at the corners.
local function draw_edge(st, sideways, across, from, to, seen_m, lean)
    local along = sideways and st.x or st.y
    local gap = across - (sideways and st.y or st.x)
    local reach = math.sqrt(math.max(0.0, seen_m * seen_m - gap * gap))
    local step = seen_m > 80.0 and 2.0 * POST_M or POST_M
    local points, far = {}, {}
    local function post(at, top)
        for i, z in ipairs({ st.z - 1.0, st.z - 1.0 + POST_UP_M }) do
            local on = i == 1 and at or math.max(from, math.min(to, top))
            points[#points + 1] = sideways and on or across
            points[#points + 1] = sideways and across or on
            points[#points + 1] = z
        end
        far[#far + 1] = math.sqrt((at - along) ^ 2 + gap * gap)
    end
    if along - reach < from then
        post(from, from)
    end
    for at = math.ceil(math.max(from, along - reach) / step) * step, math.min(to, along + reach), step do
        if at > from and at < to then
            post(at, at + lean)
        end
    end
    if along + reach > to then
        post(to, to)
    end
    local seen, before = game.on_screen(points), nil
    for i, m in ipairs(far) do
        local low, high, light = seen[2 * i - 1], seen[2 * i], math.max(0.0, 1.0 - (m / seen_m) ^ 2)
        local p = low and high and { low, { SHAPES and high[1] or low[1], high[2] } } or nil
        if p and before then
            draw_veil(before, p, light)
        end
        if p then
            draw_post(p, m, light)
        end
        before = p
    end
end

local EDGE = { w = 0.250, h = 0.064, y = 0.100 }

-- `m`: metres to the edge, below 0 outside.
local function draw_warning(m)
    local names, area = _G._rfo_fighters()
    local x, y, w, h = 0.5 - EDGE.w * 0.5, T.ease("zone/edge", math.max(EDGE.y, T.toasts_bottom or 0.0)), EDGE.w, EDGE.h
    T.begin("zone/edge", "top")
    T.panel(x, y, w, h, C.danger)
    local right = x + w - T.pad - 0.002
    right = right - (T.icon("warn", right - 0.009, y, h, 0.0290, C.danger) > 0 and 0.024 or 0)
    T.label(m < 0.0 and "أنت خارج منطقة القتال" or "هنا تنتهي منطقة القتال", right, y + 0.006, 0.030, T.size.body, C.title, 2)
    T.label(#names > 0 and area .. " • معك " .. #names or area, right, y + 0.033, 0.024, T.size.small, C.muted, 2)
    local left, tint = x + T.pad + T.lean(h * 0.45), m < 0.0 and C.danger or C.text
    T.label("م", left, y + 0.004, h, T.size.small, C.muted, 0)
    T.label(tostring(math.floor(math.abs(m))), left + 0.012, y, h, 0.0330, tint, 0, T.font.number)
    T.finish()
end

rfo.on_tick(function()
    if not zone or T.arrival_open or T.page_open then
        return
    end
    local st = game.state()
    if not st.valid or st.downed then
        return
    end
    if announce and not T.selector_open then
        announce = false
        T.toast("zone", "منطقة القتال: " .. zone.name, "danger", 6000, "ما أحد يطلع منها حتى تغيّرون الطور", "target")
    end
    local gaps = { st.x - zone[1], st.y - zone[2], zone[3] - st.x, zone[4] - st.y }
    local nearest = math.min(table.unpack(gaps))
    local seen_m = math.min(SEEN_MAX_M, SEEN_M + (st.speed_kmh or 0.0) * 0.6)
    if game.on_screen and nearest < seen_m then
        for i, gap in ipairs(gaps) do
            if gap < seen_m then
                local sideways = i % 2 == 0
                draw_edge(st, sideways, zone[i], zone[sideways and 1 or 2], zone[sideways and 3 or 4], seen_m,
                    (i == 1 or i == 4) and LEAN_M or -LEAN_M)
            end
        end
    end
    if nearest < WARN_M then
        draw_warning(nearest)
    end
end)

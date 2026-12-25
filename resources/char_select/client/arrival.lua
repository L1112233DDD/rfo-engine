-- resources/char_select/client/arrival.lua
-- CLIENT-SIDE ONLY: the first screen in the world. The chosen place seen from above, the mode cards and the map
-- in one page; the character page follows it. The server owns the list of places and decides where the player lands.
-- Loads before select.lua (file order), which asks for it through _rfo_open_arrival.
assert(rfo.side == "client", "char_select/client/arrival.lua must run on client")

local T = rfo_ui
local C = T.c

local VK = {
    up = 0x26, down = 0x28, left = 0x25, right = 0x27, enter = 0x0D, space = 0x20, back = 0x08, esc = 0x1B,
    num8 = 0x68, num2 = 0x62, num4 = 0x64, num6 = 0x66, num5 = 0x65,
    pad_a = 0xC3, pad_b = 0xC4, pad_up = 0xCB, pad_down = 0xCC, pad_left = 0xCD, pad_right = 0xCE,
}

local MODES = {
    {
        id = "story", title = "طور القصة", tag = "تعاوني", color = C.ok, icon = "flag",
        lines = { "مهام القصة مع أصدقائك", "تقدّم القائد ينتقل للجميع", "ما أحد يقدر يضرب الثاني" },
    },
    {
        id = "pvp", title = "PvP", tag = "قتال", color = C.danger, icon = "target",
        lines = { "قتال بين اللي اختاروا PvP فقط", "بدون سيارات ولا ناس ولا شرطة", "ما أحد يطلع من المنطقة" },
    },
}

-- Seen from this high and this far beside the place, turning slowly.
local HEIGHT, ASIDE, TURN_DEG_S, FOV = 330.0, 190.0, 2.4, 50.0
local GLIDE_MS, LANDING_MS, REVEAL_MS = 1700, 900, 700
-- The server answers within a moment; a silent one must not keep the player in the air.
local ANSWER_MS = 4000
local MAX_FRIENDS = 2
-- Back on their feet for this long: the way up from the ground, and the respawn, are over.
local UP_MS = 2000

_G._rfo_mode = nil      -- "story" or "pvp" once the server has accepted it

local places = {}       -- { id, name, x, y, z } from the server
local zones = {}        -- place id -> { west, south, east, north }: how far PvP reaches from there
local wanted_mode = nil -- the mode picked last time, from the server
local A = {
    open = false, first = true, phase = "choose", mode = 1, place = 1, prev = {},
    from = nil, at = nil, to = nil, glide_ms = 0, yaw = 0, last_ms = 0, phase_ms = 0, landing = nil, on_done = nil,
    place_id = nil, out_ms = -1e9, again = false,
}

-- Land seen as rows of runs, "row+rows:column-width ...", on a 96 x 125 grid. Drawn from the positions of 1414 known
-- places, so the outline is a sketch, not the coast. Every run becomes one shape whose ends lean towards the runs above
-- and below it: { left, right } at the top, in the middle and at the bottom, with the rows it spans.
local LAND_COLS, LAND_ROWS = 96, 125
local MAP = { x0 = -10000.0, x1 = 3400.0, y0 = -8200.0, y1 = 9200.0 }
local LAND = {}
do
    local packed = table.concat({
        "0+1:36-10 52-8;1+2:35-26;3+1:33-27;4+1:31-29;5+1:30-31;6+1:30-32;7+1:29-36;8+1:29-9 40-27;9+1:30-37;10+1:30-38;",
        "11+1:28-40;12+1:27-42;13+1:26-47;14+2:26-48;16+1:26-52;17+2:26-54;19+2:26-55;21+1:27-54;22+1:27-53;23+1:26-54;",
        "24+1:16-4 26-53;25+1:15-6 25-38 64-12;26+1:14-9 25-38 68-9;27+1:13-11 25-37 65-12;28+1:13-11 25-37 64-13;",
        "29+1:13-48 64-13;30+1:12-50 64-12;31+1:12-50 63-13;32+1:12-66;33+1:12-25 38-41;34+1:12-23 38-41;",
        "35+1:13-22 37-42;36+1:14-21 37-42;37+1:18-61;38+1:16-63;39+1:3-5 14-64;40+1:2-7 14-62;41+1:1-9 13-63;",
        "42+1:1-9 12-64 79-6;43+1:1-9 11-65 78-7;44+1:1-85;45+1:2-7 10-77;46+1:3-84;47+1:8-10 19-74;48+1:7-87;49+1:4-90;",
        "50+1:3-91;51+1:2-92;52+1:2-46 49-6 59-35;53+1:0-48 51-2 59-37;54+1:0-11 13-13 27-21 58-38;",
        "55+1:0-10 12-12 29-20 57-39;56+1:0-9 11-7 21-6 29-9 40-8 56-40;57+1:0-8 10-8 19-18 40-9 52-44;",
        "58+1:0-5 10-27 39-10 50-46;59+1:0-5 10-27 38-58;60+1:0-4 10-80 91-5;61+1:0-3 10-80 92-4;62+1:11-20 32-58;",
        "63+1:12-19 32-59;64+2:15-16 32-59;66+1:16-15 32-60;67+1:16-15 33-58;68+1:17-15 34-57;69+2:18-14 36-54;",
        "71+1:18-13 37-52;72+1:17-14 34-45 81-7;73+1:16-15 33-46;74+1:15-15 31-47;75+1:15-9 25-4 30-46;",
        "76+1:15-9 28-13 42-35;77+1:16-8 27-14 47-32;78+1:16-7 26-16 48-32;79+1:18-4 25-19 49-31;80+1:23-23 52-29;",
        "81+1:22-25 52-29;82+1:22-58;83+1:21-59;84+1:21-48 71-9;85+1:22-47 71-9;86+1:22-48 71-9;87+1:23-48 72-7;",
        "88+1:26-45 73-5;89+1:28-43 75-1;90+1:17-5 30-41;91+1:16-7 30-41;92+1:15-9 30-40;93+1:15-9 31-38;",
        "94+1:15-9 32-35;95+1:15-9 36-31;96+1:16-7 37-5 43-24;97+1:16-6 26-4 37-30;98+1:18-3 25-7 36-31;99+1:24-8 36-31;",
        "100+1:24-9 36-31;101+1:11-5 24-9 36-30;102+1:10-7 24-9 36-29;103+1:10-8 24-8 37-25;104+1:9-9 25-6 39-3 45-17;",
        "105+1:9-9 27-3 48-14;106+1:10-8 25-6 48-14;107+1:10-7 21-12 49-13;108+1:11-6 19-14 48-13;109+1:18-16 46-15;",
        "110+1:18-17 45-15;111+1:17-18 37-24;112+1:17-18 36-26;113+1:17-17 35-27;114+1:17-45;115+1:18-43;",
        "116+1:18-12 32-29;117+1:20-8 32-21 55-5;118+1:32-18;119+1:32-9 43-6 51-4;120+1:33-7 42-7 50-6;121+1:34-5 42-15;",
        "122+2:41-16;124+1:42-15;",    })
    local grid = {}
    for row, rows, runs in packed:gmatch("(%d+)%+(%d+):([^;]*);") do
        for r = tonumber(row), tonumber(row) + tonumber(rows) - 1 do
            grid[r] = {}
            for col, width in runs:gmatch("(%d+)%-(%d+)") do
                table.insert(grid[r], { tonumber(col), tonumber(col) + tonumber(width) })
            end
        end
    end
    local function touching(run, row)
        local found = nil
        for _, other in ipairs(grid[row] or {}) do
            if other[1] < run[2] and other[2] > run[1] then
                if found then
                    return nil
                end
                found = other
            end
        end
        return found
    end
    -- Where the edge between a run and the one in the next row lies: halfway, when they are one and the same strip.
    local function between(run, row, next_row)
        local other = touching(run, next_row)
        if other and touching(other, row) == run then
            return (run[1] + other[1]) * 0.5, (run[2] + other[2]) * 0.5
        end
        return run[1] + 0.35, run[2] - 0.35
    end
    for row = 0, LAND_ROWS - 1 do
        for _, run in ipairs(grid[row] or {}) do
            local l1, r1 = between(run, row, row - 1)
            local l2, r2 = between(run, row, row + 1)
            local top, mid, low = row / LAND_ROWS, (row + 0.5) / LAND_ROWS, (row + 1.4) / LAND_ROWS
            LAND[#LAND + 1] = {
                l1 / LAND_COLS, top, r1 / LAND_COLS, top, run[2] / LAND_COLS, mid, r2 / LAND_COLS, low,
                l2 / LAND_COLS, low, run[1] / LAND_COLS, mid,
            }
        end
    end
end

rfo.on_net("char:places", function(payload)
    local list = {}
    for id, name, x, y, z in (payload or ""):gmatch("([^|;]+)|([^|;]+)|([^|;]+)|([^|;]+)|([^|;]+);?") do
        x, y, z = tonumber(x), tonumber(y), tonumber(z)
        if x and y and z then
            list[#list + 1] = { id = id, name = name, x = x, y = y, z = z }
        end
    end
    places = list
end)

rfo.on_net("char:zones", function(payload)
    local list = {}
    for id, w, s, e, n in (payload or ""):gmatch("([^|;]+)|([^|;]+)|([^|;]+)|([^|;]+)|([^|;]+);?") do
        w, s, e, n = tonumber(w), tonumber(s), tonumber(e), tonumber(n)
        if w and s and e and n then
            list[id] = { w, s, e, n }
        end
    end
    zones = list
end)

-- The area around a choice, when it is one of the known ones.
local function zone_over(c)
    if zones[c.id] then
        return zones[c.id]
    end
    for _, z in pairs(zones) do
        if c.x >= z[1] and c.x <= z[3] and c.y >= z[2] and c.y <= z[4] then
            return z
        end
    end
    return nil
end

rfo.on_net("char:last_mode", function(mode)
    wanted_mode = mode
    for i, m in ipairs(MODES) do
        if m.id == mode and A.phase == "choose" and not A.touched then
            A.mode = i
        end
    end
end)

-- How many of the others are in this mode in the area around a choice.
local function others_at(c, mode)
    local zone, n = zone_over(c), 0
    for _, p in ipairs(zone and rfo.get_peers() or {}) do
        if T.live(p.id, "mode") == mode and p.x >= zone[1] and p.x <= zone[3] and p.y >= zone[2] and p.y <= zone[4] then
            n = n + 1
        end
    end
    return n
end

local function in_world(x, y)
    return math.abs(x) > 1.0 or math.abs(y) > 1.0
end

-- What the player can pick right now, friends who are in the world first.
local function choices(st)
    local list = {}
    for _, p in ipairs(rfo.get_peers()) do
        -- The chosen friend keeps a row, however many there are.
        local id = "friend:" .. p.id
        local row = #list < MAX_FRIENDS and #list + 1 or id == A.place_id and MAX_FRIENDS
        if row and in_world(p.x, p.y) then
            list[row] = { id = id, name = "بجانب " .. T.clip(p.name, 18), x = p.x, y = p.y, z = p.z }
        end
    end
    list[#list + 1] = { id = "here", name = "مكانك المحفوظ", x = st.x, y = st.y, z = st.z }
    for _, p in ipairs(places) do
        list[#list + 1] = p
    end
    return list
end

local function smooth(t)
    t = math.max(0.0, math.min(1.0, t))
    return t * t * (3.0 - 2.0 * t)
end

-- Moves the camera over the chosen place. `drop` runs 0 to 1 while landing.
local function fly(now, target, drop)
    if not game.sky_cam then
        return
    end
    if not A.to or A.to.id ~= target.id then
        A.from, A.to, A.glide_ms = A.at, { id = target.id }, now
    end
    A.to.x, A.to.y, A.to.z = target.x, target.y, target.z
    local at = { x = A.to.x, y = A.to.y, z = A.to.z }
    local lift = 0.0
    if A.from then
        local t = (now - A.glide_ms) / GLIDE_MS
        if t < 1.0 then
            local s = smooth(t)
            local dx, dy = A.to.x - A.from.x, A.to.y - A.from.y
            at.x, at.y, at.z = A.from.x + dx * s, A.from.y + dy * s, A.from.z + (A.to.z - A.from.z) * s
            lift = math.min(1100.0, math.sqrt(dx * dx + dy * dy) * 0.22) * math.sin(math.pi * s)
        end
    end
    A.at = at
    A.yaw = (A.yaw + TURN_DEG_S * math.min(now - A.last_ms, 100) / 1000.0) % 360.0
    local near = 1.0 - 0.72 * smooth(drop or 0.0)
    local aside, height = ASIDE * near, HEIGHT * near + lift
    local yaw = math.rad(A.yaw)
    local pitch = -math.deg(math.atan(height, aside))
    game.sky_cam(
        at.x + aside * math.sin(yaw), at.y - aside * math.cos(yaw), at.z + height,
        pitch, A.yaw, FOV, A.to.x, A.to.y, A.to.z
    )
end

local function set_open(open)
    A.open = open
    T.arrival_open = open
    T.selector_open = open or T.selector_open
end

-- `first`: right after loading, when there is nothing to go back to. `on_done` runs when the player stands in the world.
_G._rfo_open_arrival = function(first, on_done)
    if A.again then -- a first visit that was cut short, whoever asks for the rest of it
        first, on_done = true, A.on_done
    end
    A.first, A.on_done, A.again = first, on_done, false
    A.phase, A.place, A.place_id, A.touched = "choose", 1, nil, false
    A.from, A.at, A.to, A.landing = nil, nil, nil, nil
    A.last_ms = rfo.now_ms()
    for i, m in ipairs(MODES) do
        if m.id == (_G._rfo_mode or wanted_mode) then
            A.mode = i
        end
    end
    for k in pairs(VK) do
        A.prev[k] = true
    end
    set_open(true)
    if game.set_char_freeze then
        game.set_char_freeze(true)
    end
end

local function leave()
    set_open(false)
    if game.sky_cam_off then
        game.sky_cam_off()
    end
    if game.set_char_freeze then
        game.set_char_freeze(false)
    end
end

local function is_out(st)
    return st.dead or st.downed or st.being_arrested or false
end

_G._rfo_on_feet = function()
    return rfo.now_ms() - A.out_ms > UP_MS
end

-- The server has accepted the mode; `payload` is where to stand, or empty to stay.
rfo.on_net("char:go", function(payload)
    local mode, x, y, z = (payload or ""):match("^([^|]*)|?([^|]*)|?([^|]*)|?([^|]*)$")
    if mode ~= "story" and mode ~= "pvp" then
        return
    end
    _G._rfo_mode = mode
    if game.empty_world then
        game.empty_world(mode == "pvp")
    end
    if game.share_street_cars then
        game.share_street_cars(true)
    end
    if A.open and A.phase == "wait" then
        A.phase, A.phase_ms = "land", rfo.now_ms()
        x, y, z = tonumber(x), tonumber(y), tonumber(z)
        A.landing = (x and y and z) and { x = x, y = y, z = z } or nil
        if not A.landing and (A.place_id or ""):find("^friend:") then
            T.toast("arrival", "صديقك ما عاد موجود، نزلت بمكانك", "warn", 4200)
        end
    end
end)

local function pressed_keys()
    local p = {}
    for k, vk in pairs(VK) do
        local down = input.is_key_down(vk)
        p[k] = down and not A.prev[k]
        A.prev[k] = down
    end
    return p
end

local X, Y, W = 0.014, 0.034, 0.272
local MAP_H, ROW_H = 0.352, 0.0365

-- Where the map lies, below `top`.
local function map_box(top)
    local w = MAP_H * (MAP.x1 - MAP.x0) / (MAP.y1 - MAP.y0) / T.aspect()
    return X + (W - w) * 0.5, top + 0.010, w, MAP_H
end

local function on_map(box, x, y)
    local fx = (x - MAP.x0) / (MAP.x1 - MAP.x0)
    local fy = (MAP.y1 - y) / (MAP.y1 - MAP.y0)
    return box[1] + box[3] * math.max(0.01, math.min(0.99, fx)), box[2] + box[4] * math.max(0.01, math.min(0.99, fy))
end

-- A mark on the map; `r` is half its height, as a fraction of the window's.
local function dot(x, y, r, color)
    local rx = r * 1.25 / T.aspect()
    T.slant(x - rx, y - r, rx * 2.0, r * 2.0, color)
end

local land = { shapes = {} }

local function draw_land(mx, my, mw, mh)
    if land.x ~= mx or land.y ~= my or land.w ~= mw then
        land = { x = mx, y = my, w = mw, shapes = {} }
        for i, shape in ipairs(LAND) do
            local points = {}
            for k = 1, #shape, 2 do
                points[k], points[k + 1] = mx + shape[k] * mw, my + shape[k + 1] * mh
            end
            land.shapes[i] = points
        end
    end
    for _, points in ipairs(land.shapes) do
        T.poly(points, 0x4A3566FF)
    end
end

local function draw_map(now, list, top)
    local mx, my, mw, mh = map_box(top)
    local box = { mx, my, mw, mh }
    draw_land(mx, my, mw, mh)
    local zone = MODES[A.mode].id == "pvp" and zone_over(list[A.place])
    if zone then
        local x0, y0 = on_map(box, zone[1], zone[4])
        local x1, y1 = on_map(box, zone[3], zone[2])
        ui.draw_rect(x0, y0, x1 - x0, y1 - y0, 0xFF646448)
        T.outline(x0, y0, x1 - x0, y1 - y0, C.danger)
    end
    for _, p in ipairs(rfo.get_peers()) do
        if in_world(p.x, p.y) then
            local px, py = on_map(box, p.x, p.y)
            dot(px, py, 0.0052, 0x120D1CFF)
            dot(px, py, 0.0038, T.live(p.id, "mode") == "pvp" and C.danger or C.ok)
        end
    end
    -- The cross glides from place to place, as the camera above the world does.
    local px, py = on_map(box, list[A.place].x, list[A.place].y)
    px, py = T.ease("arrival/x", px, 70), T.ease("arrival/y", py, 70)
    ui.draw_rect(X, py - 0.0005, W, 0.0010, 0xFFD98A48)
    ui.draw_rect(px - 0.0003, top, 0.0006, mh + 0.020, 0xFFD98A48)
    local beat = 0.5 + 0.5 * math.sin(now / 260.0)
    dot(px, py, 0.0110 + 0.0040 * beat, 0xFF7F5C50)
    local clicked = nil
    for i, c in ipairs(list) do
        local on = i == A.place
        local cx, cy = on_map(box, c.x, c.y)
        dot(cx, cy, on and 0.0082 or 0.0062, 0x120D1CFF)
        dot(cx, cy, on and 0.0064 or 0.0044, on and C.title or C.accent)
        local _, hit = T.touch(cx - 0.010, cy - 0.016, 0.020, 0.032)
        if hit then
            clicked = i
        end
    end
    return clicked
end

local function draw_places(list, y)
    local tint = T.rows("arrival", X, y, W, ROW_H, #list, A.place)
    for i, c in ipairs(list) do
        local ry = y + (i - 1) * ROW_H
        local fg, dim = tint(i)
        local icon = c.id == "here" and "home" or c.id:find("^friend:") and "person" or "pin"
        local right = X + W - T.pad - 0.002
        if T.icon(icon, right - 0.006, ry, ROW_H, 0.0165, fg) > 0 then
            right = right - 0.018
        end
        local name = T.fit(c.name, W - 0.075, T.size.body)
        T.label(name, right, ry, ROW_H, T.size.body, fg, 2)
        local others = others_at(c, MODES[A.mode].id)
        if others > 0 then
            local taken = T.icon("people", X + T.pad + 0.030, ry, ROW_H, 0.0150, dim)
            T.label(tostring(others), X + T.pad + 0.030 + taken * 0.8, ry, ROW_H, T.size.small, fg, 0, T.font.number)
        end
        T.label(tostring(i), X + T.pad + 0.006, ry, ROW_H, T.size.small, dim, 0, T.font.number)
    end
    local _, clicked = T.touch_rows(X, y, W, ROW_H, 1, #list)
    return clicked
end

local function draw_panel(now, list)
    T.begin("arrival", "left")
    local h = T.head_h + 0.0022 + MAP_H + 0.020 + #list * ROW_H + T.foot_h
    local y, bottom = T.frame("arrival", X, Y, W, h, "وين تنزل؟", "اختر الطور والمكان", C.muted)
    ui.draw_rect(X, y, W, MAP_H + 0.020, 0x0E0A17A0)
    local clicked = draw_map(now, list, y)
    y = y + MAP_H + 0.020
    T.line(X, y, W)
    clicked = clicked or draw_places(list, y)
    T.foot(X, bottom, W, { { "Enter", "نزول" }, { "↑↓", "المكان" }, { "←→", "الطور" } })
    T.finish()
    return clicked
end

local CARD = { w = 0.236, h = 0.202, y = 0.646, gap = 0.012, x = 0.366 }

local function draw_card(i, m)
    -- Right to left: the first mode is the right one.
    local x = CARD.x + (#MODES - i) * (CARD.w + CARD.gap)
    local lit = T.ease("arrival/card" .. i, i == A.mode and 1 or 0)
    local y = CARD.y - 0.010 * lit
    local w, h = CARD.w, CARD.h
    T.plate(x, y, w, h, T.mix(0x120D1CD8, 0x2A1C38F8, lit), T.cut, T.cut)
    T.plate(x, y, w, 0.062, T.mix(0x1D152980, T.faint(m.color, 0.30), lit), T.cut)
    T.outline(x, y, w, h, T.mix(T.faint(C.line, 0.9), m.color, lit), T.cut, T.cut, 0.0012 + 0.0016 * lit)
    local right = x + w - T.pad - 0.002
    local taken = T.icon(m.icon, right - 0.009, y, 0.062, 0.0290, T.mix(C.muted, m.color, lit))
    T.label(m.title, right - (taken > 0 and 0.026 or 0), y, 0.062, 0.0265, T.mix(C.text, C.title, lit), 2, T.font.bold)
    -- Who is there already, as of this moment.
    local inside = T.count_mode(m.id)
    local tag = inside > 0 and string.format("%d الآن", inside) or m.tag
    T.tag(tag, x + 0.016 + T.width(tag, T.size.small) + 2 * T.lean(0.026), y + 0.018, 0.026, m.color, T.size.small)
    for n, line in ipairs(m.lines) do
        local ly = y + 0.076 + (n - 1) * 0.036
        dot(right - 0.003, ly + 0.014, 0.0046, m.color)
        T.label(line, right - 0.012, ly, 0.028, T.size.body, T.mix(C.muted, C.text, lit), 2)
    end
    local _, hit = T.touch(x, y, w, h)
    return hit
end

local function draw_cards(now, list)
    T.begin("arrival/cards", "bottom")
    local clicked = nil
    for i, m in ipairs(MODES) do
        if draw_card(i, m) then
            clicked = i
        end
    end
    local w, y, h = 2 * CARD.w + CARD.gap, CARD.y + CARD.h + 0.014, 0.054
    T.glow(CARD.x, y, w, h)
    -- A light that runs over the button now and then.
    local run = (now % 2600) / 900
    if run < 1 then
        local at = CARD.x + T.lean(h) + (w - 2 * T.lean(h) - 0.030) * run
        T.slant(at, y, 0.030, h, T.faint(0xFFFFFFFF, 0.22 * math.sin(math.pi * run)))
    end
    T.label("انزل: " .. MODES[A.mode].title .. " • " .. list[A.place].name, CARD.x + w * 0.5, y, h, 0.0200, C.on_accent, 1, T.font.bold)
    local _, go = T.touch(CARD.x, y, w, h)
    T.finish()
    return clicked, go
end

local function shade(alpha)
    ui.draw_rect(0.0, 0.0, 1.0, 1.0, 0x120D1C00 + math.floor(math.max(0.0, math.min(1.0, alpha)) * 255.0))
end

local function row_of(list, id)
    for i, c in ipairs(list) do
        if c.id == id then
            return i
        end
    end
end

local function choose(now, st)
    local list = choices(st)
    -- Friends come and go meanwhile: what was chosen is the place, not its row. A friend who left leaves "here".
    A.place = A.place_id and (row_of(list, A.place_id) or row_of(list, "here")) or 1
    local p = pressed_keys()
    if p.up or p.num8 or p.pad_up then
        A.place = (A.place == 1) and #list or (A.place - 1)
    elseif p.down or p.num2 or p.pad_down then
        A.place = (A.place % #list) + 1
    elseif p.left or p.num4 or p.pad_left then
        A.mode, A.touched = math.min(#MODES, A.mode + 1), true
    elseif p.right or p.num6 or p.pad_right then
        A.mode, A.touched = math.max(1, A.mode - 1), true
    elseif (p.back or p.esc or p.pad_b or T.mouse_back()) and not A.first then
        leave()
        return
    end

    fly(now, list[A.place])
    local place = draw_panel(now, list)
    local mode, go = draw_cards(now, list)
    T.use_mouse()
    if place then
        A.place = place
    elseif mode then
        A.mode, A.touched = mode, true
    end
    A.place_id = list[A.place].id

    if go or p.enter or p.num5 or p.pad_a or p.space then
        A.phase, A.phase_ms = "wait", now
        rfo.emit_server("char:arrive", MODES[A.mode].id .. "|" .. list[A.place].id)
        if MODES[A.mode].id == "pvp" and st.on_mission then
            T.toast("arrival", "عندك مهمة شغالة، ما يفضى عالم PvP كامل إلا لما تنتهي", "warn", 7000)
        end
    end
end

-- A mission of the story that begins during PvP needs its people and vehicles, so its player goes back to the story. One
-- that ran already when PvP began is no news.
local function make_way_for_mission(st)
    local on = st.on_mission or false
    if on and A.mission == false and _G._rfo_mode == "pvp" then
        -- At once, not only when the server has answered: the mission sees to the streets itself.
        if game.empty_world then
            game.empty_world(false)
        end
        rfo.emit_server("char:arrive", "story|here")
        T.toast("arrival", "بدأت مهمة من القصة، ورجعت لطور القصة عشانها", "warn", 5000)
    end
    A.mission = on
end

rfo.on_tick(function()
    local now, st = rfo.now_ms(), game.state()
    if st.valid then
        make_way_for_mission(st)
    end
    local out = st.valid and is_out(st)
    if out then
        A.out_ms = now
    end
    if not A.open then
        if A.reveal_ms then
            local t = (now - A.reveal_ms) / REVEAL_MS
            if t < 1.0 then
                shade(1.0 - t)
            else
                A.reveal_ms = nil
            end
        end
        if A.again and st.valid and _G._rfo_on_feet() and not T.page_open then
            _G._rfo_open_arrival(true, A.on_done)
        end
        return
    end
    if not st.valid then
        return
    end
    if not rfo.is_connected() then
        leave()
        return
    end
    if out then
        -- Dying and being arrested have the screen to themselves, and the respawn decides where the player stands. On a
        -- first visit the page comes back: without it there is no mode.
        A.again = A.first
        leave()
        return
    end
    T.selector_open = true
    for _, vk in pairs(VK) do
        input.block_key(vk)
    end

    if A.phase == "choose" then
        choose(now, st)
    elseif A.phase == "wait" then
        fly(now, A.to or { id = "here", x = st.x, y = st.y, z = st.z })
        if now - A.phase_ms > ANSWER_MS then
            A.phase = "choose"
            T.toast("arrival", "السيرفر ما رد، جرّب مرة ثانية", "danger", 3500)
        end
    else
        local t = (now - A.phase_ms) / LANDING_MS
        fly(now, A.to or { id = "here", x = st.x, y = st.y, z = st.z }, t)
        shade(smooth((t - 0.35) / 0.55))
        if t >= 1.0 then
            leave()
            if A.landing then
                game.teleport(A.landing.x, A.landing.y, A.landing.z)
            end
            A.reveal_ms = now
            local done = A.on_done
            A.on_done = nil
            if done then
                done()
            end
        end
    end
    A.last_ms = now
end)

-- resources/00_ui_kit/client/kit.lua
-- CLIENT-SIDE ONLY: the look and the feel of every SMSM menu. The colours, the one angle everything is cut at, frames,
-- rows, tabs, buttons and key hints, the movements, the mouse, the shortcut keys and the toast stack.
-- All client resources share one Lua state and load in folder-name order, so this folder must sort first.
assert(rfo.side == "client", "00_ui_kit/client/kit.lua must run on client")

local T = {}
_G.rfo_ui = T

-- The loading screen's colours: night, gold and the sunset between them.
T.c = {
    bg        = 0x120D1CF2,
    header    = 0x1D1529F6,
    inset     = 0x2A1F3CF6,
    line      = 0x43365AFF,
    text      = 0xFFF8EEFF,
    muted     = 0xB3A4B4FF,
    title     = 0xFFD98AFF,
    accent    = 0xFF7F5CFF,
    accent_bg = 0xFF7F5C38,
    on_accent = 0x1A0F1EFF,
    on_muted  = 0x4A2230FF,
    ok        = 0x4FD694FF,
    warn      = 0xFFC861FF,
    danger    = 0xFF6464FF,
    info      = 0x86BDE3FF,
}
local C = T.c
local SUNSET = { 0xD9486AFF, 0xFF7F5CFF, 0xFFD98AFF }

T.pad = 0.010
T.gap = 0.004
T.row_h = 0.038
T.size = { title = 0.0235, body = 0.0152, small = 0.0128, tiny = 0.0114 }

-- What the bridge can draw. Older ones know boxes and one font only: then everything is square and nothing moves.
local SHAPES, GROUPS = ui.draw_poly ~= nil, ui.enter ~= nil
local ICONS = ui.font and (ui.font("Segoe Fluent Icons") or ui.font("Segoe MDL2 Assets"))
-- Fonts for T.text: bold is for titles, the other two are narrow Latin ones for the launcher's name and for numbers.
T.font = { bold = ui.font and ui.font("Segoe UI", 700) or 0, name = 2, number = 3 }
-- How high a line of each is, of the text's size.
local LINE = { [2] = 1.0, [3] = 1.0 }

local LEAN = 0.5 -- the bridge's own shapes lean the same, see bridge/src/paint.rs
local window = 16 / 9 -- the window's width by its height
local aspect = window -- and that of what is being drawn on, see T.on
local clock, step, frame = 0, 33, 0

-- Nothing is on the screen while the launcher's loading screen is over the game.
function T.visible()
    return not ui.visible or ui.visible()
end

-- Text ----------------------------------------------------------------------------------------------------------------

local LRE, RLE, PDF, RLM = "\226\128\170", "\226\128\171", "\226\128\172", "\226\128\143"

-- Keeps one Latin/number run ("42 ms", "+$5000", "X:10 Y:20") in left-to-right order.
local function isolate(run)
    local lead = run:match("^[ ,%.:'=/_#]*")
    local rest = run:sub(#lead + 1)
    if rest:sub(1, 2) == "- " then
        lead, rest = lead .. "- ", rest:sub(3)
    end
    local body, tail = rest:match("^(.-)([ ,%.:'=/_#%-]*)$")
    if not body:find("%w") then
        return run
    end
    -- The RLMs stop two neighbouring runs from merging into one left-to-right block.
    return lead .. RLM .. LRE .. body .. PDF .. RLM .. tail
end

local PLAIN = "[%w%$%+%-%%%.,:/_#'= ]"

-- A letter of another alphabet written from left to right, such as é or я.
local function is_foreign(c)
    local lead = c:byte()
    return (lead >= 0xC3 and lead <= 0xD5 and c ~= "×" and c ~= "÷") or lead == 0xE1 or (lead >= 0xE3 and lead <= 0xED)
end

-- Strings containing Arabic are forced to a right-to-left paragraph; others are untouched.
function T.bidi(s)
    s = tostring(s)
    if not s:find("[\216-\219]") then
        return s
    end
    if not s:find("[\195-\213\225\227-\237]") then
        return RLE .. (s:gsub(PLAIN .. "+", isolate)) .. PDF
    end
    local out, run = { RLE }, ""
    for c in s:gmatch(utf8.charpattern) do
        if c:find(PLAIN) or is_foreign(c) then
            run = run .. c
        else
            out[#out + 1] = isolate(run)
            out[#out + 1], run = c, ""
        end
    end
    out[#out + 1] = isolate(run)
    return table.concat(out) .. PDF
end

-- `align` is 0 for left, 1 for the middle and 2 for right; `font` is one of T.font.
function T.text(s, x, y, size, color, align, font)
    ui.draw_text(T.bidi(s), x, y, size, color, align or 0, font)
end

-- The same, in the middle of the height `h`.
function T.label(s, x, y, h, size, color, align, font)
    T.text(s, x, y + (h - size * (LINE[font] or 1.33)) * 0.5, size, color, align, font)
end

function T.width(s, size, font)
    if ui.text_width then
        return ui.text_width(T.bidi(s), size, font) * window / aspect
    end
    return (utf8.len(tostring(s)) or 0) * size * 0.5 / aspect
end

-- Cuts to at most `chars` characters without splitting a UTF-8 sequence.
function T.clip(s, chars)
    s = tostring(s or "")
    local len = utf8.len(s)
    if not len or len <= chars then
        return s
    end
    return s:sub(1, utf8.offset(s, chars + 1) - 1) .. "…"
end

-- Cuts to what fits into the width `w`.
function T.fit(s, w, size, font)
    s = tostring(s or "")
    local len = utf8.len(s)
    if not len or T.width(s, size, font) <= w then
        return s
    end
    local low, high = 0, len - 1
    while low < high do
        local mid = (low + high + 1) // 2
        if T.width(T.clip(s, mid), size, font) <= w then
            low = mid
        else
            high = mid - 1
        end
    end
    return T.clip(s, low)
end

-- Windows' own icons.
local ICON = {
    play = 0xE768, pause = 0xE769, people = 0xE716, person = 0xE77B, swap_person = 0xE748, brush = 0xE771, palette = 0xE790,
    edit = 0xE70F, game = 0xE7FC, car = 0xE804, plane = 0xE709, map = 0xE826, pin = 0xE707, world = 0xE774, gear = 0xE713,
    server = 0xE968, signal = 0xE701, power = 0xE7E8, mic = 0xE720, mic_off = 0xEC54, sound = 0xE767, mute = 0xE74F,
    keyboard = 0xE765, phone = 0xE717, chat = 0xE8BD, chats = 0xE8F2, mail = 0xE715, bank = 0xE825, card = 0xE8C7,
    tag = 0xE8EC, clock = 0xE917, calendar = 0xE787, heart = 0xEB52, shield = 0xEA18, lock = 0xE72E, unlock = 0xE785,
    warn = 0xE7BA, ok = 0xE73E, close = 0xE711, info = 0xE946, star = 0xE735, flag = 0xE7C1, bolt = 0xE945, pulse = 0xE9D9,
    refresh = 0xE72C, undo = 0xE7A7, trash = 0xE74D, add = 0xE710, minus = 0xE738, menu = 0xE700, sun = 0xE706, moon = 0xE708,
    cloud = 0xE753, target = 0xF272, home = 0xE80F, bag = 0xE821, walk = 0xE805, swap = 0xE8AB, eye = 0xE7B3, timer = 0xE916,
    sliders = 0xE9E9, apps = 0xE74C, back = 0xE72A, on = 0xE72B, up = 0xE70E, down = 0xE70D, left = 0xE76B, right = 0xE76C,
    camera = 0xE722, picture = 0xE8B9, music = 0xE8D6, layers = 0xE81E, tasks = 0xE9D5, run = 0xE805, dot = 0xEA3B,
}

-- An icon in the middle of the height `h`. Returns the width it takes, 0 where there are no icons.
function T.icon(name, x, y, h, size, color, align)
    if not (ICONS and ICON[name]) then
        return 0.0
    end
    ui.draw_text(utf8.char(ICON[name]), x, y + (h - size) * 0.5, size, color, align or 1, ICONS)
    return size / aspect
end

-- Colours -------------------------------------------------------------------------------------------------------------

function T.mix(a, b, t)
    if t <= 0 then
        return a
    elseif t >= 1 then
        return b
    end
    local out = 0
    for shift = 24, 0, -8 do
        local x, y = (a >> shift) & 0xFF, (b >> shift) & 0xFF
        out = out | (math.floor(x + (y - x) * t + 0.5) << shift)
    end
    return out
end

-- The same colour, `part` (0 to 1) as strong.
function T.faint(color, part)
    return (color & ~0xFF) | math.floor((color & 0xFF) * part + 0.5)
end

-- Shapes --------------------------------------------------------------------------------------------------------------
-- Every edge that is not level or upright leans the same way, "/", at the same angle.

function T.aspect()
    return aspect
end

-- Runs `draw` for another screen than the window's, one that is `shape` times as wide as it is high (the phone's: 0.5).
function T.on(shape, draw)
    aspect = shape
    draw()
    aspect = window
end

-- How far an edge of the height `h` leans, of the window's width.
function T.lean(h)
    return h * LEAN / aspect
end

function T.poly(points, color)
    if SHAPES then
        return ui.draw_poly(points, color)
    end
    local x1, y1, x2, y2 = math.huge, math.huge, -math.huge, -math.huge
    for i = 1, #points, 2 do
        x1, x2 = math.min(x1, points[i]), math.max(x2, points[i])
        y1, y2 = math.min(y1, points[i + 1]), math.max(y2, points[i + 1])
    end
    ui.draw_rect(x1, y1, x2 - x1, y2 - y1, color)
end

local function slanted(x, y, w, h)
    local lean = math.min(T.lean(h), w)
    return { x + lean, y, x + w, y, x + w - lean, y + h, x, y + h }
end

-- A bar with slanted ends.
function T.slant(x, y, w, h, color)
    T.poly(slanted(x, y, w, h), color)
end

-- The corners of a box whose top left corner is cut `tl` high and whose bottom right one `br` high.
local function plate(x, y, w, h, tl, br)
    local points = {}
    local function add(px, py)
        points[#points + 1], points[#points + 2] = px, py
    end
    if tl > 0 then
        add(x, y + tl)
        add(x + T.lean(tl), y)
    else
        add(x, y)
    end
    add(x + w, y)
    if br > 0 then
        add(x + w, y + h - br)
        add(x + w - T.lean(br), y + h)
    else
        add(x + w, y + h)
    end
    add(x, y + h)
    return points
end

function T.plate(x, y, w, h, color, tl, br)
    T.poly(plate(x, y, w, h, tl or 0, br or 0), color)
end

-- The outline of such a box.
function T.outline(x, y, w, h, color, tl, br, width)
    if not ui.draw_line then
        return
    end
    local p = plate(x, y, w, h, tl or 0, br or 0)
    for i = 1, #p, 2 do
        local j = (i + 1) % #p + 1
        ui.draw_line(p[i], p[i + 1], p[j], p[j + 1], width or 0.0011, color)
    end
end

-- The sunset, left to right, in a shape without dents.
local function sunset(points)
    if ui.draw_fade then
        ui.draw_fade(points, SUNSET)
    else
        T.poly(points, C.accent)
    end
end

-- A bar with slanted ends in the colours of the sunset.
function T.glow(x, y, w, h)
    sunset(slanted(x, y, w, h))
end

function T.sunset(x, y, w, h)
    sunset({ x, y, x + w, y, x + w, y + h, x, y + h })
end

function T.line(x, y, w, color)
    ui.draw_rect(x, y, w, 0.0010, color or C.line)
end

-- Darkens the world behind a menu, most of all on the menu's side ("left", "right" or all of it).
function T.dim(side)
    if side and ui.draw_gradient then
        local strong, none = 0x0B0812C8, 0x0B081230
        ui.draw_gradient(-0.1, -0.1, 1.2, 1.2, side == "left" and strong or none, side == "left" and none or strong, true)
    else
        ui.draw_rect(-0.1, -0.1, 1.2, 1.2, 0x0B081290)
    end
end

function T.clip_in(x, y, w, h)
    if ui.clip then
        ui.clip(x, y, w, h)
    end
end

function T.clip_out()
    if ui.unclip then
        ui.unclip()
    end
end

-- Movement ------------------------------------------------------------------------------------------------------------

local FROM = { left = { -0.022, 0 }, right = { 0.022, 0 }, top = { 0, -0.026 }, bottom = { 0, 0.026 } }

-- What is drawn until T.finish() is one thing: it slides in from `side` (or only fades in), and fades away by itself as
-- soon as it is not drawn any more.
function T.begin(name, side)
    if GROUPS then
        local from = FROM[side]
        ui.enter(name, from and from[1] or 0, from and from[2] or 0)
    end
end

function T.finish()
    if GROUPS then
        ui.leave()
    end
end

local depths = {}

-- The part x, y, w, h of a menu that is another one when `page` is; the new page pushes the old one aside. `depth` says
-- which comes after which: a page with a higher number comes from the left, as one reads on in Arabic.
function T.turn(name, page, depth, x, y, w, h)
    local d = depths[name]
    if not d then
        d = { page = page, depth = depth, way = 0 }
        depths[name] = d
    elseif d.page ~= page then
        d.way = (depth >= d.depth) and -1 or 1
        d.page, d.depth = page, depth
    end
    T.clip_in(x, y, w, h)
    if GROUPS then
        ui.enter(name, 0, 0, tostring(page), d.way)
    end
end

function T.turned()
    if GROUPS then
        ui.leave()
    end
    T.clip_out()
end

local moving = {}

-- A number on its way to `target`. It starts there, and moves when the target does; `ms` is how long the first two
-- thirds of the way take. Call it in every frame it is used.
function T.ease(id, target, ms)
    local m = moving[id]
    if not m or m.frame < frame - 1 then
        m = { at = target, frame = frame }
        moving[id] = m
    elseif m.frame ~= frame then
        m.frame = frame
        m.at = m.at + (target - m.at) * (1 - math.exp(-step / (ms or 45)))
        if math.abs(target - m.at) < 0.0006 then
            m.at = target
        end
    end
    return m.at
end

-- Menus ---------------------------------------------------------------------------------------------------------------

T.cut = 0.034 -- how high the cut corners of a frame are
T.head_h = 0.080
T.foot_h = 0.042

-- A plate for something small beside the menus. `accent` marks a state (danger, warning).
function T.panel(x, y, w, h, accent, cut)
    cut = cut or math.min(T.cut, h * 0.45)
    T.plate(x, y, w, h, C.bg, cut, cut)
    T.outline(x, y, w, h, T.faint(C.line, 0.8), cut, cut)
    local lean = T.lean(cut)
    if accent then
        ui.draw_rect(x + lean, y, w - lean, 0.0030, accent)
    else
        T.sunset(x + lean, y, w - lean, 0.0030)
    end
end

-- The frame of a menu with its head: the launcher's mark, the title and a line under it. It grows and shrinks smoothly
-- when `h` changes. Returns where the content begins and where the frame ends.
function T.frame(id, x, y, w, h, title, sub, sub_color)
    h = T.ease(id .. "/h", h)
    T.plate(x, y, w, h, C.bg, T.cut, T.cut)
    -- The mark: a slab in the sunset with the frame's own cut, and the rest of the light behind it.
    local mark, lean = 0.088, T.lean(T.head_h)
    T.plate(x, y, w, T.head_h, C.header, T.cut)
    sunset({ x, y + T.cut, x + T.lean(T.cut), y, x + mark, y, x + mark - lean, y + T.head_h, x, y + T.head_h })
    for i, part in ipairs({ 0.42, 0.22, 0.10 }) do
        T.slant(x + mark - lean + 0.0045 + (i - 1) * 0.0085, y, lean + 0.0045, T.head_h, T.faint(0xFFD98AFF, part))
    end
    ui.draw_text("SMSM", x + 0.012, y + 0.014, 0.0400, C.on_accent, 0, T.font.name)
    ui.draw_text("LAUNCHER", x + 0.0125, y + 0.0545, 0.0118, C.on_accent, 0, T.font.number)
    local right = x + w - T.pad - 0.002
    T.text(title, right, y + 0.013, T.size.title, C.title, 2, T.font.bold)
    T.text(sub, right, y + 0.046, T.size.small, sub_color or C.muted, 2)
    T.sunset(x, y + T.head_h, w, 0.0022)
    T.outline(x, y, w, h, T.faint(C.line, 0.9), T.cut, T.cut)
    return y + T.head_h + 0.0022, y + h
end

-- The end of a frame: what the keys do. `hints` is a list of { key, label }, right to left; `bottom` is where the frame
-- ends. The first ones that fit are shown.
function T.foot(x, bottom, w, hints)
    local y = bottom - T.foot_h
    T.line(x, y, w)
    T.hints(hints, x + T.pad + T.lean(T.cut) * 0.5, y + 0.0095, w - 2 * T.pad - T.lean(T.cut) * 0.5)
end

-- The bar of a list on row `at` (1 is the first), which slides from row to row, and the lines between the rows. Returns
-- a function that gives the colours for the text and the side note of a row.
function T.rows(id, x, y, w, row_h, count, at)
    for i = 1, count - 1 do
        T.line(x + T.pad, y + i * row_h, w - 2 * T.pad, T.faint(C.line, 0.55))
    end
    if not at then
        return function()
            return C.text, C.muted
        end
    end
    local bar = T.ease(id .. "/bar", at)
    T.glow(x - 0.003, y + (bar - 1) * row_h + 0.0015, w + 0.006, row_h - 0.003)
    return function(i, color)
        local on = math.max(0, 1 - math.abs(i - bar) * 1.6)
        return T.mix(color or C.text, C.on_accent, on), T.mix(C.muted, C.on_muted, on)
    end
end

-- A whole list of { label =, note =, icon =, color =, off = }. Draws `per_page` rows, those around `sel`, and returns the
-- row under a moving pointer, the row clicked, and the height it takes.
function T.list(id, list, sel, x, y, w, per_page, row_h)
    row_h = row_h or 0.044
    per_page = per_page or #list
    local first, last, page = T.page(sel, #list, per_page)
    local h = math.min(#list, per_page) * row_h
    T.turn(id .. "/page", page, page, x - 0.004, y, w + 0.008, h)
    local tint = T.rows(id .. page, x, y, w, row_h, last - first + 1, sel - first + 1)
    for i = first, last do
        local it, ry = list[i], y + (i - first) * row_h
        local fg, dim = tint(i - first + 1, it.color)
        if it.off then
            fg = T.faint(fg, 0.45)
        end
        local right = x + w - T.pad - 0.002
        if it.icon and T.icon(it.icon, right - 0.006, ry, row_h, 0.0185, fg) > 0 then
            right = right - 0.020
        end
        local room = right - x - T.pad - 0.006
        if it.note and it.note ~= "" then
            T.label(it.note, x + T.pad + 0.004, ry, row_h, T.size.small, dim, 0)
            room = room - T.width(it.note, T.size.small) - 0.008
        end
        T.label(T.fit(it.label, room, T.size.body), right, ry, row_h, T.size.body, fg, 2)
    end
    T.turned()
    local hover, click = T.touch_rows(x, y, w, row_h, first, last)
    return hover, click, h
end

-- Tabs of the same width, right to left; the light slides to the one that is on. Returns the one clicked.
function T.tabs(id, x, y, w, h, names, on)
    local cell = w / #names
    local lean = T.lean(h)
    local bar = T.ease(id .. "/tab", on)
    for i = 1, #names do
        T.slant(x + w - i * cell - lean * 0.5 + 0.0015, y, cell + lean - 0.003, h, C.inset)
    end
    T.glow(x + w - bar * cell - lean * 0.5 + 0.0015, y, cell + lean - 0.003, h)
    local clicked
    for i, name in ipairs(names) do
        local tx = x + w - i * cell
        local lit = math.max(0, 1 - math.abs(i - bar) * 1.6)
        T.label(T.fit(name, cell - 0.004, T.size.small), tx + cell * 0.5, y, h, T.size.small, T.mix(C.muted, C.on_accent, lit), 1)
        local _, click = T.touch(tx, y, cell, h)
        clicked = click and i or clicked
    end
    return clicked
end

-- A button with slanted ends; a `hot` one is lit. Returns whether the pointer has just moved onto it, and whether it was
-- clicked.
function T.button(id, x, y, w, h, label, hot, color)
    local lit, over = T.ease(id .. "/lit", hot and 1 or 0), T.ease(id .. "/over", T.over(x, y, w, h) and 1 or 0)
    T.slant(x, y, w, h, C.inset)
    if lit > 0 then
        if lit == 1 and not color then
            T.glow(x, y, w, h)
        else
            T.slant(x, y, w, h, T.faint(color or C.accent, lit))
        end
        if over > 0 then
            T.slant(x, y, w, h, T.faint(0xFFFFFFFF, 0.24 * over * lit))
        end
    end
    T.label(label, x + w * 0.5, y, h, T.size.body, T.mix(C.text, C.on_accent, lit), 1)
    return T.touch(x, y, w, h)
end

-- A small label with slanted ends whose right edge is at `x`. Returns its width.
function T.tag(s, x, y, h, color, size)
    size = size or T.size.tiny
    local w = T.width(s, size) + T.lean(h) * 2 + 0.006
    T.slant(x - w, y, w, h, T.faint(color, 0.22))
    T.label(s, x - w * 0.5, y, h, size, color, 1)
    return w
end

-- How much of something there is, from 0 to 1, filled from the right.
function T.meter(x, y, w, h, part, color, back)
    part = math.max(0, math.min(1, part))
    T.slant(x, y, w, h, back or C.inset)
    local fill = math.max(w * part, T.lean(h) * 2)
    if part > 0 then
        if color then
            T.slant(x + w - fill, y, fill, h, color)
        else
            T.glow(x + w - fill, y, fill, h)
        end
    end
end

-- A value between two arrows. Returns -1 or 1 when one of them is clicked.
function T.stepper(x, y, w, h, s, color)
    local lean, box, by = T.lean(h), h / aspect * 1.05 + T.lean(h), 0
    for _, side in ipairs({ -1, 1 }) do
        local bx = side < 0 and x or x + w - box
        local over, click = T.touch(bx, y, box, h)
        T.slant(bx, y, box, h, over and C.accent or C.inset)
        local fg = over and C.on_accent or C.title
        if T.icon(side < 0 and "left" or "right", bx + box * 0.5, y, h, h * 0.5, fg) == 0 then
            T.label(side < 0 and "<" or ">", bx + box * 0.5, y, h, h * 0.6, fg, 1)
        end
        by = click and side or by
    end
    T.slant(x + box - lean + 0.0014, y, w - 2 * (box - lean) - 0.0028, h, T.faint(C.inset, 0.55))
    T.label(T.fit(s, w - 2 * box - 0.002, T.size.small), x + w * 0.5, y, h, T.size.small, color or C.text, 1)
    return by ~= 0 and by or nil
end

-- A line, and under it the title of what follows, with a note at the left end.
function T.section(title, x, y, w, h, icon, note)
    T.line(x, y, w)
    local right = x + w - T.pad - 0.002
    if icon then
        right = right - T.icon(icon, right - 0.006, y, h, 0.0165, C.title) * 1.7
    end
    T.label(title, right, y, h, T.size.small, C.title, 2)
    if note then
        T.label(note, x + T.pad + 0.004, y, h, T.size.small, C.title, 0)
    end
end

-- A switch; `x` is its left end.
function T.switch(id, x, y, h, on)
    local w, bh = 0.030, 0.0165
    local at = T.ease(id .. "/on", on and 1 or 0)
    y = y + (h - bh) * 0.5
    T.slant(x, y, w, bh, T.mix(0x4B3F5EFF, C.ok, at))
    T.slant(x + 0.0016 + (w * 0.5 - 0.0004) * (1 - at), y + 0.0026, w * 0.5 - 0.0028, bh - 0.0052, C.text)
    return w
end

-- The mouse -----------------------------------------------------------------------------------------------------------

-- The mouse in menus. A menu calls T.use_mouse() every frame it is open; the game then gets no clicks and a
-- pointer is drawn. Positions are fractions of the window, as in the drawing calls.
local mouse = { moved = false, clicked = false, held = false, dx = 0.0, back = false, wheel = 0, down = true, back_down = true, used = false }

function T.use_mouse()
    if input.mouse and input.take_mouse then
        input.take_mouse()
        mouse.used = true
    end
end

local function read_mouse()
    if not input.mouse then
        return
    end
    local x, y, buttons, total = input.mouse()
    -- The first frame of a menu only learns what is held, so the click that opened it does not press a row.
    local live = mouse.used and x ~= nil
    local down = (buttons or 0) % 2 == 1
    mouse.clicked = live and down and not mouse.down
    if mouse.clicked then
        mouse.from_x, mouse.from_y = x, y
    end
    mouse.held = live and down and mouse.from_x ~= nil and (mouse.held or mouse.clicked)
    mouse.dx = (mouse.held and mouse.x) and x - mouse.x or 0.0
    mouse.down = down or not live
    local back_down = ((buttons or 0) // 2) % 2 == 1
    mouse.back = live and back_down and not mouse.back_down
    mouse.back_down = back_down or not live
    mouse.moved = live and mouse.x ~= nil and (math.abs(x - mouse.x) > 0.0008 or math.abs(y - mouse.y) > 0.0008)
    -- A touchpad sends parts of a notch: they add up instead of each counting as one.
    local turned = (live and mouse.total) and total - mouse.total or 0
    mouse.wheel = (turned >= 0) and turned // 120 or -(-turned // 120)
    if not (live and mouse.total) then
        mouse.total = live and total or nil
    else
        mouse.total = mouse.total + mouse.wheel * 120
    end
    mouse.x, mouse.y = live and x or nil, live and y or nil
    mouse.used = false
end

function T.over(x, y, w, h)
    return mouse.x ~= nil and mouse.x >= x and mouse.x < x + w and mouse.y >= y and mouse.y < y + h
end

-- Whether the pointer has just moved onto (or within) the box, and whether it was clicked.
function T.touch(x, y, w, h)
    local over = T.over(x, y, w, h)
    return over and mouse.moved, over and mouse.clicked
end

-- The same for a list of rows: the index under a moving pointer and the index clicked, or nil.
function T.touch_rows(x, y, w, row_h, first, last)
    for i = first, last do
        local hover, click = T.touch(x, y + (i - first) * row_h, w, row_h)
        if hover or click then
            return i, click and i or nil
        end
    end
end

-- How far the pointer went since the last frame while the left button, pressed inside the box, is held.
function T.drag(x, y, w, h)
    if not mouse.held then
        return 0.0
    end
    local fx, fy = mouse.from_x, mouse.from_y
    return (fx >= x and fx < x + w and fy >= y and fy < y + h) and mouse.dx or 0.0
end

-- The right button goes back in every menu.
function T.mouse_back()
    return mouse.back
end

-- For a menu that opens another page by the mouse: the page may be drawn later in the same frame, and what lies under
-- the pointer there was not meant.
function T.spend_click()
    mouse.clicked, mouse.held, mouse.back, mouse.wheel, mouse.dx = false, false, false, 0, 0.0
end

-- Wheel notches since the last frame, up is positive.
function T.wheel()
    return mouse.wheel
end

local function draw_pointer()
    if not mouse.used or not mouse.x then
        return
    end
    local function arrow(x, y, size, color)
        local w = size / aspect
        T.poly({ x, y, x + w * 0.72, y + size * 0.58, x + w * 0.30, y + size * 0.62, x, y + size }, color)
    end
    arrow(mouse.x - 0.0011, mouse.y - 0.0030, 0.0325, C.on_accent)
    arrow(mouse.x, mouse.y, 0.0255, C.title)
end

-- Keys and pages -------------------------------------------------------------------------------------------------------

-- Shortcut keys the player can change. A script declares its key with T.bind and reads it with T.key(id) every time;
-- key_binds shows them and keeps them on the server.
local KEY_NAMES = {
    [0x09] = "Tab", [0x14] = "Caps", [0x20] = "Space", [0x21] = "PgUp", [0x22] = "PgDn", [0x23] = "End", [0x24] = "Home",
    [0x2D] = "Ins", [0x2E] = "Del", [0x6A] = "Num *", [0x6B] = "Num +", [0x6D] = "Num -", [0x6F] = "Num /",
    [0xBA] = ";", [0xBB] = "=", [0xBC] = ",", [0xBD] = "-", [0xBE] = ".", [0xBF] = "/", [0xC0] = "`",
    [0xDB] = "[", [0xDC] = "\\", [0xDD] = "]", [0xDE] = "'",
}
for vk = 0x30, 0x39 do KEY_NAMES[vk] = string.char(vk) end
for vk = 0x41, 0x5A do KEY_NAMES[vk] = string.char(vk) end
for i = 1, 12 do KEY_NAMES[0x6F + i] = "F" .. i end
local BINDABLE = {}
for vk in pairs(KEY_NAMES) do BINDABLE[#BINDABLE + 1] = vk end
table.sort(BINDABLE)
-- Keys the game's keyboard layout starts with (VODKA's bindings.ini).
local GAME_KEYS = "WASDRFQECVXHGNI123456789"

local binds, by_id = {}, {}

function T.bind(id, label, vk)
    local b = by_id[id]
    if not b then
        b = { id = id, vk = vk }
        by_id[id] = b
        binds[#binds + 1] = b
    end
    b.label, b.default = label, vk
end

function T.binds()
    return binds
end

function T.bindable()
    return BINDABLE
end

function T.key(id)
    return by_id[id] and by_id[id].vk or 0
end

-- The name of a key, given its number or the action it belongs to.
function T.key_name(key)
    return KEY_NAMES[type(key) == "string" and T.key(key) or key] or "?"
end

function T.game_uses(vk)
    return vk == 0x09 or vk == 0x14 or vk == 0x20 or (#KEY_NAMES[vk] == 1 and GAME_KEYS:find(KEY_NAMES[vk], 1, true) ~= nil)
end

-- Gives an action a key. An action that had it gets the old one and is returned.
function T.set_key(id, vk)
    local b = by_id[id]
    if not b or not KEY_NAMES[vk] then
        return nil
    end
    local other = nil
    for _, o in ipairs(binds) do
        if o ~= b and o.vk == vk then
            o.vk = b.vk
            other = o
        end
    end
    b.vk = vk
    return other
end

function T.reset_keys()
    for _, b in ipairs(binds) do
        b.vk = b.default
    end
end

-- Page window for a list: first index, last index, page number, page count.
function T.page(sel, total, per_page)
    local pages = math.max(1, math.ceil(total / per_page))
    local page = math.max(1, math.min(pages, math.ceil(sel / per_page)))
    local first = (page - 1) * per_page + 1
    return first, math.min(total, first + per_page - 1), page, pages
end

-- Key hints ------------------------------------------------------------------------------------------------------------

-- A key cap and what it does, one after the other from right to left; `hints` is a list of { key, label }. What does not
-- fit goes into the next one of `lines` lines, and after the last one it is left out.
function T.hints(hints, x, y, w, lines)
    local h, line, right = 0.0225, 1, x + w
    for _, hint in ipairs(hints) do
        local cap = math.max(T.width(hint[1], T.size.tiny, T.font.number) + 0.008, 0.017) + T.lean(h)
        local takes = cap + 0.004 + T.width(hint[2], T.size.tiny)
        if right - takes < x and right < x + w then
            line, right = line + 1, x + w
        end
        if line > (lines or 1) then
            return
        end
        local hy = y + (line - 1) * 0.0265
        T.slant(right - cap, hy, cap, h, C.inset)
        T.label(hint[1], right - cap * 0.5, hy, h, T.size.tiny, C.title, 1, T.font.number)
        T.label(hint[2], right - cap - 0.004, hy, h, T.size.tiny, C.muted, 2)
        right = right - takes - 0.012
    end
end

-- Toasts --------------------------------------------------------------------------------------------------------------

-- Top centre, the oldest above. A new message with the same key replaces the old one.
local toasts = {}
local MAX_TOASTS = 4
local TOAST_ICON = { ok = "ok", warn = "warn", danger = "close", info = "info" }

function T.toast(key, msg, kind, ms, sub, icon)
    local entry = nil
    for _, t in ipairs(toasts) do
        if t.key == key then
            entry = t
        end
    end
    if not entry then
        entry = { key = key }
        toasts[#toasts + 1] = entry
        if #toasts > MAX_TOASTS then
            table.remove(toasts, 1)
        end
    end
    entry.msg = tostring(msg)
    entry.sub = sub
    entry.color = C[kind] or C.accent
    entry.icon = icon or TOAST_ICON[kind] or "bolt"
    -- The time runs from when it is seen, not under the loading screen.
    entry.ms, entry.until_ms = ms or 3500, nil
end

-- What the bridge itself has to say, such as that a character does not load here.
rfo.on_net("rfo:notice", function(msg)
    T.toast("notice/" .. msg, msg, "info", 4000)
end)

local function draw_toasts()
    if not T.visible() then
        return
    end
    for i = #toasts, 1, -1 do
        local t = toasts[i]
        t.until_ms = t.until_ms or clock + t.ms
        if clock >= t.until_ms then
            table.remove(toasts, i)
        end
    end
    local y = 0.024
    for _, t in ipairs(toasts) do
        local h = t.sub and 0.064 or 0.044
        local lean, badge = T.lean(h), 0.030 + T.lean(h)
        local text = math.max(T.width(t.msg, T.size.body), t.sub and T.width(t.sub, T.size.small) or 0)
        local w = math.min(0.480, math.max(0.180, text + badge + lean + 0.020))
        local x, ty = 0.5 - w * 0.5, T.ease("toast/" .. t.key, y)
        T.begin("toast/" .. t.key, "top")
        T.slant(x, ty, w, h, C.bg)
        T.slant(x + w - badge, ty, badge, h, t.color)
        T.icon(t.icon, x + w - badge * 0.5, ty, h, 0.0200, C.on_accent)
        local right, room = x + w - badge - 0.006, w - badge - lean - 0.010
        if t.sub then
            T.label(T.fit(t.msg, room, T.size.body), right, ty + 0.006, 0.028, T.size.body, C.text, 2)
            T.label(T.fit(t.sub, room, T.size.small), right - lean * 0.4, ty + 0.033, 0.024, T.size.small, C.muted, 2)
        else
            T.label(T.fit(t.msg, room, T.size.body), right, ty, h, T.size.body, C.text, 2)
        end
        T.finish()
        y = y + h + 0.008
    end
    T.toasts_bottom = y
end

-- Registering from inside the first frame puts the toast stack after every other hook, so it draws on top.
local registered = false
rfo.on_tick(function()
    local now = rfo.now_ms()
    step, clock, frame = math.max(1, math.min(50, now - clock)), now, frame + 1
    window = ui.aspect and ui.aspect() or window
    aspect = window
    if frame % 1024 == 0 then
        for id, m in pairs(moving) do
            if m.frame < frame - 1024 then
                moving[id] = nil
            end
        end
    end
    read_mouse()
    if not registered then
        registered = true
        rfo.on_tick(function()
            draw_toasts()
            draw_pointer()
        end)
    end
end)

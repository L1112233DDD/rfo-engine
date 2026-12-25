-- resources/phone/client/look.lua
-- CLIENT-SIDE ONLY: how the SMSM phone looks: the kit's shapes and its one angle, in the sizes of a small screen and in
-- the light of the theme. Everything here is for the phone's own screen, a picture of 512 x 1024, and is drawn inside
-- T.on(0.5, ...): x and y run from 0 to 1 across and down it, sizes are fractions of its height.
-- The phone is painted again only when something on it changes, so nothing here moves on and on.
assert(rfo.side == "client", "phone/client/look.lua must run on client")

local T = rfo_ui
local C = T.c
local L = {}
_G.rfo_phone_look = L

local SIZE = { title = 0.0360, body = 0.0265, small = 0.0215, tiny = 0.0195 }
-- The frame of an app: its content is up to nine rows high, and keeps PAD from the sides.
local X, TOP, W = 0.035, 0.058, 0.930
local HEAD, FOOT, CUT, PAD, ROW = 0.098, 0.052, 0.034, 0.050, 0.083
local LEFT, RIGHT = X + PAD, X + W - PAD
local CONTENT = TOP + HEAD + 0.003
-- The home screen: the tiles, and what is above and under them, are as wide as three of them.
local TILE = { x = 0.060, y = 0.300, w = 0.282, h = 0.1420, gap_x = 0.0170, gap_y = 0.0120, cut = 0.030, columns = 3 }
local GRID_W = 3 * TILE.w + 2 * TILE.gap_x
local BUBBLE = { w = 0.660, line = 0.0330, name = 0.0270, pad = 0.0110, cut = 0.0180, gap = 0.0120 }
local INPUT = { line = 0.0330, pad = 0.0165, lines = 3 }

L.row_h, L.columns, L.full = ROW, TILE.columns, 9 * ROW

-- The wallpaper from top to bottom, and the light of the theme from its dark end to its bright one.
L.themes = {
    { id = "sunset", label = "غروب SMSM", 0x2A1238FF, 0xB23A63FF, 0xFF9A62FF, 0xD9486AFF, 0xFF7F5CFF, 0xFFD98AFF },
    { id = "ocean", label = "بحر", 0x061A33FF, 0x0E5E86FF, 0x35C2B5FF, 0x2B93C4FF, 0x35C2B5FF, 0xB4F0D8FF },
    { id = "night", label = "ليل", 0x050508FF, 0x12121CFF, 0x24243AFF, 0x6C6CF0FF, 0x7F8CFFFF, 0xCBD3FFFF },
    { id = "palm", label = "نخيل", 0x07211AFF, 0x14614AFF, 0xA5D06CFF, 0x4FB477FF, 0x9BD45CFF, 0xEAF2A4FF },
    { id = "rose", label = "وردي", 0x35102AFF, 0xC04A8EFF, 0xFFB7C9FF, 0xDB5597FF, 0xFF7DB4FF, 0xFFD6E2FF },
}
L.theme = L.themes[1]

-- The six colours of this moment: a new theme grows out of the old one.
local before, now, changes = L.theme, L.theme, 0

function L.set_theme(id)
    for _, t in ipairs(L.themes) do
        if t.id == id and t ~= L.theme then
            L.theme, before, changes = t, now, changes + 1
        end
    end
end

-- Shapes and small parts ----------------------------------------------------------------------------------------------

-- A shape without dents in the light of the theme, `part` (0 to 1) as strong.
local function shine(points, part)
    if ui.draw_fade then
        ui.draw_fade(points, { T.faint(now[4], part), T.faint(now[5], part), T.faint(now[6], part) })
    else
        T.poly(points, T.faint(now[5], part))
    end
end

local function glow(x, y, w, h)
    local lean = math.min(T.lean(h), w)
    shine({ x + lean, y, x + w, y, x + w - lean, y + h, x, y + h }, 1)
end

local function chip_width(s, h, size, font)
    return T.width(s, size, font) + T.lean(h) * 1.5 + 0.018
end

-- A text on a bar with slanted ends whose left edge is at `x`. Returns how wide the bar is.
local function chip(s, x, y, h, color, ink, size, font)
    local w = chip_width(s, h, size, font)
    T.slant(x, y, w, h, color)
    T.label(s, x + w * 0.5, y, h, size, ink, 1, font)
    return w
end

-- How many are new; `on` says how much of the light is under it.
local function badge(x, y, h, count, on)
    local color, ink = T.mix(C.danger, C.on_accent, on), T.mix(C.on_accent, now[6], on)
    return chip(count > 9 and "9+" or tostring(count), x, y, h, color, ink, SIZE.small, T.font.number)
end

-- The picture of an app; a bridge without the icons gets the first letter of its name.
local function picture(icon, label, x, y, h, size, color)
    if T.icon(icon, x, y, h, size, color) == 0 then
        local name = label:gsub("^ال", "")
        T.label(utf8.char(utf8.codepoint(name, 1)), x, y, h, size * 0.8, color, 1, T.font.bold)
    end
end

-- The screen ----------------------------------------------------------------------------------------------------------

local RAYS = { { -0.66, 0.40, 0.10 }, { -0.20, 0.10, 0.12 }, { -0.06, 0.05, 0.09 }, { 0.03, 0.025, 0.06 } }

local function wallpaper(shade)
    local t = 1 - changes + T.ease("phone/theme", changes, 90)
    now = {}
    for i, color in ipairs(L.theme) do
        now[i] = T.mix(before[i], color, t)
    end
    -- 0.5625 is a whole pixel of the 1024 high screen, so the two halves meet without a line between them.
    ui.draw_gradient(0.0, 0.0, 1.0, 0.5625, now[1], now[2], false, 0.0)
    ui.draw_gradient(0.0, 0.5625, 1.0, 0.4375, now[2], now[3], false, 0.0)
    if ui.draw_poly then
        for _, ray in ipairs(RAYS) do
            T.slant(ray[1], 0.0, 1.0 + ray[2], 1.0, T.faint(now[6], ray[3]))
        end
    end
    if shade > 0 then
        ui.draw_rect(0.0, 0.0, 1.0, 1.0, T.faint(0x0A061298, shade))
    end
end

local function status_bar(clock, ping, part)
    local y, h, font = 0.0165, 0.0310, T.font.name
    local w = chip_width("SMSM", h, 0.0240, font) + 0.012
    T.slant(TILE.x, y, w, h, now[5])
    T.label("SMSM", TILE.x + w * 0.5, y, h, 0.0240, C.on_accent, 1, font)
    T.label(clock, TILE.x + w + 0.030, y, h, 0.0235, T.faint(C.text, part), 0, T.font.number)
    local color = ping <= 0 and C.muted or ping < 80 and C.ok or ping < 160 and C.warn or C.danger
    local right = TILE.x + GRID_W
    if T.icon("signal", right - 0.024, y, h, 0.0235, color) > 0 then
        right = right - 0.062
    end
    T.label(ping > 0 and ping .. " ms" or "...", right, y, h, 0.0215, C.text, 2, T.font.number)
end

-- The frame, the same behind all apps: `part` of it is there while the first one opens and the last one closes.
local function frame(h, part)
    if part <= 0 then
        return
    end
    local mark, lean, y = 0.250, T.lean(HEAD), TOP + HEAD
    T.plate(X, TOP, W, h, T.faint(C.bg, 0.88 * part), CUT, CUT)
    T.plate(X, TOP, W, HEAD, T.faint(C.header, 0.80 * part), CUT)
    shine({ X, TOP + CUT, X + T.lean(CUT), TOP, X + mark, TOP, X + mark - lean, y, X, y }, part)
    for i, light in ipairs({ 0.42, 0.22, 0.10 }) do
        T.slant(X + mark - lean + 0.013 + (i - 1) * 0.026, TOP, lean + 0.013, HEAD, T.faint(now[6], light * part))
    end
    shine({ X, y, X + W, y, X + W, y + 0.003, X, y + 0.003 }, part)
    T.line(X, TOP + h - FOOT, W, T.faint(C.line, part))
    T.outline(X, TOP, W, h, T.faint(C.line, 0.9 * part), CUT, CUT, 0.0016)
end

-- How high the content of the app is, and where it ends while the frame still grows or shrinks to that.
local content, bottom = 0, CONTENT

-- What does not turn with the pages: the wallpaper, the status bar and, behind an app whose content is `h` high, the
-- frame. The home screen has none, and shows the time itself.
function L.screen(clock, ping, h)
    local part = T.ease("phone/app", h and 1 or 0)
    content = h or content
    bottom = CONTENT + T.ease("phone/h", content, 55)
    wallpaper(part)
    status_bar(clock, ping, part)
    frame(bottom + FOOT - TOP, part)
end

-- Key caps and what they do, from right to left.
local function hints(list, y)
    local h, right = 0.0310, RIGHT
    for _, hint in ipairs(list) do
        local cap = chip_width(hint[1], h, SIZE.tiny, T.font.number)
        chip(hint[1], right - cap, y, h, C.inset, now[6], SIZE.tiny, T.font.number)
        right = right - cap - 0.012
        T.label(hint[2], right, y, h, SIZE.tiny, C.muted, 2)
        right = right - T.width(hint[2], SIZE.tiny) - 0.030
    end
end

-- What an app says of itself. Returns where its content begins.
function L.head(icon, title, sub, sub_color)
    picture(icon, title, X + 0.100, TOP, HEAD, 0.0500, C.on_accent)
    local font, y, h = T.font.bold, TOP, HEAD
    if sub then
        T.label(sub, RIGHT, TOP + 0.057, 0.030, SIZE.small, sub_color or C.muted, 2)
        y, h = TOP + 0.008, 0.050
    end
    T.label(T.fit(title, W - PAD - 0.330, SIZE.title, font), RIGHT, y, h, SIZE.title, now[6], 2, font)
    return CONTENT
end

-- What the keys do, and which page of how many it is.
function L.foot(list, page, pages)
    local y = bottom + 0.0105
    hints(list, y)
    if (pages or 1) > 1 then
        T.label(page .. "/" .. pages, LEFT, y, 0.0310, SIZE.small, now[6], 0, T.font.number)
    end
end

-- Rows ----------------------------------------------------------------------------------------------------------------

-- One row; `on` says how much of the light is on it. Only what players wrote may be too long.
local function draw_row(r, y, on)
    local function ink(color)
        return T.mix(color, C.on_accent, on)
    end
    local function fit(s, room, size)
        return r.long and T.fit(s, room, size) or s
    end
    local left, right = LEFT + 0.010, RIGHT
    if r.icon and T.icon(r.icon, right - 0.034, y, ROW, 0.0360, ink(r.icon_color or now[6])) > 0 then
        right = right - 0.092
    end
    if r.theme then
        T.slant(left - 0.007, y + 0.0220, 0.212, 0.0390, C.on_accent)
        for i = 0, 2 do
            T.slant(left + i * 0.0600, y + 0.0255, 0.0780, 0.0320, r.theme[4 + i])
        end
        left = left + 0.225
    end
    local two = r.sub or r.tag
    local y1, h1 = y + (two and 0.006 or 0), two and 0.040 or ROW
    local room = right - left
    if r.value then
        local w = T.width(r.value, SIZE.small)
        if r.turn then
            left = left + 0.026
            T.icon("left", left - 0.022, y1, h1, 0.0170, T.faint(C.on_accent, on))
            T.icon("right", left + w + 0.022, y1, h1, 0.0170, T.faint(C.on_accent, on))
        end
        T.label(r.value, left, y1, h1, SIZE.small, ink(r.turn and C.text or C.muted), 0)
        room = right - left - w - (r.turn and 0.040 or 0.020)
    end
    T.label(fit(r.label, room, SIZE.body), right, y1, h1, SIZE.body, ink(C.text), 2)
    if not two then
        return
    end
    local y2, h2 = y + 0.046, 0.028
    room = right - left
    if (r.badge or 0) > 0 then
        room = room - 0.020 - badge(left, y2, h2, r.badge, on)
    elseif r.part then
        T.meter(left, y2 + 0.009, 0.170, 0.011, r.part, ink(r.part_color), T.mix(C.inset, 0x1A0F1E48, on))
        room = room - 0.190
    end
    if r.tag then
        T.tag(T.fit(r.tag, room - 2 * T.lean(h2) - 0.006, SIZE.tiny), right, y2, h2, ink(r.tag_color), SIZE.tiny)
    else
        T.label(fit(r.sub, room, SIZE.small), right, y2, h2, SIZE.small, ink(C.muted), 2)
    end
end

-- Rows of { label =, sub =, value =, icon =, badge =, tag =, part =, theme = }, `per_page` of them, with the light on row
-- `sel`. Returns where they end, which page they are and of how many.
function L.list(id, list, sel, y, per_page)
    local first, last, page, pages = T.page(sel, #list, per_page)
    T.turn(id .. "/page", page, page, X - 0.020, y, W + 0.040, math.max(0, bottom - y))
    for i = 1, last - first do
        T.line(LEFT, y + i * ROW, W - 2 * PAD, T.faint(C.line, 0.75))
    end
    local bar = T.ease(id .. page .. "/bar", sel - first + 1)
    glow(X - 0.012, y + (bar - 1) * ROW + 0.0025, W + 0.024, ROW - 0.005)
    for i = first, last do
        local at = i - first + 1
        draw_row(list[i], y + (at - 1) * ROW, math.max(0, 1 - math.abs(at - bar) * 1.6))
    end
    T.turned()
    return y + math.min(#list, per_page) * ROW, page, pages
end

-- The home screen -----------------------------------------------------------------------------------------------------

-- The time and a line under it, further up when `news` need the room.
function L.clock(time, line, news)
    local y = 0.094 - 0.034 * T.ease("phone/news", news and 1 or 0)
    T.label(time, 0.5, y, 0.110, 0.1180, C.text, 1, T.font.name)
    T.label(line, 0.5, y + 0.109, 0.032, 0.0245, now[6], 1)
end

-- That there are new messages, and the last of them.
function L.news(count, text)
    local x, y, w, h = TILE.x, 0.2130, GRID_W, 0.0740
    local lean, slab = T.lean(h), 0.190
    T.begin("phone/new", "top")
    T.slant(x, y, w, h, T.faint(C.bg, 0.94))
    glow(x + w - slab, y, slab, h)
    T.label(count > 9 and "9+" or tostring(count), x + w - slab * 0.5, y, h, 0.0480, C.on_accent, 1, T.font.name)
    local right, room = x + w - slab - 0.012, w - slab - lean - 0.030
    T.label(count == 1 and "رسالة جديدة" or "رسائل جديدة", right, y + 0.007, 0.034, 0.0245, now[6], 2)
    T.label(T.fit(text, room, SIZE.small), right - lean * 0.4, y + 0.040, 0.028, SIZE.small, C.text, 2)
    T.finish()
end

-- The apps, { icon =, label =, note =, badge = }, from right to left with the light on number `sel`.
function L.grid(list, sel)
    local w, h, cut = TILE.w, TILE.h, TILE.cut
    local function place(col, line)
        return TILE.x + GRID_W - w - col * (w + TILE.gap_x), TILE.y + line * (h + TILE.gap_y)
    end
    local glass = T.faint(T.mix(C.bg, now[6], 0.10), 0.76)
    for i = 0, #list - 1 do
        local x, y = place(i % TILE.columns, i // TILE.columns)
        T.plate(x, y, w, h, glass, cut, cut)
    end
    local col, line = T.ease("phone/col", (sel - 1) % TILE.columns), T.ease("phone/line", (sel - 1) // TILE.columns)
    local x, y = place(col, line)
    local lean = T.lean(cut)
    shine({ x, y + cut, x + lean, y, x + w, y, x + w, y + h - cut, x + w - lean, y + h, x, y + h }, 1)
    for i, a in ipairs(list) do
        local c, l = (i - 1) % TILE.columns, (i - 1) // TILE.columns
        local on = math.max(0, 1 - math.max(math.abs(c - col), math.abs(l - line)) * 1.6)
        x, y = place(c, l)
        picture(a.icon, a.label, x + w * 0.5, y + 0.014, 0.056, 0.0500, T.mix(now[6], C.on_accent, on))
        T.label(a.label, x + w * 0.5, y + 0.073, 0.034, 0.0250, T.mix(C.text, C.on_accent, on), 1)
        if a.note then
            T.label(a.note, x + w * 0.5, y + 0.106, 0.026, SIZE.tiny, T.mix(C.muted, C.on_accent, on), 1)
        end
        if (a.badge or 0) > 0 then
            badge(x - 0.010, y - 0.006, 0.034, a.badge, 0)
        end
    end
end

function L.home_foot(list)
    T.slant(TILE.x, 0.9250, GRID_W, 0.0460, T.faint(C.bg, 0.86))
    hints(list, 0.9325)
end

-- The parts of single apps --------------------------------------------------------------------------------------------

L.cells_h = 0.130

-- Three things about a player beside each other, { icon =, label =, value =, color = }. Returns where they end.
function L.cells(list, y)
    local h = 0.106
    local lean, gap = ui.draw_poly and T.lean(h) or 0, 0.012
    local w = (W - 0.040 - lean - 2 * gap) / 3
    for i, cell in ipairs(list) do
        local x = X + W - 0.020 - lean - i * w - (i - 1) * gap
        local middle = x + (w + lean) * 0.5
        T.slant(x, y + 0.012, w + lean, h, T.faint(C.inset, 0.85))
        if T.icon(cell.icon, middle + lean * 0.12, y + 0.022, 0.044, 0.0360, cell.color) == 0 then
            T.label(cell.label, middle, y + 0.026, 0.036, SIZE.small, cell.color, 1)
        end
        T.label(cell.value, middle - lean * 0.10, y + 0.070, 0.036, SIZE.body, C.text, 1)
    end
    return y + L.cells_h
end

L.level_h = 0.083

-- The own microphone: how loud it is, or why it does not work.
function L.level(y, part, trouble)
    T.line(X, y, W)
    if trouble then
        for i, line in ipairs(L.wrap(trouble, RIGHT - LEFT, 2, SIZE.small)) do
            T.label(line, RIGHT, y + 0.010 + (i - 1) * 0.032, 0.032, SIZE.small, C.warn, 2)
        end
        return
    end
    T.label("تكلم وشوف المؤشر يتحرك", RIGHT, y + 0.010, 0.032, SIZE.small, C.muted, 2)
    -- In steps, so that breathing does not paint the phone again in every frame.
    T.meter(LEFT, y + 0.050, RIGHT - LEFT, 0.016, math.floor(part * 24 + 0.5) / 24, now[5])
end

-- A conversation ------------------------------------------------------------------------------------------------------

-- The lines of a message and how wide they are, worked out once.
local wrapped, kept = {}, 0
local function lines_of(text)
    if not wrapped[text] then
        if kept >= 100 then
            wrapped, kept = {}, 0
        end
        local lines, w = L.wrap(text, BUBBLE.w - 0.060, nil, SIZE.body), 0
        for _, line in ipairs(lines) do
            w = math.max(w, T.width(line, SIZE.body))
        end
        wrapped[text], kept = { lines = lines, w = w }, kept + 1
    end
    return wrapped[text]
end

-- Messages of { text =, mine =, name =, when =, sending = }, the newest first, from the bottom upwards as far as they are
-- seen. They glide up for a new one.
local function bubbles(list, top, low)
    local glide = math.max(0, math.min(1, #list - T.ease("phone/talk", #list, 60)))
    T.clip_in(0.0, top, 1.0, math.max(0, low - top))
    local y = low - 0.004
    for i, m in ipairs(list) do
        local body = lines_of(m.text)
        local h = #body.lines * BUBBLE.line + 2 * BUBBLE.pad + (m.name and BUBBLE.name or 0)
        if i == 1 and ui.clip then
            y = y + glide * (h + BUBBLE.gap)
        end
        y = y - h - BUBBLE.gap
        if y + h < top or (y < top and not ui.clip) then
            break
        end
        local name = m.name and T.fit(m.name, BUBBLE.w - 0.060, SIZE.small)
        local w = math.max(body.w, name and T.width(name, SIZE.small) or 0, 0.060) + 0.060
        local x = m.mine and X + W - 0.030 - w or X + 0.030
        T.plate(x, y, w, h, T.faint(m.mine and now[5] or C.inset, m.sending and 0.45 or 1), BUBBLE.cut, BUBBLE.cut)
        local ty = y + BUBBLE.pad
        if name then
            T.label(name, x + w - 0.030, ty, BUBBLE.name, SIZE.small, now[6], 2)
            ty = ty + BUBBLE.name
        end
        local ink = (m.mine and not m.sending) and C.on_accent or C.text
        for n, line in ipairs(body.lines) do
            T.label(line, x + w - 0.030, ty + (n - 1) * BUBBLE.line, BUBBLE.line, SIZE.body, ink, 2)
        end
        T.label(m.when, m.mine and x - 0.012 or x + w + 0.012, y + h - 0.030, 0.026, SIZE.tiny, C.muted, m.mine and 2 or 0)
    end
    T.clip_out()
end

-- The conversation, and under it what is being written; `left` is how many characters still fit into the message.
function L.talk(list, draft, left)
    local lines = L.wrap(draft, W - 0.130, nil, SIZE.body)
    local shown = math.max(1, math.min(#lines, INPUT.lines))
    local h = T.ease("phone/input", shown * INPUT.line) + 2 * INPUT.pad
    local x, w, low = X + 0.020, W - 0.040, bottom - 0.012
    local y = low - h
    if #list == 0 then
        T.icon("chat", 0.5, CONTENT, y - CONTENT - 0.060, 0.0700, C.line)
        T.label("ما فيه رسائل بعد", 0.5, CONTENT + (y - CONTENT) * 0.5 + 0.024, 0.036, SIZE.small, C.muted, 1)
    end
    bubbles(list, CONTENT, y - 0.006)
    T.plate(x, y, w, h, C.inset, 0.022, 0.022)
    T.plate(x + w - 0.012, y, 0.012, h - 0.022, now[5])
    local right = x + w - 0.034
    if draft == "" then
        T.label("اكتب رسالتك...", right, y, h, SIZE.body, C.muted, 2)
        return
    end
    -- The end of it, where it is written; a space at the end is seen too.
    local first = #lines - shown + 1
    for i = first, math.max(first, #lines) do
        local s = (first > 1 and i == first and "…" or "") .. (lines[i] or "")
        if i >= #lines then
            s = s .. (draft:sub(-1) == " " and " " or "") .. "|"
        end
        T.label(s, right, low - INPUT.pad - (first + shown - i) * INPUT.line, INPUT.line, SIZE.body, C.text, 2)
    end
    if left <= 40 then
        T.label(tostring(left), x + 0.024, low - INPUT.pad - INPUT.line, INPUT.line, SIZE.small, left > 0 and C.muted or C.warn, 0,
            T.font.number)
    end
end

-- Splits a text into lines, at spaces where there are any: of at most `room` characters, or, with the `size` of the text,
-- as wide as `room` at most.
function L.wrap(text, room, max_lines, size)
    local function fits(s)
        if size then
            return T.width(s, size) <= room
        end
        return (utf8.len(s) or 0) <= room
    end
    local lines, line = {}, ""
    for word in text:gmatch("%S+") do
        local longer = line == "" and word or line .. " " .. word
        if line ~= "" and not fits(longer) then
            lines[#lines + 1] = line
            longer = word
        end
        while not fits(longer) do -- one word alone is longer than a line
            local low, high = 1, utf8.len(longer) - 1
            while low < high do
                local mid = (low + high + 1) // 2
                if fits(longer:sub(1, utf8.offset(longer, mid + 1) - 1)) then
                    low = mid
                else
                    high = mid - 1
                end
            end
            local cut = utf8.offset(longer, low + 1)
            lines[#lines + 1], longer = longer:sub(1, cut - 1), longer:sub(cut)
        end
        line = longer
    end
    if line ~= "" then
        lines[#lines + 1] = line
    end
    if max_lines and #lines > max_lines then
        local last = lines[max_lines]
        while last ~= "" and not fits(last .. "…") do
            last = last:sub(1, utf8.offset(last, -1) - 1)
        end
        lines[max_lines] = last .. "…"
        for i = #lines, max_lines + 1, -1 do
            lines[i] = nil
        end
    end
    return lines
end

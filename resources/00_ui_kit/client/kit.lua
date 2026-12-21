-- resources/00_ui_kit/client/kit.lua
-- CLIENT-SIDE ONLY: shared palette, spacing, bidi-safe text, panels, key hints, paging and the toast stack.
-- All client resources share one Lua state and load in folder-name order, so this folder must sort first.
assert(rfo.side == "client", "00_ui_kit/client/kit.lua must run on client")

local T = {}
_G.rfo_ui = T

T.c = {
    bg        = 0x0C0F17EE,
    header    = 0x141926F6,
    inset     = 0x1B2232F0,
    line      = 0x2A3246FF,
    text      = 0xEEF2F7FF,
    muted     = 0x95A0B4FF,
    title     = 0xF7E9C4FF,
    accent    = 0xFF6B2BFF,
    accent_bg = 0xFF6B2B38,
    on_accent = 0x0C0E14FF,
    ok        = 0x2ECC71FF,
    warn      = 0xF5D76EFF,
    danger    = 0xE74C3CFF,
    info      = 0x7FB3D5FF,
}

T.pad = 0.010
T.gap = 0.004
T.row_h = 0.034
T.size = { title = 0.0210, body = 0.0146, small = 0.0124, tiny = 0.0110 }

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

-- Strings containing Arabic are forced to a right-to-left paragraph; others are untouched.
function T.bidi(s)
    s = tostring(s)
    if not s:find("[\216-\219]") then
        return s
    end
    return RLE .. (s:gsub("[%w%$%+%-%%%.,:/_#'= ]+", isolate)) .. PDF
end

function T.text(s, x, y, size, color, align)
    ui.draw_text(T.bidi(s), x, y, size, color, align or 0)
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

function T.panel(x, y, w, h, accent)
    ui.draw_rect(x, y, w, h, T.c.bg)
    ui.draw_rect(x, y, w, 0.0035, accent or T.c.accent)
end

-- One list row. Returns the text colour and the secondary colour to use on it.
function T.row(x, y, w, h, selected)
    if selected then
        ui.draw_rect(x, y, w, h - 0.002, T.c.accent)
        ui.draw_rect(x + w - 0.004, y, 0.004, h - 0.002, T.c.title)
        return T.c.on_accent, T.c.on_accent
    end
    ui.draw_rect(x, y + h - 0.0022, w, 0.0010, T.c.line)
    return T.c.text, T.c.muted
end

-- Page window for a list: first index, last index, page number, page count.
function T.page(sel, total, per_page)
    local pages = math.max(1, math.ceil(total / per_page))
    local page = math.max(1, math.min(pages, math.ceil(sel / per_page)))
    local first = (page - 1) * per_page + 1
    return first, math.min(total, first + per_page - 1), page, pages
end

-- Key hints laid out right to left: a key cap followed by its label.
-- `hints` is a list of { key, label }. Returns the height used.
function T.hints(hints, x, y, w, columns)
    columns = columns or #hints
    local cell = w / columns
    local h = 0.026
    for i, hint in ipairs(hints) do
        local col = (i - 1) % columns
        local line = (i - 1) // columns
        local right = x + w - col * cell
        local hy = y + line * h
        local cap = math.min(0.040, cell * 0.44)
        ui.draw_rect(right - cap, hy, cap - 0.002, 0.021, T.c.inset)
        ui.draw_text(hint[1], right - cap * 0.5 - 0.001, hy + 0.003, T.size.tiny, T.c.title, 1)
        T.text(hint[2], right - cap - 0.004, hy + 0.003, T.size.tiny, T.c.muted, 2)
    end
    return ((#hints + columns - 1) // columns) * h
end

-- Toast stack, top centre. A new message with the same key replaces the old one.
local toasts = {}
local MAX_TOASTS = 4

function T.toast(key, msg, kind, ms, sub)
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
    entry.color = T.c[kind] or T.c.accent
    entry.until_ms = rfo.now_ms() + (ms or 3500)
end

local function draw_toasts()
    local now = rfo.now_ms()
    for i = #toasts, 1, -1 do
        if now >= toasts[i].until_ms then
            table.remove(toasts, i)
        end
    end
    local w = 0.360
    local x = 0.50 - w * 0.5
    local y = 0.022
    for _, t in ipairs(toasts) do
        local h = t.sub and 0.060 or 0.040
        T.panel(x, y, w, h, t.color)
        T.text(t.msg, 0.50, y + 0.010, T.size.body, T.c.title, 1)
        if t.sub then
            T.text(t.sub, 0.50, y + 0.034, T.size.small, t.color, 1)
        end
        y = y + h + 0.008
    end
end

-- Registering from inside the first frame puts the toast stack after every other hook, so it draws on top.
local registered = false
rfo.on_tick(function()
    if not registered then
        registered = true
        rfo.on_tick(draw_toasts)
    end
end)

-- bridge/src/link.lua
-- Built into the bridge: the page over the game while there is no server to send one. Runs after 00_ui_kit, and
-- goes with it as soon as the server's own scripts arrive.
-- The game goes on behind it, so it takes neither the mouse nor any key away.
local T = rfo_ui
local C = T.c

local VK = { retry = 0x0D, leave = 0x2E }
local W, TOP, LINE, STATUS_H = 0.400, 0.160, 0.029, 0.044
local SURE_MS = 4000

local page = { open = false, sure_until = 0, leaving = false, prev = {} }

local function pressed_keys()
    local p = {}
    for name, vk in pairs(VK) do
        local down = input.is_key_down(vk)
        p[name] = down and not page.prev[name]
        page.prev[name] = down
    end
    return p
end

local function status(card, sure)
    local number = " • المحاولة رقم " .. card.number
    if page.leaving then
        return "جاري الخروج...", C.accent
    elseif sure then
        return "متأكد؟ اضغط Del مرة ثانية للخروج من اللعبة", C.danger
    elseif card.trying then
        return "نحاول ندخل الآن..." .. number, C.accent
    elseif card.left then
        return "نحاول بعد " .. card.left .. " ث" .. number, C.warn
    end
    return "ما نحاول لحالنا. اضغط Enter إذا تبي تحاول", C.warn
end

local function draw(card, sure)
    local x, right = 0.5 - W * 0.5, 0.5 + W * 0.5 - T.pad - 0.002
    local h = T.head_h + 0.012 + #card.lines * LINE + 0.010 + STATUS_H + T.foot_h
    T.begin("link", "top")
    T.dim()
    local top, bottom = T.frame("link", x, TOP, W, h, card.title, card.server or "")
    for i, line in ipairs(card.lines) do
        T.label(line, right, top + 0.012 + (i - 1) * LINE, LINE, T.size.body, C.text, 2)
    end
    local text, color = status(card, sure)
    local y = bottom - T.foot_h - STATUS_H
    T.line(x, y, W)
    T.label(text, right, y, STATUS_H, T.size.body, color, 2)
    T.foot(x, bottom, W, { { "Enter", "حاول الآن" }, { "Del", "الخروج إلى اللانشر" } })
    T.finish()
end

rfo.on_tick(function()
    local card = _rfo_link.card()
    if not card then
        page.open = false
        return
    end
    if not page.open then
        page.open, page.sure_until = true, 0
        -- Keys already held must be let go first.
        for name in pairs(VK) do
            page.prev[name] = true
        end
    end
    local now = rfo.now_ms()
    local p = pressed_keys()
    if p.retry then
        page.sure_until = 0
        _rfo_link.retry()
    elseif p.leave and not page.leaving then
        if now < page.sure_until then
            page.leaving = true
            rfo.leave_game()
        else
            page.sure_until = now + SURE_MS
        end
    end
    draw(card, now < page.sure_until)
end)

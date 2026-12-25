-- resources/key_binds/client/keys.lua
-- CLIENT-SIDE ONLY: the page that changes SMSM's shortcut keys, opened from the pause menu. The keys themselves are
-- declared by the scripts that use them (T.bind in 00_ui_kit). Walking, fighting and driving belong to the game's own
-- settings, which the last row opens.
assert(rfo.side == "client", "key_binds/client/keys.lua must run on client")

local T = rfo_ui
local C = T.c

local VK = {
    up = 0x26, down = 0x28, enter = 0x0D, back = 0x08, esc = 0x1B, num8 = 0x68, num2 = 0x62, num5 = 0x65,
    pad_a = 0xC3, pad_b = 0xC4, pad_up = 0xCB, pad_down = 0xCC,
}
local P = { open = false, sel = 1, waiting = nil, prev = {}, seen = {}, asked = false }

rfo.on_net("keys:saved", function(payload)
    P.got = true
    for id, vk in (payload or ""):gmatch("([%w_]+)=(%d+);") do
        T.set_key(id, tonumber(vk))
    end
end)

local function save()
    local out = ""
    for _, b in ipairs(T.binds()) do
        out = out .. string.format("%s=%d;", b.id, b.vk)
    end
    rfo.emit_server("keys:save", out)
end

local function close()
    P.open, P.waiting, T.key_asked = false, nil, nil
    T.page_open = nil
end

_G._rfo_open_keys = function()
    P.open, P.sel, P.waiting = true, 1, nil
    T.page_open = "keys"
    for k in pairs(VK) do
        P.prev[k] = true
    end
end

local function pressed_keys()
    local p = {}
    for k, vk in pairs(VK) do
        local down = input.is_focused() and input.is_key_down(vk)
        p[k] = down and not P.prev[k]
        P.prev[k] = down
    end
    return p
end

-- The first key that goes down after the question was asked.
local function answer()
    for _, vk in ipairs(T.bindable()) do
        local down = input.is_key_down(vk)
        local new = down and not P.seen[vk]
        P.seen[vk] = down
        if new and P.waiting.live then
            return vk
        end
    end
    P.waiting.live = true
end

local function ask(b)
    P.waiting = { bind = b, live = false }
    T.key_asked = true
    P.seen = {}
end

local function take(vk)
    local b = P.waiting.bind
    P.waiting, T.key_asked = nil, nil
    local other = T.set_key(b.id, vk)
    save()
    if other then
        T.toast("keys", "تبدّلت مع: " .. other.label, "warn", 3200)
    elseif T.game_uses(vk) then
        T.toast("keys", "انتبه، اللعبة تستخدم " .. T.key_name(vk) .. " بعد", "warn", 3600)
    else
        T.toast("keys", b.label .. ": " .. T.key_name(vk), "ok", 2600)
    end
end

local X, Y, W, ROW_H = 0.014, 0.110, 0.300, 0.042
-- The same signs as in the pause menu, by the action's id.
local ICONS = {
    character = "swap_person", emote = "run", swap_gun = "swap", dodge = "bolt", meetup = "people", admin = "shield", coop = "flag", talk = "mic",
}

-- The key as a cap at the left end, and beside it what there is to say about it.
local function draw_key(b, y, dim, lit)
    local asking = P.waiting and P.waiting.bind == b
    local left, h = X + T.pad + 0.004, ROW_H - 0.014
    local w = 0.052 + T.lean(h)
    T.slant(left, y + 0.007, w, h, asking and C.warn or C.inset)
    T.label(asking and "..." or T.key_name(b.vk), left + w * 0.5, y, ROW_H, 0.0165, asking and C.on_accent or C.title, 1, T.font.number)
    left = left + w + 0.006
    if asking then
        T.label("اضغط الزر الجديد", left, y, ROW_H, T.size.small, dim, 0)
    elseif T.game_uses(b.vk) and b.vk ~= b.default then
        local color = lit and dim or C.warn
        left = left + T.icon("warn", left + 0.005, y, ROW_H, 0.0145, color) + 0.004
        T.label("اللعبة تستخدمه", left, y, ROW_H, T.size.small, color, 0)
    elseif b.vk ~= b.default then
        T.label("كان " .. T.key_name(b.default), left, y, ROW_H, T.size.small, dim, 0)
    end
end

local function draw(rows)
    T.begin("keys", "left")
    T.dim("left")
    local y, bottom = T.frame("keys", X, Y, W, T.head_h + 0.006 + #rows * ROW_H + T.foot_h, "أزرار التحكم",
        P.waiting and "اضغط الزر الجديد" or "اختر الأمر ثم اضغط زره الجديد", P.waiting and C.warn or C.ok)
    y = y + 0.002
    local tint = T.rows("keys", X, y, W, ROW_H, #rows, P.sel)
    for i, r in ipairs(rows) do
        local ry = y + (i - 1) * ROW_H
        local fg, dim = tint(i)
        local right = X + W - T.pad - 0.002
        right = right - T.icon(r.icon, right - 0.006, ry, ROW_H, 0.0185, fg) * 1.9
        T.label(r.label, right, ry, ROW_H, T.size.body, fg, 2)
        if r.bind then
            draw_key(r.bind, ry, dim, i == P.sel)
        elseif r.note then
            T.label(r.note, X + T.pad + 0.004, ry, ROW_H, T.size.small, dim, 0)
        end
    end
    T.foot(X, bottom, W, P.waiting and { { "Esc", "إلغاء" } } or { { "Enter", "تغيير" }, { "↑↓", "تنقل" }, { "Esc", "رجوع" } })
    T.finish()
    return T.touch_rows(X, y, W, ROW_H, 1, #rows)
end

local function rows()
    local list = {}
    for _, b in ipairs(T.binds()) do
        list[#list + 1] = { label = b.label, icon = ICONS[b.id] or "keyboard", bind = b }
    end
    list[#list + 1] = { label = "رجّع الأزرار الأصلية", icon = "undo", run = function()
        T.reset_keys()
        save()
        T.toast("keys", "رجعت الأزرار الأصلية", "ok", 2600)
    end }
    if _G._rfo_game_menu then
        list[#list + 1] = { label = "أزرار المشي والقتال والسواقة", icon = "game", note = "إعدادات اللعبة", run = function()
            close()
            _G._rfo_game_menu()
        end }
    end
    return list
end

rfo.on_tick(function()
    if not P.asked and rfo.is_connected() then
        P.asked = true
        (rfo.ask_until or rfo.emit_server)("keys:get", "", function() return P.got end)
    end
    if not P.open then
        return
    end
    local st = game.state()
    if not st.valid or not rfo.is_connected() or st.dead or st.downed then
        close()
        return
    end
    T.selector_open = true
    for _, vk in pairs(VK) do
        input.block_key(vk)
    end
    local list = rows()
    local p = pressed_keys()
    if P.waiting then
        for _, vk in ipairs(T.bindable()) do
            input.block_key(vk)
        end
        local vk = input.is_focused() and answer() or nil
        if p.esc or p.pad_b or T.mouse_back() then
            P.waiting, T.key_asked = nil, nil
        elseif vk then
            take(vk)
        end
        draw(list)
        T.use_mouse()
        return
    end

    local hover, clicked = draw(list)
    T.use_mouse()
    if p.up or p.num8 or p.pad_up then
        P.sel = (P.sel == 1) and #list or (P.sel - 1)
    elseif p.down or p.num2 or p.pad_down then
        P.sel = (P.sel % #list) + 1
    elseif p.esc or p.back or p.pad_b or T.mouse_back() then
        close()
    elseif p.enter or p.num5 or p.pad_a or clicked then
        P.sel = clicked or P.sel
        local r = list[P.sel]
        if r.bind then
            ask(r.bind)
        else
            r.run()
        end
    elseif hover then
        P.sel = hover
    end
end)

-- resources/pause_menu/client/pause.lua
-- CLIENT-SIDE ONLY: the SMSM pause menu. Esc belongs to it; the game's own menu is one of its rows.
-- The world keeps running behind it, so friends never see the player freeze.
-- Runs before smsm_admin (folder order), whose key reads would otherwise swallow quick taps.
assert(rfo.side == "client", "pause_menu/client/pause.lua must run on client")

local T = rfo_ui
local C = T.c

local VK = {
    esc = 0x1B, up = 0x26, down = 0x28, enter = 0x0D, back = 0x08,
    num8 = 0x68, num2 = 0x62, num5 = 0x65, num0 = 0x60,
    pad_a = 0xC3, pad_b = 0xC4, pad_up = 0xCB, pad_down = 0xCC,
}
local NAV = { "up", "down", "enter", "back", "num8", "num2", "num5", "num0", "pad_a", "pad_b", "pad_up", "pad_down" }

-- No frame runs while the game's own menu is up, so a hole this long means it has just closed.
local HOLE_MS = 350
-- The Esc sent to the game comes back through the keyboard too.
local HANDOVER_MS = 1200
local MAX_PLAYERS = 8

local menu = { open = false, sel = 1, sure = false, prev = {}, armed = false, last_ms = 0, quiet_until = 0 }

local function close()
    menu.open = false
    menu.sure = false
end

local function open()
    menu.open = true
    menu.sel = 1
    menu.sure = false
    -- Keys already held must be let go first.
    for _, k in ipairs(NAV) do
        menu.prev[k] = true
    end
end

local function rows()
    local list = {
        { label = "متابعة اللعب", note = "Esc", run = close },
        { label = "تغيير الشخصية", note = "F9", run = function()
            close()
            if _G._rfo_open_char_selector then
                _G._rfo_open_char_selector()
            end
        end },
    }
    if rfo.get_role() == "admin" and _G._rfo_open_admin then
        list[#list + 1] = { label = "قائمة الإدارة", note = "F8", run = function()
            close()
            _G._rfo_open_admin()
        end }
    end
    list[#list + 1] = { label = "الخريطة وإعدادات اللعبة", note = "قائمة اللعبة", run = function()
        if input.open_game_menu and input.open_game_menu() then
            menu.quiet_until = rfo.now_ms() + HANDOVER_MS
            close()
        end
    end }
    list[#list + 1] = {
        label = menu.sure and "متأكد؟ اضغط Enter مرة ثانية للخروج" or "الخروج إلى اللانشر",
        note = "",
        danger = true,
        run = function()
            if not menu.sure then
                menu.sure = true
            elseif rfo.leave_game then
                close()
                T.toast("pause", "جاري الخروج...", "accent", 6000)
                rfo.leave_game()
            end
        end,
    }
    return list
end

local function pressed_keys()
    local p = {}
    for _, k in ipairs(NAV) do
        local down = input.is_key_down(VK[k])
        p[k] = down and not menu.prev[k]
        menu.prev[k] = down
    end
    return p
end

local function draw_players(x, y, w)
    local peers = rfo.get_peers()
    local shown = math.min(#peers, MAX_PLAYERS)
    local h = 0.040 + (math.max(shown, 1)) * 0.028 + 0.008
    T.panel(x, y, w, h)
    T.text(string.format("اللاعبون: %d", #peers + 1), x + w - T.pad, y + 0.012, T.size.body, C.title, 2)
    if shown == 0 then
        T.text("ما في أحد غيرك الآن", x + w - T.pad, y + 0.044, T.size.small, C.muted, 2)
    end
    for i = 1, shown do
        local p = peers[i]
        local ry = y + 0.040 + (i - 1) * 0.028
        ui.draw_rect(x, ry, w, 0.0010, C.line)
        T.text(T.clip(p.name, 20), x + w - T.pad, ry + 0.006, T.size.small, C.text, 2)
        local ping = (p.ping_ms and p.ping_ms > 0) and string.format("%d ms", p.ping_ms) or "..."
        ui.draw_text(ping, x + T.pad, ry + 0.006, T.size.small, C.muted, 0)
    end
    return h
end

local function draw(list)
    local mx, my, mw = 0.012, 0.120, 0.300
    ui.draw_rect(0.0, 0.0, 1.0, 1.0, 0x120D1C78)
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    local state = "غير متصل بالسيرفر"
    if rfo.is_connected() then
        state = (ping > 0) and string.format("متصل • البنق: %d ms", ping) or "متصل"
    end
    T.head(mx, my, mw, "قائمة الإيقاف", state, rfo.is_connected() and C.ok or C.danger)

    local row_h = 0.044
    local y = my + T.head_h + T.gap
    ui.draw_rect(mx, y, mw, #list * row_h, C.bg)
    for i, it in ipairs(list) do
        local ry = y + (i - 1) * row_h
        local fg, dim = T.row(mx, ry, mw, row_h, i == menu.sel)
        if it.danger and i ~= menu.sel then
            fg = C.danger
        end
        T.text(it.label, mx + mw - T.pad, ry + 0.012, T.size.body, fg, 2)
        T.text(it.note, mx + T.pad, ry + 0.013, T.size.small, dim, 0)
    end
    y = y + #list * row_h + T.gap
    y = y + draw_players(mx, y, mw) + T.gap
    ui.draw_rect(mx, y, mw, 0.038, C.bg)
    T.hints({ { "Enter", "اختيار" }, { "↑↓", "تنقل" }, { "Esc", "رجوع" } }, mx + T.pad, y + 0.008, mw - 2 * T.pad, 3)
end

rfo.on_tick(function()
    local now = rfo.now_ms()
    local hole = now - menu.last_ms > HOLE_MS
    menu.last_ms = now
    if hole then
        menu.armed = false
    end

    local st = game.state()
    if st.valid then
        -- Every frame, also under the other menus: each of them closes with Esc.
        input.block_key(VK.esc)
    end
    if T.selector_open or T.admin_open or now < menu.quiet_until or not st.valid then
        close()
        menu.armed = false
        return
    end

    local esc = input.is_focused() and input.is_key_down(VK.esc)
    local tapped = esc and menu.armed
    menu.armed = not esc

    if tapped then
        if menu.open then
            close()
        else
            open()
        end
        return
    end
    if not menu.open then
        return
    end

    for _, k in ipairs(NAV) do
        input.block_key(VK[k])
    end
    local list = rows()
    local p = pressed_keys()
    if p.up or p.num8 or p.pad_up then
        menu.sel = (menu.sel == 1) and #list or (menu.sel - 1)
        menu.sure = false
    elseif p.down or p.num2 or p.pad_down then
        menu.sel = (menu.sel % #list) + 1
        menu.sure = false
    elseif p.back or p.num0 or p.pad_b then
        close()
        return
    elseif p.enter or p.num5 or p.pad_a then
        menu.sel = math.min(menu.sel, #list)
        list[menu.sel].run()
        if not menu.open then
            return
        end
        list = rows()
    end
    menu.sel = math.min(menu.sel, #list)
    draw(list)
end)

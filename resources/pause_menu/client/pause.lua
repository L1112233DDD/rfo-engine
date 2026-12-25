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
local MAX_ROWS = 12
local X, Y, W = 0.014, 0.110, 0.300
local ROW_H, PLAYERS_HEAD, PLAYER_H = 0.045, 0.036, 0.028

-- `servers` is on while the list of servers stands in for the rows; `from` is the row it was opened with.
local menu = { open = false, servers = false, from = 1, sel = 1, sure = false, prev = {}, armed = false, last_ms = 0, quiet_until = 0 }

local function close()
    menu.open = false
    menu.servers = false
    menu.sure = false
end

local function back()
    if not menu.servers then
        close()
        return
    end
    menu.servers = false
    menu.sel = menu.from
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

-- Hands Esc over to the game's own menu.
_G._rfo_game_menu = function()
    if input.open_game_menu and input.open_game_menu() then
        menu.quiet_until = rfo.now_ms() + HANDOVER_MS
        close()
    end
end

-- The launcher's saved servers, or nil when there is no other one to go to (or the bridge is older than 0.3.0).
local function saved_servers()
    local list = rfo.servers and rfo.switch_server and rfo.servers() or {}
    for _, s in ipairs(list) do
        if not s.current then
            return list
        end
    end
end

local function server_rows(servers)
    local list = {}
    for i, s in ipairs(servers) do
        local name = T.clip((s.name ~= "") and s.name or s.addr, 26)
        local asking = menu.sure and i == menu.sel
        list[i] = {
            label = asking and "متأكد؟ اضغط Enter مرة ثانية للانتقال" or name,
            icon = "server",
            note = asking and T.clip(name, 18) or s.current and "أنت هنا" or "",
            run = function()
                if s.current then
                    T.toast("pause", "أنت في هذا السيرفر الآن", "warn", 2500)
                elseif not menu.sure then
                    menu.sure = true
                elseif rfo.switch_server(s.addr) then
                    close()
                    T.toast("pause", "جاري الانتقال إلى " .. name, "accent", 8000, "اللعبة تقفل وتفتح لحالها")
                else
                    menu.sure = false
                    T.toast("pause", "ما قدرنا نغيّر السيرفر الآن", "danger", 3500)
                end
            end,
        }
    end
    return list
end

local function rows()
    local servers = saved_servers()
    if menu.servers and servers then
        return server_rows(servers)
    end
    local list = {
        { label = "متابعة اللعب", icon = "play", note = "Esc", run = close },
        { label = "تغيير الشخصية", icon = "swap_person", note = T.key_name("character"), run = function()
            close()
            if _G._rfo_open_char_selector then
                _G._rfo_open_char_selector()
            end
        end },
    }
    if _G._rfo_open_design and game.wardrobe_open then
        list[#list + 1] = { label = "تصميم الشخصية", icon = "brush", note = "ملابس", run = function()
            close()
            _G._rfo_open_design()
        end }
    end
    if _G._rfo_mode == "pvp" and _G._rfo_open_loadout and game.set_loadout then
        list[#list + 1] = { label = "تجهيزة الأسلحة", icon = "target", note = "PvP", run = function()
            close()
            _G._rfo_open_loadout()
        end }
    end
    if _G._rfo_open_arrival then
        local st = game.state()
        list[#list + 1] = { label = "تغيير الطور والمكان", icon = "world", note = (_G._rfo_mode == "pvp") and "PvP" or "قصة", run = function()
            if st.dead or st.downed then
                T.toast("pause", "انتظر ترجع واقف أول", "warn", 2500)
                return
            end
            close()
            _G._rfo_open_arrival(false)
        end }
    end
    if rfo.get_role() == "admin" and _G._rfo_open_admin then
        list[#list + 1] = { label = "قائمة الإدارة", icon = "shield", note = T.key_name("admin"), run = function()
            close()
            _G._rfo_open_admin()
        end }
    end
    if _G._rfo_open_keys then
        list[#list + 1] = { label = "أزرار التحكم", icon = "keyboard", note = "كيبورد", run = function()
            close()
            _G._rfo_open_keys()
        end }
    end
    if _G._rfo_open_voice then
        list[#list + 1] = { label = "الصوت والمايك", icon = "mic", note = T.key_name("talk"), run = function()
            close()
            _G._rfo_open_voice()
        end }
    end
    list[#list + 1] = { label = "الخريطة وإعدادات اللعبة", icon = "map", note = "قائمة اللعبة", run = _G._rfo_game_menu }
    if servers then
        list[#list + 1] = { label = "تغيير السيرفر", icon = "server", run = function()
            menu.servers, menu.from, menu.sel, menu.sure = true, menu.sel, 1, false
        end }
    end
    list[#list + 1] = {
        label = menu.sure and "متأكد؟ اضغط Enter مرة ثانية للخروج" or "الخروج إلى اللانشر",
        icon = "power",
        color = C.danger,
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

-- Who else is here and what they are doing right now.
local function draw_players(x, y, w)
    local peers = rfo.get_peers()
    local shown = math.min(#peers, MAX_PLAYERS)
    local right = x + w - T.pad - 0.002
    T.section("اللاعبون", x, y, w, PLAYERS_HEAD, "people", tostring(#peers + 1))
    if shown == 0 then
        T.label("ما في أحد غيرك الآن", right, y + PLAYERS_HEAD, PLAYER_H, T.size.small, C.muted, 2)
    end
    for i = 1, shown do
        local p = peers[i]
        local ry = y + PLAYERS_HEAD + (i - 1) * PLAYER_H
        local ping = (p.ping_ms and p.ping_ms > 0) and p.ping_ms or nil
        local color = not ping and C.muted or ping < 80 and C.ok or ping < 160 and C.warn or C.danger
        local name = T.fit(p.name, w * 0.42, T.size.small)
        T.label(name, right, ry, PLAYER_H, T.size.small, C.text, 2)
        local doing, tint = T.doing(p.id)
        if doing then
            T.tag(doing, right - T.width(name, T.size.small) - 0.006, ry + 0.004, PLAYER_H - 0.008, tint)
        end
        T.label(ping and string.format("%d ms", ping) or "...", x + T.pad + 0.004, ry, PLAYER_H, T.size.small, color, 0, T.font.number)
    end
end

local function draw(list)
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    local title, sub, color = "قائمة الإيقاف", "غير متصل بالسيرفر", C.danger
    if rfo.is_connected() then
        sub, color = (ping > 0) and string.format("متصل • البنق: %d ms", ping) or "متصل", C.ok
    end
    if menu.servers then
        title, sub, color = "تغيير السيرفر", "اللعبة تقفل وتفتح على السيرفر الجديد", nil
        local _, _, page, pages = T.page(menu.sel, #list, MAX_ROWS)
        if pages > 1 then
            sub = string.format("صفحة %d من %d", page, pages)
        end
    end
    local rows_h = math.min(#list, MAX_ROWS) * ROW_H
    local players_h = menu.servers and 0 or PLAYERS_HEAD + math.max(1, math.min(#rfo.get_peers(), MAX_PLAYERS)) * PLAYER_H + 0.006

    T.begin("pause", "left")
    T.dim("left")
    local y, bottom = T.frame("pause", X, Y, W, T.head_h + 0.006 + rows_h + players_h + T.foot_h, title, sub, color)
    T.turn("pause/view", menu.servers and "servers" or "main", menu.servers and 2 or 1, X - 0.004, y, W + 0.008, bottom - T.foot_h - y)
    local hover, clicked = T.list("pause/" .. (menu.servers and "servers" or "main"), list, menu.sel, X, y + 0.002, W, MAX_ROWS, ROW_H)
    if not menu.servers then
        draw_players(X, y + 0.004 + rows_h, W)
    end
    T.turned()
    T.foot(X, bottom, W, { { "Enter", "اختيار" }, { "↑↓", "تنقل" }, { "Esc", "رجوع" } })
    T.finish()
    return hover, clicked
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
    T.pause_open = menu.open
    if T.selector_open or T.admin_open or now < menu.quiet_until or not st.valid then
        close()
        T.pause_open = false
        menu.armed = false
        return
    end

    local esc = input.is_focused() and input.is_key_down(VK.esc)
    local tapped = esc and menu.armed
    menu.armed = not esc

    if tapped then
        if menu.open then
            back()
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
    elseif p.back or p.num0 or p.pad_b or T.mouse_back() then
        back()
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
    local hover, clicked = draw(list)
    T.use_mouse()
    if hover and hover ~= menu.sel then
        menu.sel = hover
        menu.sure = false
    end
    if clicked then
        T.spend_click()
        list[clicked].run()
    end
end)

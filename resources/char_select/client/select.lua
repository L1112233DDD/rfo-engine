-- resources/char_select/client/select.lua
-- CLIENT-SIDE ONLY: Pre-Spawn 3D Character Selection UI + Spawn Location Picker + F5 Workout/Action Emote
assert(rfo.side == "client", "char_select/client/select.lua must run on client")

local T = rfo_ui
local C = T.c
local PER_PAGE = 9

-- Hold auto-meetup until player confirms pre-spawn character selection!
_G._rfo_char_spawn_done = false

local VK_UP     = 0x26
local VK_DOWN   = 0x28
local VK_LEFT   = 0x25
local VK_RIGHT  = 0x27
local VK_RETURN = 0x0D
local VK_SPACE  = 0x20
local VK_BACK   = 0x08
local VK_ESCAPE = 0x1B
local VK_F5     = 0x74
local VK_F9     = 0x78
local VK_PGUP   = 0x21
local VK_PGDN   = 0x22

local VK_NUM8   = 0x68
local VK_NUM2   = 0x62
local VK_NUM4   = 0x64
local VK_NUM6   = 0x66
local VK_NUM5   = 0x65
local VK_NUM0   = 0x60

local VK_PAD_A     = 0xC3
local VK_PAD_B     = 0xC4
local VK_PAD_UP    = 0xCB
local VK_PAD_DOWN  = 0xCC
local VK_PAD_LEFT  = 0xCD
local VK_PAD_RIGHT = 0xCE

local BLOCK_KEYS = {
    VK_PGUP, VK_PGDN, VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_SPACE, VK_BACK,
    VK_NUM8, VK_NUM2, VK_NUM4, VK_NUM6, VK_NUM5, VK_NUM0,
    VK_PAD_A, VK_PAD_B, VK_PAD_UP, VK_PAD_DOWN, VK_PAD_LEFT, VK_PAD_RIGHT
}

local POLL_KEYS = {
    VK_F5, VK_F9, VK_ESCAPE, VK_PGUP, VK_PGDN,
    VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_SPACE, VK_BACK,
    VK_NUM8, VK_NUM2, VK_NUM4, VK_NUM6, VK_NUM5, VK_NUM0,
    VK_PAD_A, VK_PAD_B, VK_PAD_UP, VK_PAD_DOWN, VK_PAD_LEFT, VK_PAD_RIGHT
}

-- Verified GTA VI 64-bit MurmurHash3 Ped Models
local CHARACTERS = {
    { name = "جيسون (Jason - بطل القصة)",      badge = "قصة 100%", story = true,  hash = "0xFBF1DAE41545B75D" },
    { name = "لوسيا (Lucia - بطلة القصة)",     badge = "قصة 100%", story = true,  hash = "0x6B13B6B43F959856" },
    { name = "ضابط شرطة فايس سيتي",            badge = "شرطة",     story = false, hash = "0xB6A8EC0EA3E41801" },
    { name = "شرطية دورية ليونيدا",            badge = "شرطة",     story = false, hash = "0x2F9BB2C2BF20D0C8" },
    { name = "نائب الشريف جيوردانو",           badge = "قانون",    story = false, hash = "0x3544D53F5E91B166" },
    { name = "ماني العضلات (Manny)",           badge = "شخصية",    story = false, hash = "0xF1E441649D940C24" },
    { name = "ريكي - عصابة بيلي",              badge = "عصابات",   story = false, hash = "0xCCFFC6CA24EC3DE3" },
    { name = "كابتن طيار",                     badge = "طيران",    story = false, hash = "0x4C7734F50820B5A9" },
    { name = "مدرب لياقة وعضلات",              badge = "رياضة",    story = false, hash = "0x9558BC9CC4E7FB41" },
    { name = "مدربة لياقة",                    badge = "رياضة",    story = false, hash = "0x02370CF184B25628" },
    { name = "رياضي شاطئ أوشن بيتش",           badge = "شاطئ",     story = false, hash = "0x6BAFD28370729341" },
    { name = "متسابقة دراجات جبلية",           badge = "رياضة",    story = false, hash = "0x7A3ED3A074933635" },
    { name = "دي جي حفلات الشاطئ",             badge = "حفلات",    story = false, hash = "0x10106997722B9FDF" },
}

local SPAWN_CHOICES = {
    { name = "بجانب الأصدقاء المتصلين (تلقائي)", mode = "friends" },
    { name = "في موقعك الحالي",                  mode = "here" },
    { name = "منزل جيسون (كي لينتو)",            mode = "coords", x = -2339.1, y = -5535.5, z = 3.2 },
    { name = "شاطئ أوشن بيتش (فايس سيتي)",       mode = "coords", x =  1941.1, y =  1154.6, z = 5.0 },
    { name = "وسط مدينة فايس سيتي",              mode = "coords", x = -1778.3, y =  -513.0, z = 4.0 },
}

local ui_state = {
    queried = false,
    opened_initial = false,
    open = false,
    is_prespawn = true,
    sel = 1,
    spawn_sel = 1,
    primed = false,
    prev_down = {},
    workout_active = false,
}

local function show_char_toast(msg)
    T.toast("char", msg, "accent", 3400)
end

-- Allow Admin F8 menu to open the Character Selector anytime!
_G._rfo_open_char_selector = function()
    ui_state.is_prespawn = false
    ui_state.open = true
    ui_state.primed = false
    T.selector_open = true
    if game.set_char_freeze then
        game.set_char_freeze(true)
    end
end

rfo.on_net("char:saved_model", function(payload)
    local h = string.match(payload or "", "^([^|]*)") or ""
    if h ~= "" then
        for i, c in ipairs(CHARACTERS) do
            if string.upper(c.hash) == string.upper(h) then
                ui_state.sel = i
                break
            end
        end
    else
        -- Detect current ped model (Jason vs Lucia) as default highlight
        if game.get_player_model then
            local cur = string.upper(game.get_player_model() or "")
            for i, c in ipairs(CHARACTERS) do
                if string.upper(c.hash) == cur then
                    ui_state.sel = i
                    break
                end
            end
        end
    end
end)

-- While closed only the open/emote keys are read, so arrow-key latches stay available to other menus.
local CLOSED_KEYS = { VK_F5, VK_F9 }

local function poll_keys()
    local pressed = {}
    if not input.is_focused() then
        return pressed
    end
    -- First open frame: remember what is already held (e.g. Enter from the admin menu) without acting on it.
    local priming = ui_state.open and not ui_state.primed
    for _, vk in ipairs(ui_state.open and POLL_KEYS or CLOSED_KEYS) do
        local d = input.is_key_down(vk)
        if d and not ui_state.prev_down[vk] and not priming then
            pressed[vk] = true
        end
        ui_state.prev_down[vk] = d
    end
    if priming then
        ui_state.primed = true
    end
    return pressed
end

local function preview_selected_character()
    local ch = CHARACTERS[ui_state.sel]
    if not ch or not game.set_player_model then
        return true
    end
    local ok = game.set_player_model(ch.hash)
    if ok then
        show_char_toast("معاينة الشخصية: " .. ch.name)
    else
        show_char_toast("تعذر تحميل موديل هذه الشخصية في هذه المنطقة — اختر شخصية أخرى")
    end
    return ok
end

local function confirm_and_spawn(st)
    local ch = CHARACTERS[ui_state.sel] or CHARACTERS[1]
    local sp = SPAWN_CHOICES[ui_state.spawn_sel] or SPAWN_CHOICES[1]

    if game.set_char_freeze then
        game.set_char_freeze(false)
    end

    local ok = true
    if game.set_player_model then
        ok = game.set_player_model(ch.hash)
        if not ok then
            -- Fallback cleanly to current protagonist if an ambient model isn't streamed in this zone
            show_char_toast("الموديل غير متاح في هذه المنطقة — تم الرسبون بشخصيتك الحالية")
        end
    end

    ui_state.open = false
    T.selector_open = false
    if ui_state.is_prespawn then
        -- Read by player_radar: only the "friends" choice may auto-teleport to a friend.
        _G._rfo_spawn_mode = sp.mode
    end
    _G._rfo_char_spawn_done = true

    -- Notify server FIRST so teleport_grace is active before UDP state reports new spawn coords!
    rfo.emit_server("char:confirm_spawn", string.format("%s|%s|%s", ch.hash, ch.name, sp.name))

    if ui_state.is_prespawn then
        if sp.mode == "coords" then
            game.teleport(sp.x, sp.y, sp.z)
        end
    end
    ui_state.is_prespawn = false
    if ok then
        show_char_toast("تم اختيار الشخصية: " .. ch.name .. " • F9 لتغييرها لاحقاً")
    end
end

local function draw_selector()
    local mx, mw = 0.012, 0.300
    local right = mx + mw - T.pad
    local left = mx + T.pad

    -- Left panel only, so the live 3D character stays visible on the right.
    if ui.draw_blur then
        local spawn_h = ui_state.is_prespawn and (0.056 + T.gap) or 0
        local h = T.head_h + T.gap + spawn_h + PER_PAGE * T.row_h + 0.028 + T.gap + 0.096
        ui.draw_blur(mx, 0.030, mw, h, 0.45, 0x120D1CD0)
    end

    local title = ui_state.is_prespawn and "اختيار الشخصية قبل الرسبون" or "تغيير الشخصية المزامنة"
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    local sub = (ping > 0)
        and string.format("يراها كل أصدقائك • البنق: %d ms", ping)
        or "تظهر شخصيتك المختارة لجميع أصدقائك"
    T.head(mx, 0.030, mw, title, sub, C.ok)

    local y = 0.030 + T.head_h + T.gap
    if ui_state.is_prespawn then
        ui.draw_rect(mx, y, mw, 0.056, C.header)
        T.text("موقع الرسبون", right, y + 0.006, T.size.small, C.muted, 2)
        T.text(string.format("%d/%d", ui_state.spawn_sel, #SPAWN_CHOICES), left, y + 0.006, T.size.small, C.muted, 0)
        ui.draw_text("<", left, y + 0.029, T.size.body, C.accent, 0)
        ui.draw_text(">", right, y + 0.029, T.size.body, C.accent, 2)
        T.text(SPAWN_CHOICES[ui_state.spawn_sel].name, mx + mw * 0.5, y + 0.029, T.size.body, C.title, 1)
        y = y + 0.056 + T.gap
    end

    local first, last, page, pages = T.page(ui_state.sel, #CHARACTERS, PER_PAGE)
    ui.draw_rect(mx, y, mw, PER_PAGE * T.row_h + 0.028, C.bg)
    for i = first, last do
        local ch = CHARACTERS[i]
        local ry = y + (i - first) * T.row_h
        local fg, dim = T.row(mx, ry, mw, T.row_h, i == ui_state.sel)
        local badge_col = dim
        if i ~= ui_state.sel then
            badge_col = ch.story and C.ok or C.warn
        end
        T.text(ch.name, right, ry + 0.007, T.size.body, fg, 2)
        T.text(ch.badge, left, ry + 0.008, T.size.small, badge_col, 0)
    end
    y = y + PER_PAGE * T.row_h
    T.text(string.format("صفحة %d/%d  •  %d/%d", page, pages, ui_state.sel, #CHARACTERS),
        mx + mw * 0.5, y + 0.007, T.size.tiny, C.muted, 1)
    y = y + 0.028 + T.gap

    local cur_ch = CHARACTERS[ui_state.sel]
    local hints = {
        { "Enter", "تأكيد" },
        { "Space", "معاينة" },
        { "↑↓", "تنقل" },
        { "F9", "تغيير" },
        { "F5", "تمرين" },
        ui_state.is_prespawn and { "←→", "الموقع" } or { "Back", "إغلاق" },
    }
    T.panel(mx, y, mw, 0.096, cur_ch.story and C.ok or C.warn)
    local note = cur_ch.story
        and "تدعم مهام القصة والهاتف والمحلات بدون قيود"
        or "شخصية لعب حر و PvP • حماية التخزين مفعلة"
    T.text(note, right, y + 0.011, T.size.small, cur_ch.story and C.ok or C.warn, 2)
    T.hints(hints, mx + T.pad, y + 0.040, mw - 2 * T.pad, 3)
end

rfo.on_tick(function()
    local st = game.state()
    if not st.valid then
        return
    end

    if not ui_state.queried and rfo.is_connected() then
        ui_state.queried = true
        rfo.emit_server("char:query_saved", "")
    end

    -- Open Pre-Spawn Character Selection automatically once player enters 3D world!
    if not ui_state.opened_initial and rfo.is_connected() and (math.abs(st.x) > 1.0 or math.abs(st.y) > 1.0) and not st.dead and not st.downed then
        ui_state.opened_initial = true
        ui_state.is_prespawn = true
        ui_state.open = true
        ui_state.primed = false
        if game.set_char_freeze then
            game.set_char_freeze(true)
        end
    end

    T.selector_open = ui_state.open
    local pressed = poll_keys()

    -- F9 opens Character Selector anytime when not downed
    if not ui_state.open and pressed[VK_F9] and not st.dead and not st.downed then
        _G._rfo_open_char_selector()
        return
    end

    -- F5 triggers/stops real GTA VI workout / gym / bench / ambient scenario action (synced to all friends!)
    if not ui_state.open and pressed[VK_F5] and not st.dead and not st.downed and not st.in_vehicle then
        if not ui_state.workout_active then
            if game.use_nearest_scenario and game.use_nearest_scenario(5.5) then
                ui_state.workout_active = true
                show_char_toast("بدأ التفاعل / التمرين في الموقع (يظهر لأصدقائك مباشرة • F5 للإيقاف)")
            end
        else
            ui_state.workout_active = false
            if game.clear_tasks then
                game.clear_tasks()
            end
            show_char_toast("تم إيقاف التمرين / الأكشن")
        end
    end

    if not ui_state.open then
        return
    end

    for _, vk in ipairs(BLOCK_KEYS) do
        input.block_key(vk)
    end

    local act_up    = pressed[VK_UP] or pressed[VK_NUM8] or pressed[VK_PAD_UP]
    local act_down  = pressed[VK_DOWN] or pressed[VK_NUM2] or pressed[VK_PAD_DOWN]
    local act_left  = pressed[VK_LEFT] or pressed[VK_NUM4] or pressed[VK_PAD_LEFT]
    local act_right = pressed[VK_RIGHT] or pressed[VK_NUM6] or pressed[VK_PAD_RIGHT]
    local act_enter = pressed[VK_RETURN] or pressed[VK_NUM5] or pressed[VK_PAD_A]
    local act_back  = pressed[VK_BACK] or pressed[VK_NUM0] or pressed[VK_PAD_B] or pressed[VK_ESCAPE]

    if act_up then
        ui_state.sel = (ui_state.sel == 1) and #CHARACTERS or (ui_state.sel - 1)
    elseif act_down then
        ui_state.sel = (ui_state.sel % #CHARACTERS) + 1
    elseif ui_state.is_prespawn and act_left then
        ui_state.spawn_sel = (ui_state.spawn_sel % #SPAWN_CHOICES) + 1
    elseif ui_state.is_prespawn and act_right then
        ui_state.spawn_sel = ((ui_state.spawn_sel - 2) % #SPAWN_CHOICES) + 1
    elseif pressed[VK_PGUP] then
        ui_state.sel = math.max(1, ui_state.sel - PER_PAGE)
    elseif pressed[VK_PGDN] then
        ui_state.sel = math.min(#CHARACTERS, ui_state.sel + PER_PAGE)
    elseif pressed[VK_SPACE] then
        preview_selected_character()
    elseif act_enter then
        confirm_and_spawn(st)
        return
    elseif act_back and not ui_state.is_prespawn then
        ui_state.open = false
        T.selector_open = false
        if game.set_char_freeze then
            game.set_char_freeze(false)
        end
        return
    end

    draw_selector()
end)

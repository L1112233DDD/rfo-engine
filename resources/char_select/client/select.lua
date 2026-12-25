-- resources/char_select/client/select.lua
-- CLIENT-SIDE ONLY: 3D Character Selection UI (after the arrival screen, or F9) + F5 Workout/Action Emote
assert(rfo.side == "client", "char_select/client/select.lua must run on client")

local T = rfo_ui
local C = T.c
local PER_PAGE, ROW_H = 9, 0.044
-- This page and the design page (design.lua) are one menu to the eye: the same frame in the same place, in which the
-- characters turn into the clothes.
local X, Y, W = 0.014, 0.034, 0.274
local ABOUT_H, BUTTON_H, FOOT_H = 0.100, 0.062, T.foot_h + 0.0265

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
    VK_ESCAPE, VK_PGUP, VK_PGDN,
    VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_SPACE, VK_BACK,
    VK_NUM8, VK_NUM2, VK_NUM4, VK_NUM6, VK_NUM5, VK_NUM0,
    VK_PAD_A, VK_PAD_B, VK_PAD_UP, VK_PAD_DOWN, VK_PAD_LEFT, VK_PAD_RIGHT
}

-- Verified GTA VI 64-bit MurmurHash3 Ped Models
local CHARACTERS = {
    { name = "جيسون (Jason - بطل القصة)",      badge = "قصة 100%", icon = "flag",    story = true,  hash = "0xFBF1DAE41545B75D" },
    { name = "لوسيا (Lucia - بطلة القصة)",     badge = "قصة 100%", icon = "flag",    story = true,  hash = "0x6B13B6B43F959856" },
    { name = "ضابط شرطة فايس سيتي",            badge = "شرطة",     icon = "shield",  story = false, hash = "0xB6A8EC0EA3E41801" },
    { name = "شرطية دورية ليونيدا",            badge = "شرطة",     icon = "shield",  story = false, hash = "0x2F9BB2C2BF20D0C8" },
    { name = "نائب الشريف جيوردانو",           badge = "قانون",    icon = "shield",  story = false, hash = "0x3544D53F5E91B166" },
    { name = "ماني العضلات (Manny)",           badge = "شخصية",    icon = "person",  story = false, hash = "0xF1E441649D940C24" },
    { name = "ريكي - عصابة بيلي",              badge = "عصابات",   icon = "bolt",    story = false, hash = "0xCCFFC6CA24EC3DE3" },
    { name = "كابتن طيار",                     badge = "طيران",    icon = "plane",   story = false, hash = "0x4C7734F50820B5A9" },
    { name = "مدرب لياقة وعضلات",              badge = "رياضة",    icon = "run",     story = false, hash = "0x9558BC9CC4E7FB41" },
    { name = "مدربة لياقة",                    badge = "رياضة",    icon = "run",     story = false, hash = "0x02370CF184B25628" },
    { name = "رياضي شاطئ أوشن بيتش",           badge = "شاطئ",     icon = "sun",     story = false, hash = "0x6BAFD28370729341" },
    { name = "متسابقة دراجات جبلية",           badge = "رياضة",    icon = "run",     story = false, hash = "0x7A3ED3A074933635" },
    { name = "دي جي حفلات الشاطئ",             badge = "حفلات",    icon = "music",   story = false, hash = "0x10106997722B9FDF" },
}

-- How long another character may take: in PvP the lent weapons go back first, for up to six seconds.
local MODEL_MS = 7000
local UNDO_TRIES = 3

local ui_state = {
    queried = false,
    opened_initial = false,
    open = false,
    is_prespawn = true,
    sel = 1,
    primed = false,
    prev_down = {},
    workout_active = false,
    again = false,
    before = nil, -- { model, look }: who the player was when the page opened, once another one is tried on
    undo = nil,   -- the same, to become again
    undo_tries = 0,
    undo_ms = 0,  -- when to ask for them again
    chosen = nil, -- { hash, since }: the character that was confirmed, until it is there
}

local function show_char_toast(msg, icon, kind)
    T.toast("char", msg, kind or "accent", 3400, nil, icon)
end

-- Allow Admin F8 menu to open the Character Selector anytime!
_G._rfo_open_char_selector = function()
    ui_state.is_prespawn, ui_state.again = ui_state.again, false
    ui_state.open = true
    ui_state.primed = false
    T.selector_open = true
    if game.set_char_freeze then
        game.set_char_freeze(true)
    end
end

local function worn_model()
    return game.get_player_model and game.get_player_model() or ""
end

-- Which of the characters has this model, or nil.
local function index_of(hash)
    for i, c in ipairs(CHARACTERS) do
        if string.upper(c.hash) == string.upper(hash) then
            return i
        end
    end
end

rfo.on_net("char:saved_model", function(payload)
    ui_state.got_saved = true
    local h = string.match(payload or "", "^([^|]*)") or ""
    -- Without a saved one, the one the game started with (Jason or Lucia).
    ui_state.sel = index_of(h ~= "" and h or worn_model()) or ui_state.sel
end)

T.bind("character", "تغيير الشخصية", 0x78) -- F9
T.bind("emote", "تمرين / تفاعل", 0x74)       -- F5

local function poll_keys()
    local pressed = {}
    if not input.is_focused() then
        return pressed
    end
    -- First open frame: remember what is already held (e.g. Enter from the admin menu) without acting on it.
    local priming = ui_state.open and not ui_state.primed
    -- While closed only the open/emote keys are read, so arrow-key latches stay available to other menus.
    for _, vk in ipairs(ui_state.open and POLL_KEYS or { T.key("character"), T.key("emote") }) do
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
    if not ui_state.is_prespawn and not ui_state.before then
        ui_state.before = ui_state.undo or { model = worn_model(), look = _G._rfo_own_look and _G._rfo_own_look() }
        ui_state.undo = nil
    end
    local ok = game.set_player_model(ch.hash)
    if ok then
        show_char_toast("معاينة الشخصية: " .. ch.name, "person")
    else
        show_char_toast("تعذر تحميل موديل هذه الشخصية في هذه المنطقة — اختر شخصية أخرى", nil, "warn")
    end
    return ok
end

-- Whoever leaves the page without choosing is who they were again, with the same clothes on.
local function leave_unchosen()
    ui_state.before, ui_state.undo = nil, ui_state.before or ui_state.undo
    ui_state.undo_tries, ui_state.undo_ms = 0, 0
end

-- game.set_player_model only takes the wish; whether the character loads shows later.
local function undo_preview(now)
    local was = ui_state.undo
    if ui_state.undo_tries > 0 and worn_model() == was.model then
        ui_state.undo = nil
    elseif now < ui_state.undo_ms then
        return
    elseif ui_state.undo_tries >= UNDO_TRIES then
        ui_state.undo = nil
        show_char_toast("ما رجعت شخصيتك الأولى • اخترها من " .. T.key_name("character"), nil, "warn")
    else
        ui_state.undo_tries, ui_state.undo_ms = ui_state.undo_tries + 1, now + MODEL_MS
        if game.set_player_model(was.model) and _G._rfo_keep_look then
            _G._rfo_keep_look(was.look, was.model)
        end
    end
end

-- `fix`: only for the others, this player's clothes stay as they are.
local function tell_server(ch, fix)
    rfo.emit_server("char:confirm_spawn", string.format("%s|%s%s", ch.hash, ch.name, fix and "|fix" or ""))
end

local function worn_character()
    return CHARACTERS[index_of(worn_model())] or { hash = worn_model(), name = "شخصية أخرى" }
end

-- The others were told about the chosen character. When it does not load, they are told who is really there.
local function check_chosen(now, down)
    local c, worn = ui_state.chosen, worn_model()
    -- Nobody becomes another one while they are down.
    c.since = not down and c.since or now
    if string.upper(worn) == string.upper(c.hash) then
        ui_state.chosen = nil
    elseif now - c.since >= MODEL_MS and (tonumber(worn) or 0) ~= 0 then
        ui_state.chosen = nil
        tell_server(worn_character(), true)
    end
end

local function confirm_and_spawn()
    local ch = CHARACTERS[ui_state.sel] or CHARACTERS[1]
    ui_state.before, ui_state.undo = nil, nil

    if game.set_char_freeze then
        game.set_char_freeze(false)
    end

    local ok = true
    if game.set_player_model then
        ok = game.set_player_model(ch.hash)
        if not ok then
            -- Fallback cleanly to current protagonist if an ambient model isn't streamed in this zone
            show_char_toast("الموديل غير متاح في هذه المنطقة — بقيت بشخصيتك الحالية", nil, "warn")
        end
    end

    ui_state.open = false
    T.selector_open = false
    -- Read by player_radar: the arrival screen has already put the player where they wanted to be.
    _G._rfo_spawn_mode = "chosen"
    _G._rfo_char_spawn_done = true
    -- The others are told what is really worn, so that nobody sees the name of a character that did not load.
    if not ok then
        ch = worn_character()
    end
    tell_server(ch)
    ui_state.chosen = ok and { hash = ch.hash } or nil
    ui_state.is_prespawn = false
    if ok then
        show_char_toast("تم اختيار الشخصية: " .. ch.name .. " • " .. T.key_name("character") .. " لتغييرها لاحقاً", "person")
    end
    -- The character design follows, where this bridge has it.
    if _G._rfo_open_design then
        _G._rfo_open_design(nil, ch.hash)
    end
end

-- The others by the character they are playing right now: its name -> their names.
local function who_plays()
    local by = {}
    for _, p in ipairs(rfo.get_peers()) do
        local char = T.live(p.id, "char")
        if char then
            by[char] = by[char] or {}
            table.insert(by[char], p.name)
        end
    end
    return by
end

-- One friend by their first name, several by their number, no wider than `room`. Returns where it ends.
local function draw_players(names, x, y, room, color)
    local icon = T.icon(#names == 1 and "person" or "people", x, y, ROW_H, 0.0150, color, 0) + 0.002
    local who = #names == 1 and T.fit(names[1]:match("%S+") or names[1], room - icon, T.size.small) or tostring(#names)
    T.label(who, x + icon, y, ROW_H, T.size.small, color, 0)
    return x + icon + T.width(who, T.size.small)
end

local function draw_characters(y, players)
    local first, last, page = T.page(ui_state.sel, #CHARACTERS, PER_PAGE)
    local tag_h = 0.024
    T.turn("spawn/page", "character" .. page, page, X - 0.004, y, W + 0.008, PER_PAGE * ROW_H)
    local tint = T.rows("character" .. page, X, y, W, ROW_H, last - first + 1, ui_state.sel - first + 1)
    for i = first, last do
        local ch, ry, row = CHARACTERS[i], y + (i - first) * ROW_H, i - first + 1
        local fg = tint(row)
        local right, left = X + W - T.pad - 0.002, X + T.pad + 0.002
        right = right - (T.icon(ch.icon, right - 0.006, ry, ROW_H, 0.0185, fg) > 0 and 0.020 or 0)
        left = left + T.width(ch.badge, T.size.tiny) + 2 * T.lean(tag_h) + 0.006
        T.tag(ch.badge, left, ry + (ROW_H - tag_h) * 0.5, tag_h, (tint(row, ch.story and C.ok or C.warn)))
        if players[ch.name] then
            -- What the name of the character leaves free.
            local room = math.max(0.036, right - left - T.width(ch.name, T.size.body) - 0.014)
            left = draw_players(players[ch.name], left + 0.005, ry, room, (tint(row, C.info)))
        end
        T.label(T.fit(ch.name, right - left - 0.006, T.size.body), right, ry, ROW_H, T.size.body, fg, 2)
    end
    T.turned()
    return T.touch_rows(X, y, W, ROW_H, first, last)
end

-- What the chosen one can do, and who is playing it.
local function draw_about(y, players)
    local ch = CHARACTERS[ui_state.sel]
    local names, color = players[ch.name], ch.story and C.ok or C.warn
    local _, _, page, pages = T.page(ui_state.sel, #CHARACTERS, PER_PAGE)
    T.section(string.format("الشخصية %d من %d", ui_state.sel, #CHARACTERS), X, y, W, 0.036, "person",
        string.format("صفحة %d من %d", page, pages))
    local function line(icon, s, ly, tint)
        local right = X + W - T.pad - 0.002
        right = right - T.icon(icon, right - 0.006, ly, 0.028, 0.0165, tint) * 1.7
        T.label(T.fit(s, right - X - T.pad, T.size.small), right, ly, 0.028, T.size.small, tint, 2)
    end
    line("info", ch.story and "تدعم مهام القصة والهاتف والمحلات بدون قيود" or "شخصية لعب حر و PvP • حماية التخزين مفعلة", y + 0.036, color)
    line("people", names and "يلعب بها الآن: " .. table.concat(names, "، ") or "ما أحد من أصدقائك يلعب بها الآن", y + 0.064,
        names and C.info or C.muted)
end

-- The page for who has only the mouse in the hand. Returns the row under a moving pointer, the row clicked, and whether
-- the button was.
local function draw_selector()
    local title = ui_state.is_prespawn and "اختر شخصيتك" or "تغيير الشخصية"
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    local sub = (ping > 0)
        and string.format("يراها كل أصدقائك • البنق: %d ms", ping)
        or "تظهر شخصيتك المختارة لجميع أصدقائك"
    local hints = {
        { "Enter", "تأكيد" },
        { "Space", "معاينة" },
        { "↑↓", "تنقل" },
        { T.key_name("character"), "تغيير" },
        { T.key_name("emote"), "تمرين" },
        { "Back", ui_state.is_prespawn and "المكان" or "إغلاق" },
    }
    local players, rows_h = who_plays(), PER_PAGE * ROW_H

    -- On the left only, so the live 3D character stays visible beside it.
    T.begin("spawn", "left")
    local y, bottom = T.frame("spawn", X, Y, W, T.head_h + 0.004 + rows_h + ABOUT_H + BUTTON_H + FOOT_H, title, sub, C.ok)
    local hover, clicked = draw_characters(y + 0.002, players)
    draw_about(y + 0.002 + rows_h, players)
    local by = y + 0.002 + rows_h + ABOUT_H
    T.line(X, by, W)
    local _, chosen = T.button("spawn/choose", X + T.pad, by + 0.010, W - 2 * T.pad, BUTTON_H - 0.020, "العب بهذه الشخصية", true)
    T.line(X, bottom - FOOT_H, W)
    T.hints(hints, X + T.pad + T.lean(T.cut) * 0.5, bottom - FOOT_H + 0.0095, W - 2 * T.pad - T.lean(T.cut) * 0.5, 2)
    T.finish()
    return hover, clicked, chosen
end

local function open_after_arrival()
    ui_state.is_prespawn, ui_state.again = true, false
    ui_state.open = true
    ui_state.primed = false
    T.selector_open = true
    if game.set_char_freeze then
        game.set_char_freeze(true)
    end
end

rfo.on_tick(function()
    local st = game.state()
    if not st.valid then
        return
    end

    if not ui_state.queried and rfo.is_connected() then
        ui_state.queried = true
        (rfo.ask_until or rfo.emit_server)("char:query_saved", "", function() return ui_state.got_saved end)
    end

    -- The arrival screen opens by itself once the player is in the world; the character page follows it.
    if not ui_state.opened_initial and rfo.is_connected() and (math.abs(st.x) > 1.0 or math.abs(st.y) > 1.0) and not st.dead and not st.downed then
        ui_state.opened_initial = true
        _G._rfo_open_arrival(true, open_after_arrival)
    end

    if st.dead or st.downed then
        ui_state.workout_active = false
    end

    -- As on the arrival screen: closed by a death or an arrest, back afterwards when the character is still to be picked.
    if ui_state.open and (st.dead or st.downed or st.being_arrested) then
        ui_state.open, ui_state.again = false, ui_state.is_prespawn
        leave_unchosen()
        if game.set_char_freeze then
            game.set_char_freeze(false)
        end
    elseif ui_state.again and _G._rfo_on_feet() and not T.arrival_open and not T.page_open then
        open_after_arrival()
    elseif ui_state.undo and not ui_state.open and _G._rfo_on_feet() then
        undo_preview(rfo.now_ms())
    end
    if ui_state.chosen and not ui_state.open and not ui_state.undo then
        check_chosen(rfo.now_ms(), st.dead or st.downed)
    end

    T.selector_open = ui_state.open or T.arrival_open == true or T.page_open ~= nil
    if T.arrival_open or T.page_open then
        -- A shortcut tapped under a page must not go off when it closes; the key page and a message being written read
        -- them themselves.
        if not T.key_asked and not T.typing then
            poll_keys()
        end
        return
    end
    local pressed = poll_keys()

    -- Opens the Character Selector anytime when not downed
    if not ui_state.open and pressed[T.key("character")] and not st.dead and not st.downed then
        _G._rfo_open_char_selector()
        return
    end

    -- Triggers/stops real GTA VI workout / gym / bench / ambient scenario action (synced to all friends!)
    if not ui_state.open and pressed[T.key("emote")] and not st.dead and not st.downed and not st.in_vehicle then
        if not ui_state.workout_active then
            if game.use_nearest_scenario and game.use_nearest_scenario(5.5) then
                ui_state.workout_active = true
                show_char_toast("بدأ التفاعل / التمرين في الموقع (يظهر لأصدقائك مباشرة • " .. T.key_name("emote") .. " للإيقاف)", "run")
            end
        else
            ui_state.workout_active = false
            if game.clear_tasks then
                game.clear_tasks()
            end
            show_char_toast("تم إيقاف التمرين / الأكشن", "run")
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
    local act_enter = pressed[VK_RETURN] or pressed[VK_NUM5] or pressed[VK_PAD_A]
    local act_back  = pressed[VK_BACK] or pressed[VK_NUM0] or pressed[VK_PAD_B] or pressed[VK_ESCAPE] or T.mouse_back()

    if act_up then
        ui_state.sel = (ui_state.sel == 1) and #CHARACTERS or (ui_state.sel - 1)
    elseif act_down then
        ui_state.sel = (ui_state.sel % #CHARACTERS) + 1
    elseif pressed[VK_PGUP] then
        ui_state.sel = math.max(1, ui_state.sel - PER_PAGE)
    elseif pressed[VK_PGDN] then
        ui_state.sel = math.min(#CHARACTERS, ui_state.sel + PER_PAGE)
    elseif pressed[VK_SPACE] then
        preview_selected_character()
    elseif act_enter then
        confirm_and_spawn()
        return
    elseif act_back and ui_state.is_prespawn then
        ui_state.open = false
        _G._rfo_open_arrival(true, open_after_arrival)
        return
    elseif act_back then
        ui_state.open = false
        leave_unchosen()
        T.selector_open = false
        if game.set_char_freeze then
            game.set_char_freeze(false)
        end
        return
    end

    local hover, clicked, chosen = draw_selector()
    T.use_mouse()
    local wheel = T.wheel()
    if chosen then
        confirm_and_spawn()
    elseif clicked then
        ui_state.sel = clicked
        preview_selected_character()
    elseif hover then
        ui_state.sel = hover
    elseif wheel ~= 0 then
        ui_state.sel = math.max(1, math.min(#CHARACTERS, ui_state.sel - wheel))
    end
end)

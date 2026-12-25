-- resources/char_select/client/design.lua
-- CLIENT-SIDE ONLY: character design. Clothes, hair and beard of the chosen character, tried on live with a camera
-- that goes to the part being changed. The pieces come from the game itself (game.wardrobe_*); friends see them
-- through outfit_sync, and the server keeps the look for the next visit.
-- Follows the character page (select.lua) through _rfo_open_design, and is opened from the pause menu.
assert(rfo.side == "client", "char_select/client/design.lua must run on client")

local T = rfo_ui
local C = T.c

local VK = {
    up = 0x26, down = 0x28, left = 0x25, right = 0x27, enter = 0x0D, back = 0x08, esc = 0x1B,
    q = 0x51, e = 0x45, a = 0x41, d = 0x44, r = 0x52, x = 0x58,
    num8 = 0x68, num2 = 0x62, num4 = 0x64, num6 = 0x66, num5 = 0x65,
    pad_a = 0xC3, pad_b = 0xC4, pad_x = 0xC5, pad_y = 0xC6, pad_rb = 0xC7, pad_lb = 0xC8,
    pad_up = 0xCB, pad_down = 0xCC, pad_left = 0xCD, pad_right = 0xCE,
}

-- What each part is called and where the camera looks: metres from the character, metres above the middle of the
-- body, and the side it is seen from.
local FACE = { away = 1.05, up = 0.62, turn = 14.0 }
local CHEST = { away = 1.90, up = 0.28, turn = 14.0 }
local PARTS = {
    hair    = { name = "الشعر",     view = FACE },
    beard   = { name = "اللحية",    view = FACE },
    hat     = { name = "القبعة",    view = FACE },
    glasses = { name = "النظارة",   view = FACE },
    mask    = { name = "القناع",    view = FACE },
    top     = { name = "القميص",    view = CHEST },
    jacket  = { name = "الجاكيت",   view = CHEST },
    bottom  = { name = "البنطلون",  view = { away = 2.20, up = -0.42, turn = 14.0 } },
    dress   = { name = "الفستان",   view = { away = 3.00, up = -0.05, turn = 14.0 } },
    shoes   = { name = "الحذاء",    view = { away = 1.40, up = -0.78, turn = 32.0 } },
    gloves  = { name = "القفازات",  view = { away = 1.70, up = -0.05, turn = 38.0 } },
    watch   = { name = "الساعة",    view = { away = 1.40, up = -0.05, turn = 52.0 } },
    bag     = { name = "الشنطة",    view = { away = 2.10, up = 0.22, turn = 158.0 } },
}
local WHOLE = { away = 3.20, up = -0.05, turn = 14.0 }
local FOV, EASE_MS = 40.0, 170.0
-- The panel covers the left side, so the character stands right of the middle.
local BESIDE = 0.155

-- The new body needs a moment before its clothes can be read, and an outfit a moment until it is really on.
local SETTLE_MS, READY_MS = 900, 6000
-- In PvP the lent weapons go back before the body changes, for up to six seconds.
local BODY_MS = 8000
-- How long the server may take to say whether it has a look for the character.
local ANSWER_MS = 4000
-- How often a kept look is tried without its character and with it. Not a time: no frame runs while a body is made.
-- The bridge gives up by itself after three tries of up to ten seconds, and dressing a friend may come first: the last
-- number is only for one that never does.
local KEPT_EVERY_MS, BODY_TRIES, LOOK_TRIES = 300, 33, 200
-- game.worn_look is up to two seconds old, and the clothes need a moment.
local LATEST_MS = 5000
local HOLD_MS, REPEAT_MS = 380, 170

local D = {
    open = false, phase = "wait", sel = 1, slots = nil, prev = {}, held = {}, since = 0, last_ms = 0,
    orbit = 0.0, view = nil, queue = {}, on_done = nil, model = nil, kept = nil, primed = false, rows = 12,
    follows = false, here = nil, waited = 0, changed = false, latest = nil, asked = false, works = false,
}

-- "0x0123" and "0123" are the same model.
local function model_number(s)
    return tonumber((tostring(s or ""):gsub("^0[xX]", "")), 16)
end

local function same_model(a, b)
    return model_number(a) ~= nil and model_number(a) == model_number(b)
end

local function current_model()
    return game.get_player_model and game.get_player_model() or ""
end

local function look_model(look)
    return (look or ""):match("^2|(%x+)|")
end

-- Puts a look on as soon as the character it belongs to is there, whether or not the page opens. One that belongs to
-- another than `wanted`, when that is given, is left out.
_G._rfo_keep_look = function(look, wanted)
    local model = look_model(look)
    if model and (not wanted or same_model(model, wanted)) and game.wardrobe_put_on then
        D.kept = { look = look, model = model, here = false, tries = 0, next_ms = 0 }
    end
end

local function remember(look)
    local model = look_model(look)
    if model then
        D.latest = { look = look, model = model, until_ms = rfo.now_ms() + LATEST_MS }
    end
end

-- What the character has on, to be put back later: for a moment what was put on or saved last, then what the game says.
_G._rfo_own_look = function()
    local model, l = current_model(), D.latest
    if D.kept and same_model(D.kept.model, model) then
        return D.kept.look
    elseif l and rfo.now_ms() < l.until_ms and same_model(l.model, model) then
        return l.look
    end
    return game.worn_look and game.worn_look()
end

-- The one kept for the character that was just picked; empty when there is none.
rfo.on_net("char:look", function(look)
    D.asked = false
    _G._rfo_keep_look(look)
end)

local function finish()
    D.open = false
    T.page_open = nil
    if game.wardrobe_close then
        game.wardrobe_close()
    end
    if game.sky_cam_off then
        game.sky_cam_off()
    end
    if game.set_char_freeze then
        game.set_char_freeze(false)
    end
    local done = D.on_done
    D.on_done = nil
    if done then
        done()
    end
end

-- Back to the start of the page, which then reads the clothes of the character `model` again.
local function read_again(model, now)
    game.wardrobe_close()
    D.phase, D.slots, D.queue, D.primed = "wait", nil, {}, false
    D.model, D.here, D.waited, D.since = model, nil, 0, now
end

-- Not on a game build the bridge does not know: no clothes can be read or put on there.
local function wardrobe_works()
    if not D.works and game.wardrobe_open() then
        D.works = true
        game.wardrobe_close()
    end
    return D.works
end

local function put_on_kept(now, down)
    local k = D.kept
    if not k or now < k.next_ms then
        return
    end
    k.next_ms = now + KEPT_EVERY_MS
    local here = same_model(current_model(), k.model)
    if here and not k.here then
        k.here, k.tries = true, 0
    end
    if down and not here then
        return
    end
    k.tries = k.tries + 1
    if not here then
        if k.tries >= BODY_TRIES then
            D.kept = nil
        end
        return
    end
    if D.open and D.phase ~= "wait" then
        -- The page shows the clothes the game made up, and saving those would replace this look.
        if D.changed then
            D.kept = nil
            return
        end
        read_again(k.model, now)
    end
    local on = game.wardrobe_put_on(k.look)
    if on then
        remember(k.look)
        D.kept, D.since = nil, now
    elseif not wardrobe_works() then
        D.kept = nil
    elseif on == nil or k.tries >= LOOK_TRIES then
        D.kept = nil
        T.toast("design", "اللعبة ما حمّلت شكلك • اختر شخصيتك مرة ثانية من " .. T.key_name("character"), "warn", 5000)
        if D.open and D.follows then
            finish()
        end
    end
end

-- `model`: the character the player has just chosen, perhaps still on its way; nil when they open the page themselves.
_G._rfo_open_design = function(on_done, model)
    if D.open or not (game.wardrobe_open and game.sky_cam) then
        return false
    end
    local now = rfo.now_ms()
    if D.kept and model and not same_model(D.kept.model, model) then
        D.kept = nil
    end
    D.open, D.phase, D.sel, D.slots, D.on_done = true, "wait", 1, nil, on_done
    D.model, D.follows = model or (D.kept and D.kept.model), model ~= nil
    D.here, D.waited, D.changed, D.since, D.last_ms = nil, 0, false, now, now
    D.asked = D.follows
    D.orbit, D.view, D.queue, D.held, D.primed = 0.0, nil, {}, {}, false
    T.page_open = "design"
    if game.set_char_freeze then
        game.set_char_freeze(true)
    end
    return true
end

-- Pressed now, or held long enough to repeat.
local function read_keys(now)
    local p = {}
    if not input.is_focused() then
        return p
    end
    for k, vk in pairs(VK) do
        local down = input.is_key_down(vk)
        if down and not D.prev[k] then
            p[k] = D.primed
            D.held[k] = now + HOLD_MS
        elseif down and D.held[k] and now >= D.held[k] then
            p[k] = true
            D.held[k] = now + REPEAT_MS
        end
        D.prev[k] = down
    end
    D.primed = true
    return p
end

local function look_at(now, st, part)
    local want = part and part.view or WHOLE
    local v = D.view
    if not v then
        v = { away = WHOLE.away + 0.6, up = WHOLE.up, turn = want.turn }
        D.view = v
    end
    local k = 1.0 - math.exp(-math.min(now - D.last_ms, 100) / EASE_MS)
    v.away = v.away + (want.away - v.away) * k
    v.up = v.up + (want.up - v.up) * k
    v.turn = v.turn + (want.turn - v.turn) * k
    local yaw = ((st.heading or 0.0) + 180.0 + v.turn + D.orbit) % 360.0
    local r = math.rad(yaw)
    local fx, fy = -math.sin(r), math.cos(r)
    local side = v.away * BESIDE
    game.sky_cam(
        st.x - fx * v.away - fy * side, st.y - fy * v.away + fx * side, st.z + v.up + 0.06 * v.away,
        -3.4, yaw, FOV, st.x, st.y, st.z
    )
end

local function wear(slot, style, color)
    if not game.wardrobe_wear(slot.id, style, color) then
        T.toast("design", "هالقطعة ما ركبت على شخصيتك", "warn", 2200)
        return
    end
    D.changed = true
    D.slots = game.wardrobe_slots() or D.slots
end

-- One step through the styles of a part; "nothing" is one of them where that is allowed.
local function step_style(slot, by)
    local first = slot.removable and 0 or 1
    local style = slot.style + by
    if slot.style == 0 and not slot.removable then
        style = by > 0 and 1 or slot.styles
    elseif style > slot.styles then
        style = first
    elseif style < first then
        style = slot.styles
    end
    wear(slot, style, 1)
end

local function step_color(slot, by)
    if slot.style > 0 and slot.colors > 1 then
        wear(slot, slot.style, (slot.color - 1 + by) % slot.colors + 1)
    end
end

-- A new outfit: the usual clothes, and now and then something on top.
local function shuffle()
    local always = { top = true, bottom = true, shoes = true }
    local sometimes = { hat = 0.4, glasses = 0.4, jacket = 0.3, watch = 0.5 }
    D.queue = {}
    for _, s in ipairs(D.slots) do
        if always[s.id] or (sometimes[s.id] and math.random() < sometimes[s.id]) then
            D.queue[#D.queue + 1] = { id = s.id, style = math.random(1, s.styles) }
        elseif sometimes[s.id] and s.style > 0 then
            D.queue[#D.queue + 1] = { id = s.id, style = 0 }
        end
    end
end

-- All of it in one frame: the game then loads it as one change, and the body is not put together again for every part.
local function run_queue()
    while #D.queue > 0 do
        local q = table.remove(D.queue, 1)
        if game.wardrobe_wear(q.id, q.style, q.color or 1) then
            D.changed = true
            D.slots = game.wardrobe_slots() or D.slots
            for _, s in ipairs(D.slots) do
                if s.id == q.id and s.colors > 1 and not q.colored then
                    table.insert(D.queue, 1, { id = q.id, style = q.style, colored = true, color = math.random(1, s.colors) })
                end
            end
        end
    end
end

-- The same frame in the same place as the character page, which this one follows. The camera turns when the mouse is
-- dragged beside it.
local X, Y, W = 0.014, 0.034, 0.274
local HEAD_H, ROW_H, BUTTONS_H, FOOT_H = 0.032, 0.040, 0.108, T.foot_h + 0.0265
-- Where a part's style and its colour stand; the name is at the right end.
local STYLE = { x = X + 0.098, w = 0.112 }
local COLOR = { x = X + T.pad, w = 0.082 }
local HINTS = {
    { "↑↓", "القطعة" }, { "←→", "الموديل" }, { "Q E", "اللون" }, { "A D", "لف" }, { "X", "بدون" }, { "R", "عشوائي" },
    { "Enter", "حفظ" }, { "Back", "إلغاء" },
}
local WAIT_HINTS = { { "Back", "إغلاق" } }

-- Draws the page `draw(y)` in the frame, `rows` parts high. `depth`: they come after all pages of the characters.
local function framed(page, depth, rows, sub, color, draw)
    T.begin("spawn", "left")
    local h = T.head_h + 0.0022 + HEAD_H + rows * ROW_H + BUTTONS_H + FOOT_H
    local y, bottom = T.frame("spawn", X, Y, W, h, "تصميم الشخصية", sub, color)
    T.turn("spawn/page", page, depth, X - 0.004, y, W + 0.008, bottom - y)
    draw(y)
    T.turned()
    T.finish()
end

local function button(id, x, y, w, h, label, main)
    -- The slanted ends of two neighbours reach into each other's boxes.
    local half = T.lean(h) * 0.5
    T.button("design/" .. id, x, y, w, h, label, main or T.over(x + half, y, w - 2 * half, h))
    local _, hit = T.touch(x + half, y, w - 2 * half, h)
    return hit
end

local function style_text(s)
    return s.style > 0 and string.format("%d / %d", s.style, s.styles) or (s.removable and "بدون" or "الأصلي")
end

local function color_text(s)
    return (s.style > 0 and s.colors > 0) and string.format("%d / %d", s.color, s.colors) or "-"
end

local function draw_columns(y)
    T.label("القطعة", X + W - T.pad - 0.002, y, HEAD_H, T.size.tiny, C.muted, 2)
    T.label("الموديل", STYLE.x + STYLE.w * 0.5, y, HEAD_H, T.size.tiny, C.muted, 1)
    T.label("اللون", COLOR.x + COLOR.w * 0.5, y, HEAD_H, T.size.tiny, C.muted, 1)
    T.line(X, y + HEAD_H, W)
end

-- The parts with what is worn of each; the chosen one can be changed right there. Returns the part clicked, and which
-- way its style and its colour go.
local function draw_parts(y)
    local n, style_by, color_by = #D.slots, nil, nil
    draw_columns(y)
    y = y + HEAD_H
    local tint = T.rows("design", X, y, W, ROW_H, n, D.sel)
    for i, s in ipairs(D.slots) do
        local ry, on = y + (i - 1) * ROW_H, i == D.sel
        local fg, dim = tint(i)
        if not on and T.over(X, ry, W, ROW_H) then
            T.slant(X + 0.002, ry + 0.002, W - 0.004, ROW_H - 0.004, C.inset)
        end
        T.label(PARTS[s.id] and PARTS[s.id].name or s.id, X + W - T.pad - 0.002, ry, ROW_H, T.size.body, fg, 2)
        if on then
            style_by = T.stepper(STYLE.x, ry + 0.006, STYLE.w, ROW_H - 0.012, style_text(s))
        else
            T.label(style_text(s), STYLE.x + STYLE.w * 0.5, ry, ROW_H, T.size.small, s.style > 0 and fg or dim, 1)
        end
        if on and s.style > 0 and s.colors > 1 then
            color_by = T.stepper(COLOR.x, ry + 0.006, COLOR.w, ROW_H - 0.012, color_text(s))
        else
            T.label(color_text(s), COLOR.x + COLOR.w * 0.5, ry, ROW_H, T.size.small, s.style > 0 and fg or dim, 1)
        end
    end
    local _, picked = T.touch_rows(X, y, W, ROW_H, 1, n)
    return picked, style_by, color_by
end

local function draw_buttons(y)
    local x, w, h = X + T.pad, W - 2 * T.pad, 0.038
    T.line(X, y, W)
    -- Side by side, the same gap between the slanted ends all the way down.
    local step = (w - T.lean(h) + 0.0035) / 3
    local cell = step + T.lean(h) - 0.0035
    local off = button("off", x, y + 0.010, cell, h, "بدون")
    local dice = button("dice", x + step, y + 0.010, cell, h, "عشوائي")
    local undo = button("undo", x + 2 * step, y + 0.010, cell, h, "رجّع الأول")
    local save = button("save", x, y + 0.056, w, 0.042, "احفظ والعب", true)
    return off, dice, undo, save
end

local function draw_foot(y, hints)
    T.line(X, y, W)
    T.hints(hints, X + T.pad + T.lean(T.cut) * 0.5, y + 0.0095, W - 2 * T.pad - T.lean(T.cut) * 0.5, 2)
end

local function edit(now, st)
    local n = #D.slots
    D.sel = math.min(D.sel, n)
    local p = read_keys(now)
    local slot = D.slots[D.sel]
    local picked, style_by, color_by, off, dice, undo, save
    framed("design", 101, n, "كل تغيير يظهر على شخصيتك وعند أصدقائك", C.ok, function(y)
        picked, style_by, color_by = draw_parts(y)
        y = y + HEAD_H + n * ROW_H
        off, dice, undo, save = draw_buttons(y)
        draw_foot(y + BUTTONS_H, HINTS)
    end)

    T.use_mouse()
    D.orbit = D.orbit - T.drag(X + W, 0.0, 1.0 - X - W, 1.0) * 260.0
    local spin = math.min(now - D.last_ms, 100) * 0.12
    if input.is_focused() and input.is_key_down(VK.a) then
        D.orbit = D.orbit - spin
    elseif input.is_focused() and input.is_key_down(VK.d) then
        D.orbit = D.orbit + spin
    end
    look_at(now, st, PARTS[slot.id])

    local wheel = T.wheel()
    if p.up or p.num8 or p.pad_up then
        D.sel = (D.sel == 1) and n or (D.sel - 1)
    elseif p.down or p.num2 or p.pad_down then
        D.sel = (D.sel % n) + 1
    elseif picked and picked ~= D.sel then
        D.sel = picked
    elseif p.right or p.num6 or p.pad_right or style_by == 1 or wheel < 0 then
        step_style(slot, 1)
    elseif p.left or p.num4 or p.pad_left or style_by == -1 or wheel > 0 then
        step_style(slot, -1)
    elseif p.e or p.pad_rb or color_by == 1 then
        step_color(slot, 1)
    elseif p.q or p.pad_lb or color_by == -1 then
        step_color(slot, -1)
    elseif p.x or p.pad_x or off then
        if slot.removable and slot.style > 0 then
            wear(slot, 0, 0)
        end
    elseif p.r or p.pad_y or dice then
        shuffle()
    elseif undo then
        D.queue, D.changed = {}, false
        game.wardrobe_undo()
        D.slots = game.wardrobe_slots() or D.slots
    elseif save or p.enter or p.num5 or p.pad_a then
        local look = game.wardrobe_look()
        if look then
            rfo.emit_server("char:save_look", look)
            remember(look)
        end
        finish()
        T.toast("design", "انحفظ شكلك • تقدر تغيّره من قائمة Esc", "ok", 3600)
    elseif p.back or p.esc or p.pad_b or T.mouse_back() then
        game.wardrobe_undo()
        remember(game.wardrobe_look())
        finish()
    end
end

-- The page without its words, while the game is still sorting the clothes: a light runs down over the rows.
local function draw_bones(now, y)
    local function bone(x, by, w, h, i)
        T.slant(x, by, w, h, T.faint(C.line, 0.55 + 0.35 * math.sin(now / 150.0 - i * 0.6)))
    end
    -- One line of the table: `w` wide at the right end, and under the other two titles.
    local function line(top, row_h, w, h, i)
        local by = top + (row_h - h) * 0.5
        bone(X + W - T.pad - 0.002 - w, by, w, h, i)
        bone(STYLE.x + STYLE.w * 0.5 - 0.021, by, 0.042, h, i)
        bone(COLOR.x + COLOR.w * 0.5 - 0.014, by, 0.028, h, i)
    end
    line(y, HEAD_H, 0.020, 0.007, 0)
    y = y + HEAD_H
    T.line(X, y, W)
    T.rows("design", X, y, W, ROW_H, D.rows)
    for i = 1, D.rows do
        line(y + (i - 1) * ROW_H, ROW_H, 0.026 + 0.010 * math.sin(i * 2.4), 0.012, i)
    end
    y = y + D.rows * ROW_H
    T.line(X, y, W)
    bone(X + T.pad, y + 0.010, W - 2 * T.pad, 0.038, D.rows + 1)
    bone(X + T.pad, y + 0.056, W - 2 * T.pad, 0.042, D.rows + 2)
    draw_foot(y + BUTTONS_H, WAIT_HINTS)
end

local function waiting(now, st)
    framed("wait", 100, D.rows, "نجهّز ملابس شخصيتك", C.warn, function(y)
        draw_bones(now, y)
    end)
    T.use_mouse()
    look_at(now, st, nil)
    local p = read_keys(now)
    -- Nothing repeats here, and a key still held does nothing on the finished page either.
    D.held = {}
    if p.back or p.esc or p.pad_b or T.mouse_back() then
        finish()
        return
    end
    if D.phase == "wait" then
        local here = not D.model or same_model(current_model(), D.model)
        if here ~= D.here then
            D.here, D.since = here, now
        end
        D.waited = D.waited + math.min(now - D.last_ms, 100)
        local dressing = D.kept and same_model(current_model(), D.kept.model)
        local asking = D.asked and D.waited < ANSWER_MS
        if (not here and D.waited < BODY_MS) or dressing or asking or now - D.since < SETTLE_MS then
            return
        end
        if not game.wardrobe_open() then
            finish()
            return
        end
        D.phase, D.since, D.works = "read", now, true
        return
    end
    local slots, why = game.wardrobe_slots()
    if slots and #slots > 0 then
        D.slots, D.rows, D.phase = slots, #slots, "edit"
    elseif slots or why or now - D.since > READY_MS then
        rfo.log("character design cannot open: " .. tostring(why or "no answer from the game"))
        finish()
    end
end

rfo.on_tick(function()
    local now = rfo.now_ms()
    local st = game.state()
    if not st.valid then
        return
    end
    put_on_kept(now, st.dead or st.downed)
    if not D.open then
        return
    end
    if not rfo.is_connected() or st.dead or st.downed or st.being_arrested then
        -- Not saved, so not kept: the server would put the old look on again at the next visit.
        if D.phase == "edit" then
            game.wardrobe_undo()
        end
        finish()
        return
    end
    T.selector_open = true
    for _, vk in pairs(VK) do
        input.block_key(vk)
    end
    if D.phase == "edit" then
        run_queue()
        edit(now, st)
    else
        waiting(now, st)
    end
    D.last_ms = now
end)

-- resources/voice_chat/client/voice.lua
-- CLIENT-SIDE ONLY: talking to the other players. Hold the talk key; the page in the pause menu changes who hears you,
-- whether the microphone is always open, and how loud the others are. The sound itself is the bridge's `mic`.
assert(rfo.side == "client", "voice_chat/client/voice.lua must run on client")

if not mic then -- a bridge from before the voice chat
    return
end

local T = rfo_ui
local C = T.c

T.bind("talk", "الكلام بالمايك (استمر ضاغط)", 0x42) -- B

local MODES = { "key", "open", "off" }
local MODE_NAMES = { key = "بالزر", open = "مفتوح دايم", off = "مقفل" }
local TROUBLE = {
    off = "هذا السيرفر ما فيه صوت",
    no_udp = "اتصالك ما يسمح بالصوت (UDP مقفل)",
    blocked = "ويندوز مانع المايك: الإعدادات ثم الخصوصية ثم الميكروفون",
    no_device = "ما لقيت مايك",
}
local VK = {
    up = 0x26, down = 0x28, left = 0x25, right = 0x27, enter = 0x0D, back = 0x08, esc = 0x1B, num8 = 0x68, num2 = 0x62,
    num4 = 0x64, num6 = 0x66, num5 = 0x65, pad_a = 0xC3, pad_b = 0xC4, pad_up = 0xCB, pad_down = 0xCC, pad_left = 0xCD,
    pad_right = 0xCE,
}
local S = { mode = "key", to = "all", volume = 100 }
-- Who is not to be heard, by id. Those who left are waited for by name: they come back with another id.
local muted, names, waiting = {}, {}, {}
local P = { open = false, sel = 1, friend = nil, prev = {}, asked = false, told = false, warned = false }

local function apply()
    mic.set(S.mode == "open", S.to == "near", S.volume)
end

local function save()
    apply()
    rfo.emit_server("voice:save", string.format("mode=%s;to=%s;volume=%d;", S.mode, S.to, S.volume))
end

rfo.on_net("voice:saved", function(payload)
    local mode, to, volume = (payload or ""):match("^mode=(%l+);to=(%l+);volume=(%d+);$")
    if MODE_NAMES[mode] then
        S.mode, S.to, S.volume = mode, (to == "near") and "near" or "all", math.min(200, tonumber(volume))
    end
    apply()
end)

local function close()
    P.open = false
    T.page_open = nil
end

_G._rfo_open_voice = function()
    P.open, P.sel, P.friend = true, 1, nil
    T.page_open = "voice"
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

local function step(list, value, by)
    for i, v in ipairs(list) do
        if v == value then
            return list[(i - 1 + by) % #list + 1]
        end
    end
    return list[1]
end

local function rows()
    local list = {
        { label = "المايك", value = MODE_NAMES[S.mode], turn = function(by)
            S.mode = step(MODES, S.mode, by)
        end },
        { label = "مين يسمعني", value = (S.to == "near") and "القريبين" or "كل السيرفر", turn = function(by)
            S.to = step({ "all", "near" }, S.to, by)
        end },
        { label = "صوت اللاعبين", value = S.volume .. "%", turn = function(by)
            S.volume = math.max(0, math.min(200, S.volume + by * 10))
        end },
    }
    for _, peer in ipairs(rfo.get_peers()) do
        list[#list + 1] = { label = peer.name, value = muted[peer.id] and "مكتوم" or "مسموع", mute = true, id = peer.id, turn = function()
            _G._rfo_voice_mute(peer.id, not muted[peer.id])
        end }
    end
    return list
end

-- The same settings for the phone's microphone app.
_G._rfo_voice_rows = rows
_G._rfo_voice_save = save
_G._rfo_voice_note = function()
    return TROUBLE[mic.trouble()] or ("استمر ضاغط " .. T.key_name("talk") .. " عشان تتكلم")
end
_G._rfo_voice_mute = function(id, on)
    if names[id] and on ~= nil then
        muted[id] = on or nil
        mic.mute(id, on)
    end
    return muted[id] == true
end

-- Who is here now, by their ids. Whoever was muted when they left is so again when they are back.
local function look_around()
    local before = names
    names = {}
    for _, peer in ipairs(rfo.get_peers()) do
        names[peer.id] = peer.name
    end
    for id, name in pairs(before) do
        if muted[id] and not names[id] then
            waiting[name] = true
        end
    end
    for id, name in pairs(names) do
        if waiting[name] and not before[id] then
            waiting[name] = nil
            _G._rfo_voice_mute(id, true)
        end
    end
end

local X, Y, W, ROW_H, TEST_H = 0.014, 0.110, 0.300, 0.042, 0.074
local ICONS = { "mic", "people", "sound" }
local FRIENDS = 8 -- on one page

-- Who talks now: player id -> how loud, from 0 to 1, and the same as a list. The next look can find others.
local function speaking()
    local loud, list = {}, mic.speaking()
    for _, s in ipairs(list) do
        loud[s.id] = s.level
    end
    return loud, list
end

-- One of the three settings. Returns -1 or 1 when an arrow is clicked.
local function draw_setting(i, r, y, fg)
    local right = X + W - T.pad - 0.002
    right = right - T.icon(ICONS[i], right - 0.006, y, ROW_H, 0.0185, fg) * 1.9
    T.label(r.label, right, y, ROW_H, T.size.body, fg, 2)
    return T.stepper(X + T.pad + 0.004, y + 0.007, 0.122, ROW_H - 0.014, r.value)
end

local function draw_friend(r, y, fg, dim, level)
    local off = muted[r.id]
    local right, left = X + W - T.pad - 0.002, X + T.pad + 0.004
    right = right - T.icon(off and "mute" or level and "sound" or "person", right - 0.006, y, ROW_H, 0.0185, fg) * 1.9
    left = left + T.switch("voice/" .. r.id, left, y, ROW_H, not off) + 0.006
    T.label(r.value, left, y, ROW_H, T.size.small, dim, 0)
    left = left + 0.034
    if level then
        T.meter(left, y + ROW_H * 0.5 - 0.0040, 0.044, 0.0080, level, C.ok)
        left = left + 0.050
    end
    T.label(T.fit(r.label, right - left, T.size.body), right, y, ROW_H, T.size.body, fg, 2)
end

-- The own microphone, heard by nobody but this meter.
local function draw_test(y, trouble)
    T.section("جرّب مايكك", X, y, W, 0.036, "mic", S.mode ~= "off" and not TROUBLE[trouble] and "ما ينرسل شي" or nil)
    local left, room = X + T.pad + 0.004, W - 2 * T.pad - 0.006
    if TROUBLE[trouble] or S.mode == "off" then
        T.label(T.fit(TROUBLE[trouble] or "المايك مقفل من فوق", room, T.size.small), left + room, y + 0.036, 0.024, T.size.small,
            TROUBLE[trouble] and C.warn or C.muted, 2)
    else
        T.meter(left, y + 0.042, room, 0.0130, T.ease("voice/own", (mic.own()), 40), C.ok)
    end
end

local function draw_page(list, trouble)
    -- The friends have a title, which takes the place of a row.
    local friends = #list - #ICONS
    local first, last, page, pages = T.page(P.sel - #ICONS, friends, FRIENDS)
    local places = #ICONS + 1 + math.max(1, math.min(friends, FRIENDS))
    local h = T.head_h + 0.006 + places * ROW_H + TEST_H + T.foot_h
    local sub, color = "استمر ضاغط " .. T.key_name("talk") .. " عشان تتكلم", C.ok
    if TROUBLE[trouble] then
        sub, color = "المايك ما يشتغل", C.warn
    elseif S.mode ~= "key" then
        sub, color = S.mode == "open" and "مايكك مفتوح دايم" or "مايكك مقفل", S.mode == "open" and C.ok or C.muted
    end

    T.begin("voice", "left")
    T.dim("left")
    local top, bottom = T.frame("voice", X, Y, W, h, "الصوت والمايك", sub, color)
    top = top + 0.002
    local tint = T.rows("voice", X, top, W, ROW_H, places, P.sel > #ICONS and P.sel - first + 2 or P.sel)
    local by = nil
    for i = 1, #ICONS do
        by = draw_setting(i, list[i], top + (i - 1) * ROW_H, (tint(i))) or by
    end
    local y = top + (#ICONS + 1) * ROW_H
    T.section("اللاعبين", X, y - ROW_H, W, ROW_H, "people", pages > 1 and string.format("صفحة %d من %d", page, pages) or nil)
    if friends == 0 then
        T.label("ما فيه أحد معك الحين", X + W - T.pad - 0.002, y, ROW_H, T.size.small, C.muted, 2)
    end
    local loud = speaking()
    T.turn("voice/page", page, page, X, y, W, (places - #ICONS - 1) * ROW_H)
    for i = #ICONS + first, #ICONS + last do
        local fg, dim = tint(i - first + 2)
        draw_friend(list[i], y + (i - #ICONS - first) * ROW_H, fg, dim, loud[list[i].id])
    end
    T.turned()
    draw_test(top + places * ROW_H + 0.002, trouble)
    T.foot(X, bottom, W, { { "←→", "تغيير" }, { "↑↓", "تنقل" }, { "Esc", "رجوع" } })
    T.finish()

    local hover, clicked = T.touch_rows(X, top, W, ROW_H, 1, #ICONS)
    if not hover then
        hover, clicked = T.touch_rows(X, y, W, ROW_H, #ICONS + first, #ICONS + last)
    end
    return hover, clicked, by or clicked and 1
end

local function page(trouble)
    T.selector_open = true
    for _, vk in pairs(VK) do
        input.block_key(vk)
    end
    if S.mode ~= "off" then
        mic.test()
    end
    local list = rows()
    -- Stays on the same friend when others come and go.
    for i, r in ipairs(list) do
        if r.id and r.id == P.friend then
            P.sel = i
        end
    end
    P.sel = math.min(P.sel, #list)
    local p = pressed_keys()
    local hover, clicked, by = draw_page(list, trouble)
    T.use_mouse()
    by = (p.right or p.num6 or p.pad_right or p.enter or p.num5 or p.pad_a) and 1 or (p.left or p.num4 or p.pad_left) and -1 or by
    if p.up or p.num8 or p.pad_up then
        P.sel = (P.sel == 1) and #list or (P.sel - 1)
    elseif p.down or p.num2 or p.pad_down then
        P.sel = (P.sel % #list) + 1
    elseif p.esc or p.back or p.pad_b or T.mouse_back() then
        close()
    elseif by then
        P.sel = clicked or P.sel
        list[P.sel].turn(by)
        save()
    elseif hover then
        P.sel = hover
    elseif T.wheel() ~= 0 then
        P.sel = math.max(1, math.min(#list, P.sel - T.wheel()))
    end
    P.friend = list[P.sel].id
end

-- A small sign for a voice: how loud, and whose.
local function draw_voice(id, side, right, y, w, icon, name, level, color)
    local h = 0.034
    local lean = T.lean(h)
    local badge = 0.018 + lean
    T.begin("talk/" .. id, side)
    T.slant(right - w, y, w, h, C.bg)
    T.slant(right - badge, y, badge, h, color)
    T.icon(icon, right - badge * 0.5, y, h, 0.0165, C.on_accent)
    T.label(T.fit(name, w - badge - lean - 0.054, T.size.body), right - badge - 0.006, y, h, T.size.body, C.text, 2)
    T.meter(right - w + lean + 0.004, y + h * 0.5 - 0.0040, 0.040, 0.0080, level, color)
    T.finish()
end

-- Who talks stands bottom right above the edge, each in the same place as long as they talk; the own microphone is at
-- the bottom in the middle.
local MAX_TALKING = 6
local places = {}

local function draw_talking()
    local loud, list = speaking()
    local seated = {}
    for i = 1, MAX_TALKING do
        if places[i] and loud[places[i]] then
            seated[places[i]] = true
        else
            places[i] = nil
        end
    end
    for _, s in ipairs(list) do
        for i = 1, MAX_TALKING do
            if not seated[s.id] and not places[i] then
                places[i], seated[s.id] = s.id, true
            end
        end
    end
    for i = 1, MAX_TALKING do
        local id = places[i]
        if id then
            draw_voice(id, "right", 0.986, 0.940 - i * 0.040, 0.150, "sound", names[id] or "لاعب", loud[id], C.ok)
        end
    end
    local level, sending = mic.own()
    if sending then
        draw_voice("me", "bottom", 0.565, 0.940, 0.130, "mic", "تتكلم", level, C.accent)
    end
end

rfo.on_tick(function()
    if not rfo.is_connected() then
        return
    end
    if not P.asked then
        P.asked = true
        rfo.emit_server("voice:get", "")
    end
    look_around()
    local trouble = mic.trouble()
    local st = game.state()
    if P.open and (st.dead or st.downed) then
        close()
    end
    if P.open then
        page(trouble)
    end
    draw_talking()
    local down = S.mode == "key" and not T.typing and input.is_focused() and input.is_key_down(T.key("talk"))
    if down then
        mic.talk()
        if TROUBLE[trouble] and not P.warned then
            T.toast("voice", TROUBLE[trouble], "warn", 5000)
        end
    end
    P.warned = down
    if not P.told and S.mode == "key" and trouble == "" and not T.selector_open and #rfo.get_peers() > 0 then
        P.told = true
        T.toast("voice", "استمر ضاغط " .. T.key_name("talk") .. " عشان تتكلم مع اللاعبين", "accent", 6000)
    end
end)

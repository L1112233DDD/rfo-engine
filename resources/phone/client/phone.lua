-- resources/phone/client/phone.lua
-- CLIENT-SIDE ONLY: the SMSM phone. The game's phone comes out of the pocket as always, but its screen shows ours, with
-- our apps. The game's own phone stays one app away ("game phone"), and a phone the game takes out by itself (a call in
-- the story) is never covered.
assert(rfo.side == "client", "phone/client/phone.lua must run on client")

if not (phone and phone.ready and phone.ready()) then -- an older bridge or ViceHook: the game's phone stays as it is
    return
end

local T = rfo_ui
local C = T.c
local L = rfo_phone_look

local VK = {
    up = 0x26, down = 0x28, left = 0x25, right = 0x27, enter = 0x0D, back = 0x08, esc = 0x1B, num8 = 0x68, num2 = 0x62,
    num4 = 0x64, num6 = 0x66, num5 = 0x65, pad_a = 0xC3, pad_b = 0xC4, pad_up = 0xCB, pad_down = 0xCC, pad_left = 0xCD,
    pad_right = 0xCE,
}
-- What the game's phone would answer to: select (Shift, Enter), back (R, Backspace), the arrows (E is "right"), Space, F.
local GAME_PHONE_KEYS = { 0x10, 0xA0, 0xA1, 0x52, 0x45, 0x20, 0x46 }
-- Keys that write.
local WRITING = { 0x20 }
for vk = 0x30, 0x39 do WRITING[#WRITING + 1] = vk end
for vk = 0x41, 0x5A do WRITING[#WRITING + 1] = vk end
for vk = 0x60, 0x6F do WRITING[#WRITING + 1] = vk end
for vk = 0xBA, 0xC0 do WRITING[#WRITING + 1] = vk end
for vk = 0xDB, 0xDF do WRITING[#WRITING + 1] = vk end
WRITING[#WRITING + 1] = 0xE2

-- The phone counts as taken out by the player when it lights up this soon after the key.
local TAKEN_OUT_MS = 2500
local PUT_AWAY_MS = 1600
local TEXT_MAX = 200
-- While the phone is out it asks for news this often: a message to everyone from the launcher is told to nobody.
local NEWS_MS = 4000
local NEWS_GAP_MS = 500
-- A message that is still on its way is shown this long.
local SENDING_MS = 8000

local REFUSED = {
    too_many = "شوي شوي، انتظر ثانية",
    nobody_there = "هذا اللاعب مو موجود",
    unavailable = "الرسائل مو شغالة الحين",
    invalid = "الرسالة ما تنرسل كذا",
}

-- `key` is what the selected row or tile stands for, `read` the last message read of single conversations.
local P = {
    covering = false, handed = false, was_open = false, wanted_ms = -1e9, away_ms = nil, after = nil, asked = false,
    app = "home", sel = 1, key = nil, stack = {}, prev = {}, news_ms = -1e9, stale = false, erase_ms = 0,
    me = nil, seen = 0, read = {}, messages = {}, with = nil, who = nil, name = nil, draft = "", sent = nil, note = nil,
    run = nil,
}

local function now()
    return rfo.now_ms()
end

local function save()
    rfo.emit_server("phone:save", string.format("theme=%s;seen=%d;", L.theme.id, P.seen))
end

local function hold_keys()
    for k in pairs(VK) do
        P.prev[k] = true
    end
    for _, vk in ipairs(WRITING) do
        P.prev[vk] = true
    end
end

local function go(app)
    P.stack[#P.stack + 1] = { P.app, P.sel, P.key }
    P.app, P.sel, P.key, P.note = app, 1, nil, nil
end

local function put_away(after)
    P.away_ms, P.after = now(), after
    phone.close()
end

local function back()
    local last = table.remove(P.stack)
    P.note = nil
    if last then
        P.app, P.sel, P.key = last[1], last[2], last[3]
    else
        put_away(nil)
    end
end

-- The game's own phone, until it goes back into the pocket.
local function hand_over()
    P.covering, P.handed = false, true
    T.page_open = nil
    phone.hide()
end

-- Messages --------------------------------------------------------------------------------------------------------

rfo.on_net("phone:saved", function(payload)
    P.got = true
    local theme, seen = tostring(payload):match("^theme=(%l+);seen=(%d+);$")
    if theme then
        L.set_theme(theme)
        P.seen = math.max(P.seen, tonumber(seen))
    end
end)

-- The other side of a message: "" for everyone.
local function other_side(m)
    if m.to == "" then
        return ""
    end
    return m.from == P.me and m.to or m.from
end

-- What has arrived of the player's own messages after number `known` is not on its way any more.
local function own_arrived(known)
    for i = #P.messages, 1, -1 do
        local m = P.messages[i]
        if m.id <= known then
            return
        elseif m.from == P.me and P.sent and P.sent.with == other_side(m) then
            P.sent = nil
        end
    end
end

-- First line the player's own name, then `id from to seconds text` with tabs between.
rfo.on_net("phone:messages", function(payload)
    local newest = P.messages[#P.messages]
    -- Nothing in the first answer is new.
    local known = not P.me and math.huge or newest and newest.id or 0
    local list, first = {}, true
    for line in tostring(payload):gmatch("[^\n]+") do
        if first then
            P.me, first = line, false
        else
            local id, from, to, at, text = line:match("^(%d+)\t([^\t]*)\t([^\t]*)\t(%d+)\t(.*)$")
            if id then
                list[#list + 1] = { id = tonumber(id), from = from, to = to, at = tonumber(at), text = text }
            end
        end
    end
    P.messages = list
    own_arrived(known)
end)

rfo.on_net("phone:refused", function(why)
    P.note = REFUSED[why] or REFUSED.unavailable
    -- Not lost: it is written again, unless the player is already writing something else.
    local sent = P.sent
    P.sent = nil
    if sent and P.app == "thread" and P.with == sent.with and P.draft == "" then
        P.draft = sent.text
    end
end)

rfo.on_net("phone:spot_sent", function(count)
    local n = tonumber(count) or 0
    P.note = n > 0 and ("وصل مكانك لـ " .. n .. " من اللاعبين") or count == "wait" and REFUSED.too_many
        or "ما فيه أحد معك في نفس الطور"
end)

local function ask_news()
    P.news_ms, P.stale = now(), false
    rfo.emit_server("phone:news", "")
end

rfo.on_net("launcher:message", function()
    P.stale = true
end)

-- One to everyone: a phone in the pocket asks when it comes out.
rfo.on_net("launcher:everyone", function()
    P.stale = P.stale or P.covering
end)

-- How many messages are new, all of them or those of one conversation, and the last of them.
local function unread(with)
    local n, last = 0, nil
    for _, m in ipairs(P.messages) do
        local side = other_side(m)
        if m.from ~= P.me and m.id > math.max(P.seen, P.read[side] or 0) and (with == nil or side == with) then
            n, last = n + 1, m
        end
    end
    return n, last
end

-- Opening a conversation reads everything up to now: one number is kept, not one for each person. What comes while it is
-- open is read when it belongs to it; the others stay new.
local function mark_read(opening)
    local last = P.messages[#P.messages]
    if not last then
        return
    end
    P.read[P.with] = last.id
    if last.id > P.seen and (opening or unread() == 0) then
        P.seen = last.id
        save()
    end
end

local function talk_to(name)
    P.with, P.draft = name, ""
    mark_read(true)
    ask_news()
    go("thread")
    hold_keys()
end

local function ago(at)
    local minutes = math.max(0, (now() // 1000 - at) // 60)
    if minutes < 1 then
        return "الحين"
    elseif minutes < 60 then
        return "قبل " .. minutes .. " د"
    elseif minutes < 1440 then
        return "قبل " .. minutes // 60 .. " س"
    end
    return "قبل " .. minutes // 1440 .. " يوم"
end

-- Players ---------------------------------------------------------------------------------------------------------

local function find_peer(field, value)
    for _, p in ipairs(rfo.get_peers()) do
        if p[field] == value then
            return p
        end
    end
end

local function distance(p)
    if math.abs(p.x) <= 1.0 and math.abs(p.y) <= 1.0 then
        return "خارج الماب"
    end
    local st = game.state()
    local d = math.sqrt((p.x - st.x) ^ 2 + (p.y - st.y) ^ 2)
    return d < 1000 and string.format("%d م", math.floor(d)) or string.format("%.1f كم", d / 1000)
end

-- What a player is doing, in a few words with their colour.
local function doing(p)
    local text, color = T.doing(p.id)
    return text or "يختار الطور", color or C.info
end

-- From 0 to 1, with its colour.
local function health(p)
    local part = math.max(0, math.min(1, (p.health or 100) / 100))
    return part, part > 0.5 and C.ok or part > 0.25 and C.warn or C.danger
end

local function on_the_way(p)
    return p.in_vehicle and "car" or "walk"
end

-- Apps ------------------------------------------------------------------------------------------------------------

local function opens(global)
    return function()
        put_away(function()
            if _G[global] then
                _G[global](false)
            end
        end)
    end
end

local function mode_name()
    return (_G._rfo_mode == "pvp") and "PvP" or "قصة"
end

local function mic_broken()
    return (mic.trouble() or "") ~= ""
end

local function apps()
    local peers = #rfo.get_peers()
    local list = {
        { icon = "chats", label = "الرسائل", badge = unread(), run = function() ask_news() go("messages") end },
        { icon = "people", label = "اللاعبين", note = peers > 0 and peers .. " معك" or nil, run = function() go("players") end },
    }
    local function add(icon, label, run, note, badge)
        list[#list + 1] = { icon = icon, label = label, run = run, note = note, badge = badge }
    end
    if _G._rfo_voice_rows then
        local broken = mic_broken()
        add(broken and "mic_off" or "mic", "المايك", function() go("mic") end, broken and "مو شغال" or _G._rfo_voice_rows()[1].value)
    end
    if _G._rfo_open_char_selector then
        add("swap_person", "الشخصية", opens("_rfo_open_char_selector"))
    end
    if _G._rfo_open_design and game.wardrobe_open then
        add("brush", "الملابس", function()
            put_away(function() _G._rfo_open_design() end)
        end)
    end
    if _G._rfo_open_arrival then
        add("world", "الطور", opens("_rfo_open_arrival"), mode_name())
    end
    add("camera", "الكاميرا", hand_over)
    if _G._rfo_game_menu and input.open_game_menu then
        add("map", "الخريطة", opens("_rfo_game_menu"))
    end
    if _G._rfo_open_keys then
        add("keyboard", "الأزرار", opens("_rfo_open_keys"))
    end
    add("palette", "الثيم", function() go("theme") end, L.theme.label)
    if rfo.get_role() == "admin" and _G._rfo_open_admin then
        add("shield", "الإدارة", opens("_rfo_open_admin"))
    end
    add("phone", "جوال القصة", hand_over, nil, phone.badges())
    return list
end

local function conversations()
    local names, list = {}, { { with = "", label = "الكل", sub = "كل من في السيرفر واللانشر" } }
    local function add(name)
        if name ~= "" and name ~= P.me and not names[name] then
            names[name] = { with = name, label = name }
            list[#list + 1] = names[name]
        end
    end
    for i = #P.messages, 1, -1 do
        local m = P.messages[i]
        local side = other_side(m)
        add(side)
        local entry = (side == "") and list[1] or names[side]
        if entry and not entry.at then
            entry.at = m.at
            entry.sub = (m.from == P.me and "أنت: " or (side == "" and m.from .. ": " or "")) .. m.text
        end
    end
    for _, p in ipairs(rfo.get_peers()) do
        add(p.name)
        if names[p.name] then
            names[p.name].here = true
        end
    end
    return list
end

-- The apps that are lists. Each gives what it shows at this moment: icon, title, note, color, and `rows`, see L.list. The
-- light stays on a row as long as there is one with its `key`.
local LISTS = {}

function LISTS.messages()
    local rows = {}
    for _, c in ipairs(conversations()) do
        rows[#rows + 1] = {
            key = c.with, label = c.label, sub = c.sub or "ابدأ محادثة", long = true, value = c.at and ago(c.at),
            badge = unread(c.with), icon = c.with == "" and "people" or "person",
            icon_color = c.here and C.ok or c.with ~= "" and C.muted or nil,
            run = function() talk_to(c.with) end,
        }
    end
    return { icon = "chats", title = "الرسائل", note = "نفس محادثات اللانشر", rows = rows }
end

function LISTS.players()
    local peers = rfo.get_peers()
    local rows = { { key = "spot", icon = "pin", label = "أرسل مكاني للكل", sub = "علامة على خريطتهم", run = function()
        rfo.emit_server("phone:share_spot", "")
    end } }
    -- The same as the radar's key; in PvP nobody leaves their area this way.
    if #peers > 0 and T.key("meetup") ~= 0 and _G._rfo_mode ~= "pvp" then
        rows[2] = { key = "meetup", icon = "bolt", label = "انتقال لصديق", sub = "تنتقل أنت بجانبه", run = function()
            put_away(function() rfo.emit_server("radar:request_meetup", "") end)
        end }
    end
    for _, p in ipairs(peers) do
        local tag, tag_color = doing(p)
        local part, part_color = health(p)
        rows[#rows + 1] = {
            key = p.id, icon = on_the_way(p), label = p.name, long = true, value = distance(p), tag = tag, tag_color = tag_color,
            part = part, part_color = part_color,
            run = function() P.who, P.name = p.id, p.name go("player") end,
        }
    end
    return { icon = "people", title = "اللاعبين", note = #peers == 0 and "ما في أحد غيرك الآن" or #peers .. " معك في السيرفر",
        rows = rows }
end

function LISTS.player()
    local p = find_peer("id", P.who)
    if not p then
        return { icon = "person", title = P.name, rows = { { icon = "close", label = "طلع من السيرفر", run = back } } }
    end
    local rows = { { icon = "chat", label = "رسالة", run = function() talk_to(p.name) end } }
    if _G._rfo_voice_mute then
        local off = _G._rfo_voice_mute(p.id)
        rows[2] = { icon = off and "mute" or "sound", label = "صوته عندي", value = off and "مكتوم" or "مسموع", run = function()
            _G._rfo_voice_mute(p.id, not off)
        end }
    end
    local text, color = doing(p)
    local part, part_color = health(p)
    local slow = p.ping_ms >= 160 and C.danger or p.ping_ms >= 80 and C.warn or C.ok
    return { icon = "person", title = p.name, note = text, color = color, rows = rows, cells = {
        { icon = "heart", label = "الصحة", value = math.ceil(part * 100) .. "%", color = part_color },
        { icon = on_the_way(p), label = "المسافة", value = distance(p), color = C.title },
        { icon = "signal", label = "الاتصال", value = p.ping_ms .. " ms", color = slow },
    } }
end

local MIC_ICONS = { "mic", "people", "sound" }

function LISTS.mic()
    local rows = {}
    for i, r in ipairs(_G._rfo_voice_rows()) do
        rows[i] = { key = r.id or r.label, label = r.label, long = r.mute, value = r.value, icon = r.mute and "person" or MIC_ICONS[i],
            turn = function(by)
                r.turn(by)
                _G._rfo_voice_save()
            end }
    end
    local broken = mic_broken()
    return { icon = broken and "mic_off" or "mic", title = "المايك", rows = rows, level = mic.own(),
        note = broken and "المايك مو شغال" or _G._rfo_voice_note(), color = broken and C.warn or nil,
        trouble = broken and _G._rfo_voice_note() or nil }
end

function LISTS.theme()
    local rows = {}
    for i, t in ipairs(L.themes) do
        rows[i] = { key = t.id, label = t.label, theme = t, icon = t == L.theme and "ok" or "palette",
            value = t == L.theme and "الحالي" or nil, run = function()
                L.set_theme(t.id)
                save()
            end }
    end
    return { icon = "palette", title = "الثيم", note = "شكل جوالك", rows = rows }
end

-- Drawing and keys -------------------------------------------------------------------------------------------------

local function clock_text()
    local env = story.get_env()
    return string.format("%02d:%02d", env.hour, env.minute)
end

-- The page itself, until T.turned(); `h` is how high the content of an app is.
local function begin_page(h)
    L.screen(clock_text(), rfo.get_ping(), h)
    T.turn("phone/page", P.app, #P.stack, 0.0, 0.0, 1.0, 1.0)
end

local function key_of(row)
    return row.key or row.label
end

-- Where the light is now that the list may have changed.
local function find_selected(list)
    P.sel = math.max(1, math.min(P.sel, #list))
    if key_of(list[P.sel]) == P.key then
        return
    end
    for i, row in ipairs(list) do
        if key_of(row) == P.key then
            P.sel = i
            return
        end
    end
end

local function home(p)
    local list = apps()
    find_selected(list)
    if p.right then
        P.sel = P.sel - 1
    elseif p.left then
        P.sel = P.sel + 1
    elseif p.up then
        P.sel = P.sel - L.columns
    elseif p.down then
        local above_last = (P.sel - 1) // L.columns < (#list - 1) // L.columns
        P.sel = (P.sel + L.columns > #list and above_last) and #list or P.sel + L.columns
    end
    P.sel = (P.sel - 1) % #list + 1
    P.key = key_of(list[P.sel])

    begin_page(nil)
    local n, last = unread()
    L.clock(clock_text(), mode_name() .. " • " .. (#rfo.get_peers() + 1) .. " في السيرفر", n > 0)
    if last then
        L.news(n, last.from .. ": " .. last.text)
    end
    L.grid(list, P.sel)
    L.home_foot({ { "Enter", "فتح" }, { "Backspace", "إغلاق" } })
    T.turned()
    if p.enter then
        P.run = list[P.sel].run
    elseif p.back then
        back()
    end
end

local function list_app(p)
    local app = LISTS[P.app]()
    local list = app.rows
    find_selected(list)
    if p.up then
        P.sel = (P.sel - 2) % #list + 1
    elseif p.down then
        P.sel = P.sel % #list + 1
    end
    P.key = key_of(list[P.sel])
    if P.app == "mic" then
        mic.test()
    end

    local more = (app.cells and L.cells_h or 0) + (app.level and L.level_h or 0)
    local per_page = (L.full - more) // L.row_h
    begin_page(math.min(#list, per_page) * L.row_h + more)
    local y = L.head(app.icon, app.title, P.note or app.note, P.note and C.title or app.color)
    if app.cells then
        y = L.cells(app.cells, y)
    end
    local below, page, pages = L.list("phone/" .. P.app, list, P.sel, y, per_page)
    if app.level then
        L.level(below, app.level, app.trouble)
    end
    local chosen = list[P.sel]
    L.foot({ chosen.turn and { "←→", "تغيير" } or { "Enter", "اختيار" }, { "Backspace", "رجوع" } }, page, pages)
    T.turned()
    local by = (p.right or p.enter) and 1 or p.left and -1
    if p.back then
        back()
    elseif chosen.turn and by then
        chosen.turn(by)
    elseif chosen.run and p.enter then
        chosen.run()
    end
end

local function write(p)
    for _, vk in ipairs(WRITING) do
        local down = input.is_key_down(vk)
        if down and not P.prev[vk] and (utf8.len(P.draft) or 0) < TEXT_MAX then
            P.draft = P.draft .. input.key_text(vk)
        end
        P.prev[vk] = down
        input.block_key(vk)
    end
    -- Held down, Backspace keeps erasing.
    if P.draft ~= "" and (p.back or (input.is_key_down(VK.back) and now() > P.erase_ms)) then
        P.draft = P.draft:sub(1, (utf8.offset(P.draft, -1) or 1) - 1)
        P.erase_ms = now() + (p.back and 400 or 45)
    end
end

-- The open conversation, the newest message first, what is still on its way before all others.
local function conversation()
    local list, sent = {}, P.sent
    if sent and sent.with == P.with and now() - sent.ms < SENDING_MS then
        list[1] = { text = sent.text, mine = true, sending = true, when = "ينرسل..." }
    end
    for i = #P.messages, 1, -1 do
        local m = P.messages[i]
        if other_side(m) == P.with then
            local mine = m.from == P.me
            list[#list + 1] = { text = m.text, mine = mine, name = not mine and P.with == "" and m.from or nil, when = ago(m.at) }
        end
    end
    return list
end

-- What the other side is doing at this moment.
local function company()
    if P.with == "" then
        return "كل من في السيرفر واللانشر"
    end
    local p = find_peer("name", P.with)
    if p then
        return doing(p)
    end
    return "مو في السيرفر الحين"
end

local function thread(p)
    T.typing = true
    local had = P.draft ~= ""
    write(p)
    mark_read()

    begin_page(L.full)
    local note, color = company()
    if P.note then
        note, color = P.note, C.warn
    end
    L.head(P.with == "" and "people" or "person", P.with == "" and "الكل" or P.with, note, color)
    L.talk(conversation(), P.draft, TEXT_MAX - (utf8.len(P.draft) or 0))
    L.foot({ { "Enter", "إرسال" }, { "Esc", "رجوع" } })
    T.turned()

    if p.enter and P.draft:find("%S") then
        P.note = nil
        rfo.emit_server("phone:send", P.with .. "\n" .. P.draft)
        P.sent, P.draft = { with = P.with, text = P.draft, ms = now() }, ""
    elseif p.esc or p.pad_back or (p.back and not had) then
        T.typing = nil
        back()
    end
end

local function pressed()
    local d = {}
    for k, vk in pairs(VK) do
        local down = input.is_key_down(vk)
        d[k] = down and not P.prev[k]
        P.prev[k] = down
    end
    if P.app == "thread" then
        return { enter = d.enter or d.pad_a, back = d.back, esc = d.esc, pad_back = d.pad_b }
    end
    return {
        up = d.up or d.num8 or d.pad_up, down = d.down or d.num2 or d.pad_down, left = d.left or d.num4 or d.pad_left,
        right = d.right or d.num6 or d.pad_right, enter = d.enter or d.num5 or d.pad_a, back = d.back or d.esc or d.pad_b,
    }
end

local function block_game_phone()
    for _, vk in pairs(VK) do
        input.block_key(vk)
    end
    for _, vk in ipairs(GAME_PHONE_KEYS) do
        input.block_key(vk)
    end
end

local function draw(p)
    phone.draw(function()
        T.on(0.5, function()
            if P.app == "home" then
                home(p)
            elseif P.app == "thread" then
                thread(p)
            else
                list_app(p)
            end
        end)
    end)
    -- Only now: phone.draw ends by showing what was drawn, so an app that hides our screen has to come after it.
    local run = P.run
    P.run = nil
    if run then
        run()
    end
end

local function put_back()
    if P.covering or P.handed then
        phone.hide()
    end
    if T.page_open == "phone" then
        T.page_open = nil
    end
    T.typing = nil
    P.covering, P.handed, P.away_ms = false, false, nil
    P.app, P.sel, P.key, P.stack, P.draft = "home", 1, nil, {}, ""
    local after = P.after
    P.after = nil
    if after then
        after()
    end
end

rfo.on_tick(function()
    if not rfo.is_connected() then
        P.asked = false
        return
    end
    local age = now() - P.news_ms
    if not P.asked then
        P.asked = true
        P.got = false
        (rfo.ask_until or rfo.emit_server)("phone:get", "", function() return P.got end)
        ask_news()
    elseif (P.stale and age > NEWS_GAP_MS) or (P.covering and age > NEWS_MS) then
        ask_news()
    end
    T.typing = nil
    local open = phone.is_open()
    local free = (T.page_open == nil or T.page_open == "phone") and not T.pause_open and not T.admin_open
    if not open then
        if P.was_open then
            put_back()
        end
        P.was_open = false
        if input.is_focused() and free and not T.selector_open and (input.is_key_down(VK.up) or input.is_key_down(VK.pad_up)) then
            P.wanted_ms = now()
        end
        -- Drawn before the phone lights up, so that the game's own screen does not flash.
        if now() - P.wanted_ms < TAKEN_OUT_MS then
            P.covering = true
            draw({})
        elseif P.covering then
            P.covering = false
            phone.hide()
        end
        return
    end
    if not P.was_open then
        P.was_open = true
        P.covering = now() - P.wanted_ms < TAKEN_OUT_MS
        P.handed = not P.covering
        P.wanted_ms = -1e9
        if P.covering then
            ask_news()
            hold_keys()
        else
            phone.hide()
        end
    end
    if not P.covering then
        return
    end
    if P.away_ms then
        draw({})
        if now() - P.away_ms > PUT_AWAY_MS then -- the game kept it out: never leave the player stuck behind our screen
            P.away_ms, P.after = nil, nil
            hand_over()
        end
        return
    end
    if not free then
        draw({})
        return
    end
    T.page_open = "phone"
    block_game_phone()
    draw(pressed())
end)

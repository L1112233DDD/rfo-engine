-- resources/char_select/client/loadout.lua
-- CLIENT-SIDE ONLY: PvP loadouts. Every player puts together three of their own and picks the one to play with; the
-- server keeps them (server/loadout.lua). The weapons are lent by the bridge (game.set_loadout): full rounds at the
-- start and after every death, no other weapon in PvP, and all of it goes back when the player leaves PvP.
-- The body has room for two long guns: the third one is in the bag, and a key trades it for the one in the hand.
-- Opens by itself the first time someone goes into PvP, later from the pause menu through _rfo_open_loadout.
assert(rfo.side == "client", "char_select/client/loadout.lua must run on client")

local T = rfo_ui
local C = T.c
T.bind("swap_gun", "تبديل السلاح اللي في الشنطة", 0x5A) -- Z
T.bind("dodge", "الدحرجة وأنت مصوّب (PvP)", 0x20) -- Space

-- PvP is played with a machine gun, a shotgun, a pistol and a sniper rifle, nothing else. By the groups of game.catalog().
local SLOTS = {
    { name = "الرشاش", icon = "bolt", groups = { "Assault Rifles", "SMGs", "Machine Guns" } },
    { name = "الشوزن", icon = "sun", groups = { "Shotguns" } },
    { name = "المسدس", icon = "dot", icon_h = 0.0105, groups = { "Pistols", "Revolvers" } },
    { name = "السنايبر", icon = "target", groups = { "Sniper Rifles" } },
}
local GROUP_AR = {
    ["Assault Rifles"] = "رشاشات هجومية", ["SMGs"] = "رشاشات خفيفة", ["Machine Guns"] = "رشاشات ثقيلة",
    ["Shotguns"] = "شوزن", ["Pistols"] = "مسدسات", ["Revolvers"] = "ريفولفر", ["Sniper Rifles"] = "قناصات",
}
-- For someone who has never made their own. [shared/catalog.json]
local FIRST = "1;298D4E30|F238661C|63701876|C4E9D4ED;5EA6E528|A4C51AAE|5875B5DC|F6F083A9;D1882243|218CBD7D|29EB8AE0|13A8DC79"

local VK = {
    up = 0x26, down = 0x28, left = 0x25, right = 0x27, enter = 0x0D, back = 0x08, esc = 0x1B,
    q = 0x51, e = 0x45, x = 0x58, one = 0x31, two = 0x32, three = 0x33,
    num8 = 0x68, num2 = 0x62, num4 = 0x64, num6 = 0x66, num5 = 0x65,
    pad_a = 0xC3, pad_b = 0xC4, pad_x = 0xC5, pad_y = 0xC6, pad_rb = 0xC7, pad_lb = 0xC8,
    pad_up = 0xCB, pad_down = 0xCC, pad_left = 0xCD, pad_right = 0xCE,
}
local HOLD_MS, REPEAT_MS = 380, 130
-- The other pages of the arrival follow each other within a frame or two; this one waits until they are through.
local QUIET_MS = 500
-- From one dodge to the next.
local DODGE_MS = 2000

local L = {
    sets = nil, used = 1, before = nil, open = false, sel = 1, group = {}, prev = {}, held = {}, primed = false,
    offered = false, lent = false, down = false, quiet_since = nil, refused_ms = 0, told = false,
    bag = nil, swapping = false, cleared = false,
}

-- Every weapon of a slot, group after group: { name, hash, group }.
local function weapons_of(slot)
    if slot.list then
        return slot.list
    end
    slot.list = {}
    local by_name = {}
    for _, cat in ipairs(game.catalog().weapon_cats) do
        by_name[cat.name] = cat.items
    end
    for g, group in ipairs(slot.groups) do
        for _, w in ipairs(by_name[group] or {}) do
            slot.list[#slot.list + 1] = { name = w.name, hash = w.hash % 0x100000000, group = g }
        end
    end
    return slot.list
end

local function find(slot, hash)
    for i, w in ipairs(weapons_of(slot)) do
        if w.hash == hash then
            return i, w
        end
    end
end

local function gun_name(hash)
    for _, slot in ipairs(SLOTS) do
        local _, gun = find(slot, hash % 0x100000000)
        if gun then
            return gun.name
        end
    end
end

-- Weapons that are not offered (any more) are left out.
local function read(payload)
    local used, rest = payload:match("^(%d);(.+)$")
    if not used then
        return nil
    end
    local sets = {}
    for part in rest:gmatch("[^;]+") do
        local set, i = {}, 0
        for hash in part:gmatch("[^|]+") do
            i = i + 1
            local n = tonumber(hash, 16)
            set[i] = n and SLOTS[i] and find(SLOTS[i], n) and n or 0
        end
        sets[#sets + 1] = set
    end
    return #sets == 3 and sets or nil, math.min(3, math.max(1, tonumber(used)))
end

local function write()
    local out = { tostring(L.used) }
    for _, set in ipairs(L.sets) do
        local part = {}
        for i = 1, #SLOTS do
            part[i] = (set[i] or 0) ~= 0 and string.format("%08X", set[i]) or "-"
        end
        out[#out + 1] = table.concat(part, "|")
    end
    return table.concat(out, ";")
end

rfo.on_net("pvp:loadouts", function(payload)
    local sets, used = read(payload or "")
    if not sets then
        sets, used = read(FIRST)
    end
    L.sets, L.used = sets, used
end)

local function lend()
    local picks = {}
    for i = 1, #SLOTS do
        local hash = L.sets[L.used][i] or 0
        if hash ~= 0 then
            picks[#picks + 1] = { hash = hash }
        end
    end
    L.lent = game.set_loadout(picks)
    -- Until then nobody can hurt a player who has just arrived.
    rfo.emit_server("pvp:armed", "")
    if not L.lent and not L.told then
        L.told = true
        T.toast("loadout", "تجهيزة الأسلحة ما تشتغل على نسخة ViceHook عندك", "warn", 5000)
    end
end

local function close()
    L.open = false
    T.page_open = nil
end

_G._rfo_open_loadout = function()
    if L.open or not L.sets then
        return false
    end
    L.open, L.sel, L.group, L.held, L.primed = true, 1, {}, {}, false
    L.before = write()
    T.page_open = "loadout"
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
        if down and not L.prev[k] then
            p[k] = L.primed
            L.held[k] = now + HOLD_MS
        elseif down and L.held[k] and now >= L.held[k] then
            p[k] = true
            L.held[k] = now + REPEAT_MS
        end
        L.prev[k] = down
    end
    L.primed = true
    return p
end

local function pick(hash)
    L.sets[L.used][L.sel] = hash
    L.group[L.sel] = nil
end

-- The next weapon of the slot; "nothing" is one of them.
local function step(by)
    local list = weapons_of(SLOTS[L.sel])
    local at = (find(SLOTS[L.sel], L.sets[L.used][L.sel]) or 0) + by
    at = at % (#list + 1)
    pick(at == 0 and 0 or list[at].hash)
end

-- The group on show: the one that was turned to, else the one of the picked weapon.
local function group_of(slot, i)
    local _, w = find(slot, L.sets[L.used][i])
    return L.group[i] or (w and w.group) or 1
end

-- Where the character and the design page are as well.
local X, Y, W = 0.014, 0.034, 0.274
local ROWS, SLOT_H, GUN_H = 8, 0.041, 0.036
local TABS_H, KIND_H, AREA_H, BUTTONS_H, FOOT_H = 0.056, 0.048, 0.070, 0.058, T.foot_h + 0.0265
local HINTS = {
    { "↑↓", "الخانة" }, { "←→", "السلاح" }, { "Q E", "النوع" }, { "1 2 3", "التجهيزة" }, { "X", "بدون" }, { "Enter", "حفظ" },
    { "Back", "إلغاء" },
}

local function draw_tabs(y)
    local h = 0.036
    local lean = T.lean(h) * 0.5 - 0.0015
    return T.tabs("loadout", X + T.pad + lean, y + 0.010, W - 2 * (T.pad + lean), h, { "تجهيزة 1", "تجهيزة 2", "تجهيزة 3" }, L.used)
end

-- The row under the pointer.
local function lit(y, h)
    if T.over(X, y, W, h) then
        T.slant(X + 0.002, y + 0.002, W - 0.004, h - 0.004, C.inset)
    end
end

-- What kind of weapon goes where, and which one is there.
local function draw_slots(y)
    local set, right, tag_h = L.sets[L.used], X + W - T.pad - 0.002, 0.026
    T.turn("loadout/slots", L.used, L.used, X - 0.004, y, W + 0.008, #SLOTS * SLOT_H)
    local tint = T.rows("loadout/slots", X, y, W, SLOT_H, #SLOTS, L.sel)
    for i, slot in ipairs(SLOTS) do
        local ry, _, gun = y + (i - 1) * SLOT_H, find(slot, set[i])
        if i ~= L.sel then
            lit(ry, SLOT_H)
        end
        local fg, dim = tint(i)
        local kind = tint(i, C.title)
        local tag = right - (T.icon(slot.icon, right - 0.006, ry, SLOT_H, slot.icon_h or 0.0165, kind) > 0 and 0.015 or 0)
        T.tag(slot.name, tag, ry + (SLOT_H - tag_h) * 0.5, tag_h, kind, T.size.small)
        T.label(gun and gun.name or "بدون", X + T.pad + 0.004, ry, SLOT_H, T.size.body, gun and fg or dim, 0)
    end
    T.turned()
    local _, hit = T.touch_rows(X, y, W, SLOT_H, 1, #SLOTS)
    return hit
end

-- The kinds of weapon that fit into the slot. Returns which way to turn to another one.
local function draw_kind(y, slot, group, page, pages)
    T.line(X, y, W)
    local name = GROUP_AR[slot.groups[group]] or slot.groups[group]
    if pages > 1 then
        name = string.format("%s • صفحة %d من %d", name, page, pages)
    end
    if #slot.groups > 1 then
        return T.stepper(X + T.pad, y + 0.009, W - 2 * T.pad, 0.030, name, C.title)
    end
    T.label(name, X + W * 0.5, y + 0.009, 0.030, T.size.small, C.title, 1)
end

-- The bar of the sunset is on the slot; the weapon in it, number `at`, has a quieter one.
local function draw_guns(y, shown, at, first, last, id, depth)
    T.turn("loadout/guns", id, depth, X - 0.004, y, W + 0.008, ROWS * GUN_H)
    T.rows("loadout/guns", X, y, W, GUN_H, last - first + 1)
    if at then
        local bar = T.ease("loadout/gun" .. id, at - first)
        T.slant(X + 0.002, y + bar * GUN_H + 0.002, W - 0.004, GUN_H - 0.004, C.accent_bg)
        T.icon("ok", X + T.pad + 0.012, y + bar * GUN_H, GUN_H, 0.0165, C.title)
    end
    for i = first, last do
        local ry = y + (i - first) * GUN_H
        if i ~= at then
            lit(ry, GUN_H)
        end
        T.label(shown[i].name, X + W - T.pad - 0.002, ry, GUN_H, T.size.body, i == at and C.title or C.text, 2)
    end
    T.turned()
    local _, hit = T.touch_rows(X, y, W, GUN_H, first, last)
    return hit
end

-- Whom to expect out there, as of this moment.
local function draw_area(y, names, area)
    T.section(area, X, y, W, 0.036, "pin", "معك " .. #names)
    local right, color = X + W - T.pad - 0.002, #names > 0 and C.info or C.muted
    right = right - T.icon("people", right - 0.006, y + 0.034, 0.028, 0.0165, color) * 1.7
    local who = #names > 0 and table.concat(names, "، ") or "ما في أحد غيرك في المنطقة الآن"
    T.label(T.fit(who, right - X - T.pad, T.size.small), right, y + 0.034, 0.028, T.size.small, color, 2)
end

local function draw_buttons(y)
    local x, w, h, clicked = X + T.pad, W - 2 * T.pad, 0.038, {}
    T.line(X, y, W)
    -- Side by side, the same gap between the slanted ends all the way down.
    local lean = T.lean(h)
    local step = (w - lean + 0.0035) / 2
    for i, label in ipairs({ "بدون سلاح هنا", "احفظ والعب" }) do
        local bx, bw = x + (i - 1) * step, step + lean - 0.0035
        T.button("loadout/" .. i, bx, y + 0.010, bw, h, label, i == 2 or T.over(bx + lean * 0.5, y + 0.010, bw - lean, h))
        local _, hit = T.touch(bx + lean * 0.5, y + 0.010, bw - lean, h)
        clicked[i] = hit
    end
    return clicked[1], clicked[2]
end

local function page(now)
    T.selector_open = true
    for _, vk in pairs(VK) do
        input.block_key(vk)
    end
    local p = read_keys(now)
    local set, slot = L.sets[L.used], SLOTS[L.sel]
    local group = group_of(slot, L.sel)
    local shown, at = {}, nil
    for _, gun in ipairs(weapons_of(slot)) do
        if gun.group == group then
            shown[#shown + 1] = gun
            at = gun.hash == set[L.sel] and #shown or at
        end
    end
    local first, last, number, pages = T.page(at or 1, #shown, ROWS)
    local names, area = _G._rfo_fighters()

    T.begin("loadout", "left")
    local h = T.head_h + 0.0022 + TABS_H + #SLOTS * SLOT_H + KIND_H + ROWS * GUN_H + (names and AREA_H or 0) + BUTTONS_H + FOOT_H
    local y, bottom = T.frame("loadout", X, Y, W, h, "تجهيزة PvP", "لك أنت بس، وتنحفظ باسمك", C.ok)
    local chosen = draw_tabs(y)
    y = y + TABS_H
    local slot_hit = draw_slots(y)
    y = y + #SLOTS * SLOT_H
    local turned = draw_kind(y, slot, group, number, pages)
    y = y + KIND_H
    local gun_hit = draw_guns(y, shown, at, first, last, L.sel .. "/" .. group .. "/" .. number, L.sel * 100 + group * 10 + number)
    y = y + ROWS * GUN_H
    if names then
        draw_area(y, names, area)
        y = y + AREA_H
    end
    local none, save = draw_buttons(y)
    T.line(X, bottom - FOOT_H, W)
    T.hints(HINTS, X + T.pad + T.lean(T.cut) * 0.5, bottom - FOOT_H + 0.0095, W - 2 * T.pad - T.lean(T.cut) * 0.5, 2)
    T.finish()
    T.use_mouse()

    local wheel = T.wheel()
    chosen = chosen or (p.one and 1) or (p.two and 2) or (p.three and 3) or (p.pad_y and L.used % 3 + 1)
    local turn = (p.e or p.pad_rb) and 1 or (p.q or p.pad_lb) and -1 or turned
    if chosen then
        L.used, L.group = chosen, {}
    elseif p.up or p.num8 or p.pad_up then
        L.sel = (L.sel == 1) and #SLOTS or (L.sel - 1)
    elseif p.down or p.num2 or p.pad_down then
        L.sel = (L.sel % #SLOTS) + 1
    elseif slot_hit then
        L.sel = slot_hit
    elseif gun_hit then
        pick(shown[gun_hit].hash)
    elseif turn then
        L.group[L.sel] = (group - 1 + turn) % #slot.groups + 1
    elseif p.right or p.num6 or p.pad_right or wheel < 0 or p.left or p.num4 or p.pad_left or wheel > 0 then
        local by = (p.right or p.num6 or p.pad_right or wheel < 0) and 1 or -1
        if L.group[L.sel] then
            -- A group was turned to: start at its first or last weapon.
            pick(shown[by > 0 and 1 or #shown].hash)
        else
            step(by)
        end
    elseif p.x or p.pad_x or none then
        pick(0)
    elseif save or p.enter or p.num5 or p.pad_a then
        close()
        local now_is = write()
        if now_is ~= L.before then
            rfo.emit_server("pvp:save_loadouts", now_is)
        end
        lend()
        T.toast("loadout", "تجهيزة " .. L.used .. " معك • تغيّرها من قائمة Esc", "ok", 3600)
    elseif p.back or p.esc or p.pad_b or T.mouse_back() then
        close()
        L.sets, L.used = read(L.before)
        if not L.lent then
            lend()
        end
    end
end

-- Someone else's page, or the way there, is on the screen.
local function busy()
    return T.arrival_open or T.selector_open or T.page_open ~= nil or _G._rfo_char_spawn_done == false
end

rfo.on_tick(function()
    if not game.set_loadout then
        return
    end
    local now, st = rfo.now_ms(), game.state()
    local pvp = _G._rfo_mode == "pvp"
    if not pvp or not rfo.is_connected() then
        if L.open then
            close()
        end
        if L.lent or L.cleared then
            L.lent, L.cleared = false, false
            game.set_loadout()
        end
        L.quiet_since, L.down, L.bag = nil, false, nil
        return
    end
    -- The page may stay open for long. A gun of their own that is lost until then would be missing in the story.
    if not L.cleared then
        L.cleared = true
        game.set_loadout({})
    end
    if not L.asked then
        L.asked = true
        (rfo.ask_until or rfo.emit_server)("pvp:get_loadouts", "", function() return L.sets ~= nil end)
    end
    if not st.valid or not L.sets then
        return
    end
    if L.open then
        if st.dead or st.downed then
            close()
            L.sets, L.used = read(L.before)
        else
            page(now)
        end
    elseif not L.lent and not L.told then
        if busy() then
            L.quiet_since = nil
        else
            L.quiet_since = L.quiet_since or now
            if now - L.quiet_since >= QUIET_MS then
                if L.offered then
                    lend()
                else
                    L.offered = true
                    _G._rfo_open_loadout()
                end
            end
        end
    end

    -- Back on their feet: full rounds again.
    local down = st.dead or st.downed or false
    if L.down and not down and L.lent then
        lend()
    end
    L.down = down

    if L.lent and game.loadout_refused and now >= L.refused_ms then
        L.refused_ms = now + 500
        for _, hash in ipairs(game.loadout_refused()) do
            local name = gun_name(hash)
            if name then
                T.toast("loadout_no", "اللعبة ما عطتك " .. name .. "، اختر غيره", "warn", 5000)
            end
        end
    end

    -- Bridges before 0.3.0 have no bag.
    local bag = L.lent and game.loadout_bag and game.loadout_bag()
    if bag and bag ~= L.bag then
        local first = L.bag == nil
        local how = first and " • " .. T.key_name("swap_gun") .. " تبدّله باللي بيدك" or ""
        T.toast("loadout_bag", "في الشنطة: " .. (gun_name(bag) or "سلاح ثالث") .. how, "accent", first and 7000 or 2200, nil, "bag")
        L.bag = bag
    end
    local press = bag and not (busy() or L.open or T.typing or T.admin_open or T.pause_open) and input.is_focused()
        and input.is_key_down(T.key("swap_gun"))
    if press and not L.swapping then
        game.swap_weapon()
    end
    L.swapping = press

    -- Only while aiming: otherwise the key does what it does in the game. Bridges before 0.3.0 cannot dodge.
    local ready = game.dodge and st.aiming and not (st.in_vehicle or down or busy() or L.open or T.typing or T.admin_open or T.pause_open)
        and input.is_focused()
    local key = T.key("dodge")
    local held = input.is_key_down(key)
    -- Once kept from the game it stays so until it is up: the game would take the end of aiming for a new press.
    L.dodge_kept = held and (ready or L.dodge_kept) or false
    if ready or L.dodge_kept then
        input.block_key(key)
    end
    if ready and held and not L.dodge_held and now >= (L.dodge_ms or 0) and game.dodge() then
        L.dodge_ms = now + DODGE_MS
    end
    L.dodge_held = held
end)

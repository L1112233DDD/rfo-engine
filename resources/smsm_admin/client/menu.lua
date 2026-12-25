-- resources/smsm_admin/client/menu.lua
-- CLIENT-SIDE ONLY: the admin menu in five tabs (player, spawn, money, weapons, vehicles), and what an admin's doings
-- change for any player: money that arrives, being brought to someone.
assert(rfo.side == "client", "smsm_admin/client/menu.lua must run on client")

local VK_UP     = 0x26
local VK_DOWN   = 0x28
local VK_LEFT   = 0x25
local VK_RIGHT  = 0x27
local VK_RETURN = 0x0D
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

local NAV_KEYS = {
    VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_BACK, VK_PGUP, VK_PGDN,
    VK_NUM8, VK_NUM2, VK_NUM4, VK_NUM6, VK_NUM5, VK_NUM0,
    VK_PAD_A, VK_PAD_B, VK_PAD_UP, VK_PAD_DOWN, VK_PAD_LEFT, VK_PAD_RIGHT
}
local ALL_KEYS = {
    VK_ESCAPE,
    VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_BACK, VK_PGUP, VK_PGDN,
    VK_NUM8, VK_NUM2, VK_NUM4, VK_NUM6, VK_NUM5, VK_NUM0,
    VK_PAD_A, VK_PAD_B, VK_PAD_UP, VK_PAD_DOWN, VK_PAD_LEFT, VK_PAD_RIGHT
}

local T = rfo_ui
local C = T.c
T.bind("admin", "قائمة الإدارة", 0x77) -- F8

local X, Y, W = 0.014, 0.110, 0.300
local PER_PAGE, ROW_H = 11, 0.040
local TABS_H, TITLE_H, CARD_H = 0.048, 0.034, 0.072
-- For so long after people came or left, only the row that was lit before can be run.
local MOVED_MS = 700
local CLOSED = "المركبات مقفلة في PvP"

local SAFE_SPAWNS = {
    { name = "منزل جيسون",             area = "كي لينتو",     x = -2339.1, y = -5535.5, z = 3.2 },
    { name = "شاطئ أوشن بيتش",         area = "فايس سيتي",    x =  1941.1, y =  1154.6, z = 5.0 },
    { name = "موتيل صن لايت",          area = "أوشن بيتش",     x =  1914.6, y =   414.8, z = 7.0 },
    { name = "فندق إكس وسط المدينة",   area = "فايس سيتي",    x = -1778.3, y =  -513.0, z = 4.0 },
    { name = "فندق جراند ماجستيك",     area = "تيكويستا",     x = -1077.5, y = -1303.6, z = 3.8 },
    { name = "موتيل بيج داي",          area = "أمبروزيا",     x = -2787.8, y =  4520.2, z = 23.8 },
    { name = "موتيل إيزي إن",          area = "بورت جيلهورن", x = -6105.7, y =  4371.8, z = 16.3 },
    { name = "موتيل بلازا آيلاند",     area = "واتسون باي",   x = -5141.3, y = -3120.5, z = 3.8 },
}

local SAFE_LOADOUT = {
    { name = "مسدس Klose K17",    hash = 0x5875B5DC },
    { name = "رشاش Vom Feuer VF5", hash = 0x9B877501 },
    { name = "بندقية Duke 556",    hash = 0x298D4E30 },
    { name = "سكين قتالي",         hash = 0x4969611C },
}

local MONEY_PRESETS = {
    { label = "كاش لنفسي",                  scope = "self", kind = "cash", amount = 2500 },
    { label = "كاش لنفسي (تعبئة المحفظة)",  scope = "self", kind = "cash", amount = 20000 },
    { label = "بنك لنفسي",                  scope = "self", kind = "bank", amount = 25000 },
    { label = "بنك لنفسي",                  scope = "self", kind = "bank", amount = 250000 },
    { label = "بنك لنفسي",                  scope = "self", kind = "bank", amount = 1000000 },
    { label = "كاش لجميع اللاعبين",         scope = "all",  kind = "cash", amount = 5000 },
    { label = "بنك لجميع اللاعبين",         scope = "all",  kind = "bank", amount = 50000 },
}

local WEAPON_CAT_AR = {
    ["Pistols"]              = "المسدسات",
    ["Revolvers"]            = "مسدسات ريفولفر",
    ["SMGs"]                 = "الرشاشات الخفيفة",
    ["Assault Rifles"]       = "البنادق الهجومية",
    ["Rifles"]               = "البنادق التكتيكية",
    ["Shotguns"]             = "بنادق الصيد (شوتجن)",
    ["Sniper Rifles"]        = "بنادق القنص",
    ["Machine Guns"]         = "الرشاشات الثقيلة",
    ["Launchers"]            = "قاذفات الصواريخ",
    ["Throwables"]           = "القنابل والمقذوفات",
    ["Knives & Blades"]      = "السكاكين والنصال",
    ["Bats, Clubs & Tools"]  = "العصي والأدوات اليدوية",
    ["Special Guns"]         = "أسلحة خاصة",
    ["Gadgets"]              = "معدات وتجهيزات",
    ["Sports & Toys"]        = "أدوات رياضية وترفيهية",
    ["Story & NPC Versions"] = "نسخ القصة والشخصيات",
    ["Hidden & Unused"]      = "أسلحة إضافية ومخفية",
}

local VEHICLE_CAT_AR = {
    ["Super"]                  = "سيارات خارقة (سوبر)",
    ["Sports"]                 = "سيارات رياضية",
    ["Sports Classics"]        = "رياضية كلاسيكية",
    ["Muscle"]                 = "سيارات عضلات (مصل)",
    ["Coupes & Sedans"]        = "كوبيه وسيدان",
    ["SUVs & Pickups"]         = "دفع رباعي وبيك أب",
    ["Off-Road"]               = "طرق وعرة (أوف رود)",
    ["Motorcycles & Bicycles"] = "دراجات نارية وهوائية",
    ["Vans & Buses"]           = "فانات وحافلات",
    ["Police & Service"]       = "شرطة وخدمات عامة",
    ["Emergency & Military"]   = "طوارئ وآليات عسكرية",
    ["Helicopters"]            = "مروحيات (هليكوبتر)",
    ["Planes"]                 = "طائرات",
    ["Boats"]                  = "قوارب وبحرية",
    ["Industrial & Utility"]   = "شاحنات ومعدات صناعية",
    ["Trailers & Trains"]      = "مقطورات وقطارات",
    ["Special Versions"]       = "نسخ وإصدارات خاصة",
}

local ROLE_AR = {
    ["admin"]     = "مشرف",
    ["moderator"] = "مراقب",
    ["vip"]       = "VIP",
    ["player"]    = "لاعب",
}

local state = {
    open = false,
    tab = 1,
    sub = {}, -- the category that is open in a tab
    at = {}, -- the key of the lit row of every page
    lit = nil, -- the lit row and the players, as they were drawn last
    people = nil,
    moved_until = 0,
    sure = nil,
    prev_down = {},
    hold_frames = 0,
    god_mode = false,
    auto_respawn = false,
    warp_vehicle = true,
    last_respawn_ms = 0,
    virtual_bank = 0,
    catalog = nil,
}

local ACCESS_ANSWER_MS = 5000

local function say(msg, kind, icon)
    T.toast("admin", msg, kind or "accent", 3000, nil, icon)
end

local function dollars(n)
    local s, more = string.format("%d", math.floor(n + 0.5)), 1
    while more > 0 do
        s, more = s:gsub("^(-?%d+)(%d%d%d)", "%1,%2")
    end
    return "$" .. s
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

local function is_admin()
    return rfo.get_role() == "admin"
end

local function no_admin()
    state.open = false
    if state.god_mode then
        state.god_mode = false
        game.set_invincible(false)
    end
end

-- Works for ALL players (so non-admins can be brought by an admin & receive admin Cash/Bank grants!)
rfo.on_net("smsm:toast", function(msg)
    say(msg)
end)

rfo.on_net("smsm:brought_by_admin", function(payload)
    local p = split_pipe(payload)
    local tx = tonumber(p[1])
    local ty = tonumber(p[2])
    local tz = tonumber(p[3])
    local aname = p[4] or "المشرف"
    if tx and ty and tz then
        game.teleport(tx, ty, tz)
        say("قام المشرف " .. aname .. " بجلبك إلى موقعه", "accent", "pin")
    end
end)

rfo.on_net("smsm:receive_money", function(payload)
    local p = split_pipe(payload)
    local kind = p[1] or "cash"
    local amt = math.floor(tonumber(p[2]) or 0)
    local aname = p[3] or "المشرف"
    if amt <= 0 then return end

    if kind == "cash" then
        local ok = money and money.add_cash and money.add_cash(amt)
        if ok then
            _G._rfo_expected_cash_grant = (_G._rfo_expected_cash_grant or 0) + amt
            say(string.format("تمت إضافة %s كاش (بواسطة %s)", dollars(amt), aname), "ok", "card")
        else
            say("وصلت محفظة الكاش للحد الأقصى ($20,000) • استخدم البنك للمبالغ الكبيرة", "warn")
        end
    else
        local ok_b = money and money.add_bank and money.add_bank(amt)
        if ok_b then
            _G._rfo_expected_bank_grant = (_G._rfo_expected_bank_grant or 0) + amt
            say(string.format("تم إيداع %s في حساب البنك BuckMe (بواسطة %s)", dollars(amt), aname), "ok", "bank")
        else
            state.virtual_bank = state.virtual_bank + amt
            say(string.format("تم حفظ %s في رصيدك البنكي بالسيرفر (تطبيق BuckMe يفتح بالفصل الأول)", dollars(amt)), "ok", "bank")
        end
    end
end)

rfo.on_net("rfo:role_changed", function(new_role)
    if new_role ~= "admin" then
        no_admin()
    else
        say("تم منحك صلاحية المشرف — اضغط " .. T.key_name("admin") .. " لفتح قائمة SMSM", "ok", "shield")
    end
end)

rfo.on_net("smsm:access_result", function(res)
    state.asked_ms = nil
    if res == "allow:toggle" then
        state.open = not state.open
    elseif string.sub(res, 1, 5) == "deny:" then
        local role = string.sub(res, 6)
        no_admin()
        say("قائمة SMSM مخصصة للمشرفين فقط (رتبتك الحالية: " .. (ROLE_AR[role] or role) .. ")", "danger", "lock")
    end
end)

-- For the pause menu's own row.
_G._rfo_open_admin = function()
    state.asked_ms = rfo.now_ms()
    rfo.emit_server("smsm:check_access", "toggle")
end

local function poll_keys()
    local pressed = {}
    if not input.is_focused() then
        return pressed
    end

    ALL_KEYS[#NAV_KEYS + 2] = T.key("admin")
    for _, vk in ipairs(ALL_KEYS) do
        local down = input.is_key_down(vk)
        if down and not state.prev_down[vk] then
            pressed[vk] = true
        end
        state.prev_down[vk] = down
    end

    local hold_up = state.prev_down[VK_UP] or state.prev_down[VK_NUM8] or state.prev_down[VK_PAD_UP]
    local hold_dn = state.prev_down[VK_DOWN] or state.prev_down[VK_NUM2] or state.prev_down[VK_PAD_DOWN]
    local up_down = hold_up or hold_dn
    if up_down and not (pressed[VK_UP] or pressed[VK_NUM8] or pressed[VK_PAD_UP] or pressed[VK_DOWN] or pressed[VK_NUM2] or pressed[VK_PAD_DOWN]) then
        state.hold_frames = state.hold_frames + 1
        if state.hold_frames > 14 and (state.hold_frames % 3 == 0) then
            if hold_up then pressed[VK_UP] = true end
            if hold_dn then pressed[VK_DOWN] = true end
        end
    elseif not up_down then
        state.hold_frames = 0
    end

    return pressed
end

local function audit(desc)
    rfo.emit_server("smsm:audit", desc)
end

-- What the rows say ---------------------------------------------------------------------------------------------------

local function health_of(someone)
    local health = someone.health or 0
    return string.format("%.0f%%", health), health > 70 and C.ok or health > 40 and C.warn or C.danger
end

local function in_map(p)
    return math.abs(p.x) >= 1.0 or math.abs(p.y) >= 1.0
end

local function how_far(p, st)
    local d = math.sqrt((p.x - st.x) ^ 2 + (p.y - st.y) ^ 2 + (p.z - st.z) ^ 2)
    return d < 1000 and string.format("%.0f م", d) or string.format("%.1f كم", d / 1000)
end

local function stars(st)
    local n = st.wanted_level or 0
    return n == 0 and "" or n == 1 and "نجمة" or n == 2 and "نجمتين" or n .. " نجوم"
end

-- The switch of the whole server. Until the server's table is here, only what the bridge was told is known, and that is
-- on in one's own PvP too.
local function server_pvp()
    if T.count_mode("story") + T.count_mode("pvp") > 0 then
        return T.live("*", "pvp") == "1"
    end
    return (game.is_pvp and game.is_pvp()) or _G._rfo_pvp_enabled == true
end

local function balance()
    local cash = (money and money.get_cash and money.get_cash()) or -1
    local bank = (money and money.get_bank and money.get_bank()) or -1
    if bank < 0 then
        bank = state.virtual_bank
    end
    return string.format("الكاش: %s  •  البنك: %s", cash >= 0 and dollars(T.ease("admin/cash", cash)) or "--",
        dollars(T.ease("admin/bank", bank)))
end

-- The rows ------------------------------------------------------------------------------------------------------------
-- A tab gives its rows, made anew in every frame, and the title above them (with `true` when it is a warning). A row:
--   key    what it is known by, so that the light stays on it when others come and go
--   label  with `who`, the player it is about, and a `tag` beside the name
--   note   at the left end in the colour `tone`, after the icon `mark`, and a car when they are `driving`; or a switch
--          when there is an `on`
--   verb   what Enter does; `off`: why it does nothing

local function flip(name, what, audited)
    state[name] = not state[name]
    say(what .. ": " .. (state[name] and "مفعل" or "معطل"), state[name] and "ok" or "info")
    if audited then
        audit(audited .. " -> " .. tostring(state[name]))
    end
end

local function player_rows(st)
    local health, tone = health_of(st)
    return {
        { key = "heal", label = "استعادة الصحة وتنظيف الجروح", icon = "heart", note = health, tone = tone, run = function()
            game.heal()
            say("تمت استعادة الصحة بالكامل وتنظيف الجروح", "ok", "heart")
            audit("Full Heal")
        end },
        { key = "fix", label = "إصلاح الشخصية وفك التعليق", icon = "refresh", run = function()
            rfo.emit_server("events:admin_revive", "")
            game.unstuck_revive()
            say("تم إصلاح الشخصية وفك التعليق", "ok")
            audit("Fix & Unstuck Character")
        end },
        { key = "god", label = "وضع الخلود (عدم الموت)", icon = "shield", on = state.god_mode, run = function()
            flip("god_mode", "وضع الخلود", "God Mode")
            game.set_invincible(state.god_mode)
        end },
        { key = "pvp", label = "وضع القتال بين اللاعبين (PvP)", icon = "target", on = server_pvp(), run = function()
            rfo.emit_server("pvp:toggle", "")
            audit("Toggle Server PvP Mode")
        end },
        { key = "char", label = "تغيير الشخصية", icon = "swap_person", note = T.key_name("character"), run = function()
            state.open = false
            if _G._rfo_open_char_selector then
                _G._rfo_open_char_selector()
            end
        end },
        { key = "auto", label = "إنعاش تلقائي فوري عند الموت", icon = "pulse", on = state.auto_respawn, run = function()
            flip("auto_respawn", "الإنعاش الفوري التلقائي", "Auto-Respawn")
        end },
        { key = "wanted", label = "إزالة نجوم مطاردة الشرطة", icon = "star", note = stars(st), tone = C.warn, run = function()
            game.clear_wanted()
            say("تمت إزالة نجوم مطاردة الشرطة", "ok", "star")
            audit("Clear Wanted")
        end },
        { key = "warp", label = "الركوب تلقائياً داخل المركبة", icon = "car", on = state.warp_vehicle, run = function()
            flip("warp_vehicle", "الركوب التلقائي في المركبة")
        end },
        { key = "party", label = "مزامنة مهمة القصة وسحب الفريق لموقعي", icon = "flag", run = function()
            rfo.emit_server("coop:claim_or_sync_party", "")
            audit("Co-op Claim Leader & Sync Party Mission")
        end },
    }, "حالة اللاعب و PvP والشخصية"
end

-- Two rows for every player: beside the name the first tells what they are doing, the second who they play.
local function add_people(list, peers, first, second)
    for _, p in ipairs(peers) do
        local a, b = first(p), second(p)
        a.who, a.tag, a.tag_color = p, T.doing(p.id)
        b.who, b.tag, b.tag_color = p, T.live(p.id, "char"), C.info
        list[#list + 1] = a
        list[#list + 1] = b
    end
end

local function nearest_spawn(st)
    local best, best_d2 = SAFE_SPAWNS[1], math.huge
    for _, sp in ipairs(SAFE_SPAWNS) do
        local d2 = (st.x - sp.x) ^ 2 + (st.y - sp.y) ^ 2
        if d2 < best_d2 then
            best, best_d2 = sp, d2
        end
    end
    return best
end

-- Goes there. In PvP the server sends the area along first: at the edge of the old one the bridge would stop them.
local function go_to(x, y, z)
    rfo.emit_server("events:admin_revive", "")
    if _G._rfo_mode == "pvp" then
        rfo.emit_server("smsm:go", string.format("%.2f|%.2f|%.2f", x, y, z))
    else
        game.teleport(x, y, z)
    end
end

rfo.on_net("smsm:go", function(payload)
    local x, y, z = (payload or ""):match("^([^|]+)|([^|]+)|([^|]+)$")
    x, y, z = tonumber(x), tonumber(y), tonumber(z)
    if x and y and z then
        game.teleport(x, y, z)
    end
end)

local function go_row(p, st)
    return { key = "go/" .. p.id, label = "انتقال إلى", icon = "walk", note = in_map(p) and how_far(p, st) or "خارج الماب", run = function()
        if not in_map(p) then
            say("اللاعب " .. p.name .. " لم يدخل الخريطة بعد", "warn")
            return
        end
        go_to(p.x + 1.8, p.y + 1.8, p.z + 0.5)
        say("تم الانتقال إلى اللاعب: " .. p.name, "ok", "walk")
        audit("Teleport to Player -> " .. p.name)
    end }
end

local function bring_row(p, st)
    local health, tone = health_of(p)
    return { key = "bring/" .. p.id, label = "جلب إليك", icon = "person", note = health, tone = tone, driving = p.in_vehicle, run = function()
        rfo.emit_server("smsm:bring_player", string.format("%s|%.2f|%.2f|%.2f", p.id, st.x, st.y, st.z))
        audit("Bring Player -> " .. p.name)
    end }
end

local function spawn_rows(st, peers)
    local best = nearest_spawn(st)
    local list = {
        { key = "here", label = "رسبون وإنعاش فوري في مكانك", icon = "home", run = function()
            rfo.emit_server("events:admin_revive", "")
            game.unstuck_revive(st.x, st.y, st.z + 1.0)
            say("تم الإنعاش والرسبون في موقعك الحالي", "ok", "home")
            audit("Respawn Here")
        end },
        { key = "safe", label = "رسبون في أقرب نقطة آمنة", icon = "pin", note = best.name, run = function()
            go_to(best.x, best.y, best.z)
            say("تم الرسبون في أقرب نقطة آمنة: " .. best.name, "ok", "pin")
            audit("Safe Respawn Nearest -> " .. best.name)
        end },
    }
    add_people(list, peers, function(p) return go_row(p, st) end, function(p) return bring_row(p, st) end)
    for i, sp in ipairs(SAFE_SPAWNS) do
        list[#list + 1] = { key = "place/" .. i, label = sp.name, icon = "pin", note = sp.area, run = function()
            go_to(sp.x, sp.y, sp.z)
            say("تم الانتقال إلى: " .. sp.name, "ok", "pin")
            audit("Teleport -> " .. sp.name)
        end }
    end
    return list, "الرسبون والانتقال وجلب اللاعبين"
end

local function grant_row(key, label, scope, kind, amount)
    return { key = key, label = label, icon = scope == "all" and "people" or kind == "bank" and "bank" or "card",
        note = "+" .. dollars(amount), tone = C.ok, run = function()
        rfo.emit_server("smsm:grant_money", string.format("%s|%s|%d", scope, kind, amount))
    end }
end

local function money_rows(_, peers)
    local list = {}
    for i, pr in ipairs(MONEY_PRESETS) do
        list[i] = grant_row("preset/" .. i, pr.label, pr.scope, pr.kind, pr.amount)
    end
    add_people(list, peers, function(p) return grant_row("cash/" .. p.id, "كاش إلى", p.id, "cash", 5000) end,
        function(p) return grant_row("bank/" .. p.id, "بنك إلى", p.id, "bank", 50000) end)
    return list, balance()
end

local function catalog()
    state.catalog = state.catalog or game.catalog()
    return state.catalog
end

local function page_id()
    return state.tab .. "/" .. (state.sub[state.tab] or 0)
end

local function category_rows(list, cats, names, off)
    for i, cat in ipairs(cats) do
        list[#list + 1] = { key = i, label = names[cat.name] or cat.name, icon = "layers", mark = off and "lock" or "left",
            note = tostring(#cat.items), verb = "فتح", off = off, run = function()
            state.sub[state.tab] = i
            state.at[page_id()] = nil
        end }
    end
    return list
end

local made = {} -- the rows of a category, by the category: they never change, but they may be closed

local function item_rows(cat, verb, run, off)
    local list = made[cat]
    if not list then
        list = {}
        for i, item in ipairs(cat.items) do
            list[i] = { key = i, label = item.name, verb = verb, run = function() run(item) end }
        end
        made[cat] = list
    end
    for _, row in ipairs(list) do
        row.off, row.mark = off, off and "lock"
    end
    return list
end

local function give_weapon(w)
    game.give_weapon(w.hash)
    say("تم إعطاء السلاح: " .. w.name, "ok")
    audit("Give Weapon -> " .. w.name)
end

local function weapon_rows()
    local cats = catalog().weapon_cats
    local cat = cats[state.sub[4]]
    if cat then
        return item_rows(cat, "إعطاء", give_weapon), "الأسلحة  •  " .. (WEAPON_CAT_AR[cat.name] or cat.name)
    end
    local loadout = { key = "loadout", label = "حزمة العتاد التكتيكي (4 أسلحة آمنة)", icon = "target", verb = "إعطاء", run = function()
        for _, w in ipairs(SAFE_LOADOUT) do
            game.give_weapon(w.hash)
        end
        say("تم إعطاء حزمة العتاد التكتيكي (4 أسلحة آمنة)", "ok", "target")
        audit("Give Tactical Safe Loadout (4)")
    end }
    return category_rows({ loadout }, cats, WEAPON_CAT_AR), "تصنيفات الأسلحة"
end

local function spawn_vehicle(v)
    if game.spawn_vehicle(v.hash, state.warp_vehicle) then
        say("تمت رسبنة المركبة: " .. v.name, "ok", "car")
    else
        say("تعذرت رسبنة المركبة: " .. v.name, "danger")
    end
    audit("Spawn Vehicle -> " .. v.name)
end

local function vehicle_rows()
    local cats = catalog().vehicle_cats
    local cat, off = cats[state.sub[5]], _G._rfo_mode == "pvp" and CLOSED or nil
    local list = cat and item_rows(cat, "رسبنة", spawn_vehicle, off) or category_rows({}, cats, VEHICLE_CAT_AR, off)
    return list, off or cat and "المركبات  •  " .. (VEHICLE_CAT_AR[cat.name] or cat.name) or "تصنيفات المركبات", off ~= nil
end

local TABS = {
    { name = "اللاعب", rows = player_rows },
    { name = "الرسبون", rows = spawn_rows, people = true },
    { name = "الأموال", rows = money_rows, people = true },
    { name = "الأسلحة", rows = weapon_rows },
    { name = "المركبات", rows = vehicle_rows },
}
local TAB_NAMES = {}
for i, tab in ipairs(TABS) do
    TAB_NAMES[i] = tab.name
end

-- Which row is lit ----------------------------------------------------------------------------------------------------

-- The bridge has no order of its own for them.
local function by_name(peers)
    local list = table.move(peers, 1, #peers, 1, {})
    table.sort(list, function(a, b)
        local x, y = a.name:lower(), b.name:lower()
        return x < y or (x == y and a.id < b.id)
    end)
    return list
end

-- Whether others are here than in the last frame.
local function people_moved(peers)
    local before = state.people or peers
    state.people = peers
    local moved = #before ~= #peers
    for i, p in ipairs(peers) do
        moved = moved or before[i].id ~= p.id
    end
    return moved
end

-- The rows of the open page and the one that is lit. It stays the same one while people come and go; when the player it
-- was about has left, the light goes back to the top and nothing is run by a key already on its way.
local function look(st, peers, now)
    local tab, id = TABS[state.tab], page_id()
    local list, title, warning = tab.rows(st, peers)
    local sel
    for i, row in ipairs(list) do
        if row.key == state.at[id] then
            sel = i
        end
    end
    if people_moved(peers) and tab.people then
        state.moved_until, state.sure = now + MOVED_MS, sel and state.at[id]
        local lit = state.lit
        if not sel and lit and lit.who and lit.key == state.at[id] and rfo.is_connected() then
            say(lit.who.name .. " طلع من السيرفر", "warn", "person")
        end
    end
    sel = sel or 1
    state.at[id] = list[sel] and list[sel].key
    return list, sel, title, warning
end

local function run(row, now)
    if not row or (now < state.moved_until and row.key ~= state.sure) then
        return
    end
    if row.off then
        say(row.off, "warn", "lock")
    else
        row.run()
    end
end

local function open_tab(tab)
    state.tab = tab
    state.moved_until = 0
end

local function steer(pressed, st, peers, now)
    local tab = state.tab
    local act_up   = pressed[VK_UP] or pressed[VK_NUM8] or pressed[VK_PAD_UP]
    local act_down = pressed[VK_DOWN] or pressed[VK_NUM2] or pressed[VK_PAD_DOWN]

    if pressed[VK_BACK] or pressed[VK_NUM0] or pressed[VK_PAD_B] or pressed[VK_ESCAPE] or T.mouse_back() then
        state.open = state.sub[tab] ~= nil
        state.sub[tab] = nil
    elseif pressed[VK_LEFT] or pressed[VK_NUM4] or pressed[VK_PAD_LEFT] then
        open_tab(tab % #TABS + 1)
    elseif pressed[VK_RIGHT] or pressed[VK_NUM6] or pressed[VK_PAD_RIGHT] then
        open_tab((tab - 2) % #TABS + 1)
    elseif next(pressed) then
        local list, sel = look(st, peers, now)
        local total, from = #list, sel
        if total == 0 then
            return
        end
        if act_up then
            sel = (sel == 1) and total or (sel - 1)
        elseif act_down then
            sel = (sel % total) + 1
        elseif pressed[VK_PGUP] then
            sel = math.max(1, sel - PER_PAGE)
        elseif pressed[VK_PGDN] then
            sel = math.min(total, sel + PER_PAGE)
        end
        if sel ~= from then
            state.at[page_id()] = list[sel].key
            state.sure = state.sure and list[sel].key
        end
        if pressed[VK_RETURN] or pressed[VK_NUM5] or pressed[VK_PAD_A] then
            run(list[sel], now)
        end
    end
end

-- The picture ---------------------------------------------------------------------------------------------------------

local LEFT, RIGHT = X + T.pad + 0.004, X + W - T.pad - 0.002
local TAG_H = 0.021

local function turn(name, page, depth, y, h)
    T.turn(name, page, depth, X - 0.004, y, W + 0.008, h)
end

-- What stands at the left end of a row. Returns where the room for its label begins.
local function draw_note(row, i, y, tint)
    if row.on ~= nil then
        return LEFT + T.switch("admin/" .. row.key, LEFT, y, ROW_H, row.on) + 0.008
    end
    local x, faint = LEFT, tint(i, C.muted)
    if row.mark and T.icon(row.mark, x + 0.005, y, ROW_H, 0.0150, faint) > 0 then
        x = x + 0.014
    end
    if row.note and row.note ~= "" then
        local font = not row.note:find("[\216-\219]") and T.font.number or nil
        T.label(row.note, x, y, ROW_H, T.size.small, row.tone and (tint(i, row.tone)) or faint, 0, font)
        x = x + T.width(row.note, T.size.small, font)
    end
    if row.driving and T.icon("car", LEFT + 0.031, y, ROW_H, 0.0165, faint) > 0 then
        x = LEFT + 0.037
    end
    return x + 0.008
end

-- A player's name and beside it a tag; where there is no room for both, the name keeps most of it.
local function draw_name(name, right, y, h, room, color, tag, tag_color)
    local tag_w = 0
    if tag then
        local ends = 2 * T.lean(TAG_H) + 0.012
        tag = T.fit(tag, math.max(0.050, room - T.width(name, T.size.body) - ends), T.size.tiny)
        tag_w = T.width(tag, T.size.tiny) + ends
    end
    name = T.fit(name, room - tag_w, T.size.body)
    T.label(name, right, y, h, T.size.body, color, 2)
    if tag then
        T.tag(tag, right - T.width(name, T.size.body) - 0.006, y + (h - TAG_H) * 0.5, TAG_H, tag_color)
    end
end

local function draw_row(row, i, y, tint)
    local fg, dim = tint(i)
    local right = RIGHT
    if row.icon and T.icon(row.icon, right - 0.006, y, ROW_H, 0.0185, fg) > 0 then
        right = right - 0.020
    end
    local room = right - draw_note(row, i, y, tint)
    if row.who then
        T.label(row.label, right, y, ROW_H, T.size.small, dim, 2)
        local taken = T.width(row.label, T.size.small) + 0.005
        draw_name(row.who.name, right - taken, y, ROW_H, room - taken, fg, row.tag, row.tag and (tint(i, row.tag_color)))
    else
        T.label(T.fit(row.label, room, T.size.body), right, y, ROW_H, T.size.body, fg, 2)
    end
end

local function draw_rows(id, list, sel, first, last, y)
    local at, count = sel - first + 1, last - first + 1
    local tint
    if list[sel].off then
        T.rows(id, X, y, W, ROW_H, count)
        T.slant(X - 0.003, y + (T.ease(id .. "/bar", at) - 1) * ROW_H + 0.0015, W + 0.006, ROW_H - 0.003, C.line)
        tint = function(i, color)
            return T.faint(color or C.text, i == at and 0.85 or 0.45)
        end
    else
        tint = T.rows(id, X, y, W, ROW_H, count, at)
    end
    for i = first, last do
        draw_row(list[i], i - first + 1, y + (i - first) * ROW_H, tint)
    end
end

-- Under the rows: the player the lit row is about, or else this one.
local function draw_card(who, st, y)
    T.line(X, y, W)
    local one, two = y + 0.005, y + 0.037
    local corner, end_note, end_color, tag, color
    if who then
        corner = (who.ping_ms or 0) > 0 and who.ping_ms .. " ms" or "..."
        end_note, end_color = in_map(who) and how_far(who, st) or "خارج الماب", C.muted
        tag, color = T.doing(who.id)
    else
        corner = string.format("X:%.0f  Y:%.0f  Z:%.0f", st.x, st.y, st.z)
        end_note, end_color = stars(st), C.warn
        local pvp = game.is_pvp and game.is_pvp()
        tag, color = pvp and "PvP مفعل" or "PvP معطل", pvp and C.danger or C.muted
    end

    local right = RIGHT
    if T.icon("person", right - 0.006, one, 0.030, 0.0185, C.title) > 0 then
        right = right - 0.020
    end
    T.label(corner, LEFT, one, 0.030, T.size.tiny, C.muted, 0, T.font.number)
    local room = right - LEFT - T.width(corner, T.size.tiny, T.font.number) - 0.008
    draw_name(who and who.name or "أنت", right, one, 0.030, room, C.text, tag, color)

    local someone = who or st
    local health, tone = health_of(someone)
    T.meter(RIGHT - 0.100, two + 0.0085, 0.100, 0.0090, T.ease("admin/health", (someone.health or 0) / 100), tone)
    T.label(health, RIGHT - 0.107, two, 0.026, T.size.small, tone, 2, T.font.number)
    local x = RIGHT - 0.142
    if T.icon(someone.in_vehicle and "car" or "walk", x - 0.005, two, 0.026, 0.0160, C.muted) > 0 then
        x = x - 0.014
    end
    T.label(someone.in_vehicle and "مركبة" or "راجل", x, two, 0.026, T.size.small, C.muted, 2)
    T.label(end_note, LEFT, two, 0.026, T.size.small, end_color, 0)
end

local function headline(peers)
    if not rfo.is_connected() then
        return "غير متصل بالسيرفر", C.danger
    end
    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    return string.format("اللاعبون: %d", #peers + 1) .. (ping > 0 and string.format("  •  البنق: %d ms", ping) or ""), C.ok
end

-- Returns the row under the moving pointer, the row clicked and the tab clicked.
local function draw(st, peers, list, sel, title, warning)
    local first, last, page, pages = T.page(sel, #list, PER_PAGE)
    local row, id = list[sel], page_id()
    local depth = state.tab * 100 + (state.sub[state.tab] and 50 or 0)
    local list_h = math.max(1, math.min(#list, PER_PAGE)) * ROW_H

    T.begin("admin", "left")
    local y, bottom = T.frame("admin", X, Y, W, T.head_h + TABS_H + TITLE_H + list_h + CARD_H + T.foot_h, "قائمة الإدارة", headline(peers))
    local tab = T.tabs("admin", X + T.pad, y + 0.007, W - 2 * T.pad, 0.034, TAB_NAMES, state.tab)

    y = y + TABS_H
    local note = pages > 1 and string.format("صفحة %d من %d", page, pages) or nil
    turn("admin/title", id, depth, y, TITLE_H)
    local room = RIGHT - LEFT - (note and T.width(note, T.size.small) + 0.010 or 0)
    T.section(warning and "" or T.fit(title, room, T.size.small), X, y, W, TITLE_H, nil, note)
    if warning then
        T.tag(title, RIGHT, y + 0.006, TITLE_H - 0.012, C.danger, T.size.small)
    end
    T.turned()

    y = y + TITLE_H
    local card = bottom - T.foot_h - CARD_H
    turn("admin/rows", id .. "/" .. page, depth + page, y, card - y)
    if row then
        draw_rows("admin/rows/" .. id .. "/" .. page, list, sel, first, last, y)
    else
        T.label("ما في شي هنا", X + W * 0.5, y, ROW_H, T.size.small, C.muted, 1)
    end
    T.turned()
    draw_card(row and row.who, st, card)

    local hints = { { "Enter", row and (row.off and "مقفل" or row.verb) or "تنفيذ" }, { "Back", state.sub[state.tab] and "رجوع" or "إغلاق" }, { "←→", "الأقسام" } }
    if pages > 1 then
        hints[#hints + 1] = { "PgUp/Dn", "صفحة" }
    end
    hints[#hints + 1] = { "↑↓", "تنقل" }
    hints[#hints + 1] = { T.key_name("admin"), "القائمة" }
    T.foot(X, bottom, W, hints)
    T.finish()
    local hover, clicked = T.touch_rows(X, y, W, ROW_H, first, last)
    return hover, clicked, tab
end

rfo.on_tick(function()
    local st, now = game.state(), rfo.now_ms()

    if state.asked_ms and now - state.asked_ms > ACCESS_ANSWER_MS then
        state.asked_ms = nil
        say("السيرفر ما رد على طلب القائمة — جرّب مرة ثانية", "danger", "lock")
    end

    if is_admin() and state.auto_respawn and st.valid and (st.dead or st.downed) and now - state.last_respawn_ms > 3500 then
        state.last_respawn_ms = now
        rfo.emit_server("events:admin_revive", "")
        game.unstuck_revive(st.x, st.y, st.z + 1.0)
        say("تم الإنعاش التلقائي واستعادة الصحة", "ok", "pulse")
        audit("Auto-Respawn Triggered")
    end

    local pressed = poll_keys()

    T.admin_open = state.open

    -- The character selector owns the screen and the arrow keys while it is open.
    if T.selector_open then
        state.open = false
        return
    end

    if pressed[T.key("admin")] then
        if is_admin() then
            state.open = not state.open
            if state.open then
                rfo.emit_server("smsm:check_access", "verify")
            end
        else
            state.asked_ms = now
            rfo.emit_server("smsm:check_access", "toggle")
        end
        return
    end

    if not state.open then
        state.lit, state.people = nil, nil
        return
    end

    if not is_admin() then
        state.open = false
        return
    end

    for _, vk in ipairs(NAV_KEYS) do
        input.block_key(vk)
    end

    local peers = by_name(rfo.get_peers())
    steer(pressed, st, peers, now)
    if not state.open then
        return
    end

    local list, sel, title, warning = look(st, peers, now)
    local hover, clicked, tab = draw(st, peers, list, sel, title, warning)
    T.use_mouse()
    local wheel = T.wheel()
    if hover then
        sel = hover
    elseif wheel ~= 0 then
        sel = math.max(1, math.min(#list, sel - wheel))
    end
    state.lit = list[sel]
    state.at[page_id()] = list[sel] and list[sel].key
    if tab then
        open_tab(tab)
    elseif clicked then
        run(list[clicked], now)
    end
end)

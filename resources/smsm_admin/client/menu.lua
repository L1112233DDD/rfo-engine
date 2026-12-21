-- resources/smsm_admin/client/menu.lua
-- CLIENT-SIDE ONLY: 5-Tab 100% Arabic RTL SMSM Admin Menu (PvP, Bring Player, Cash & Bank, Character Select, Weapons, Vehicles)
assert(rfo.side == "client", "smsm_admin/client/menu.lua must run on client")

local VK_F8     = 0x77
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
    VK_F8, VK_ESCAPE,
    VK_UP, VK_DOWN, VK_LEFT, VK_RIGHT, VK_RETURN, VK_BACK, VK_PGUP, VK_PGDN,
    VK_NUM8, VK_NUM2, VK_NUM4, VK_NUM6, VK_NUM5, VK_NUM0,
    VK_PAD_A, VK_PAD_B, VK_PAD_UP, VK_PAD_DOWN, VK_PAD_LEFT, VK_PAD_RIGHT
}

local T = rfo_ui
local C = T.c
local PER_PAGE = 11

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
    { label = "إضافة $2,500 كاش لنفسي",                   scope = "self", kind = "cash", amount = 2500,    badge = "+$2.5K" },
    { label = "إضافة $20,000 كاش لنفسي (تعبئة المحفظة)",  scope = "self", kind = "cash", amount = 20000,   badge = "+$20K" },
    { label = "إضافة $25,000 لحساب البنك لنفسي",          scope = "self", kind = "bank", amount = 25000,   badge = "+$25K" },
    { label = "إضافة $250,000 لحساب البنك لنفسي",         scope = "self", kind = "bank", amount = 250000,  badge = "+$250K" },
    { label = "إضافة $1,000,000 لحساب البنك لنفسي",       scope = "self", kind = "bank", amount = 1000000, badge = "+$1M" },
    { label = "مكافأة $5,000 كاش لجميع اللاعبين",         scope = "all",  kind = "cash", amount = 5000,    badge = "للجميع" },
    { label = "مكافأة $50,000 بنك لجميع اللاعبين",        scope = "all",  kind = "bank", amount = 50000,   badge = "للجميع" },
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

-- 5 Tabs (Right-to-Left): 1=اللاعب، 2=الرسبون، 3=الأموال، 4=الأسلحة، 5=المركبات
local TABS = { "اللاعب", "الرسبون", "الأموال", "الأسلحة", "المركبات" }
local NUM_TABS = #TABS

local state = {
    open = false,
    tab = 1,
    sel = { 1, 1, 1, 1, 1 },
    sub_cat = { nil, nil, nil, nil, nil },
    sub_sel = { 1, 1, 1, 1, 1 },
    prev_down = {},
    hold_frames = 0,
    god_mode = false,
    auto_respawn = false,
    warp_vehicle = true,
    last_respawn_ms = 0,
    virtual_bank = 0,
    catalog = nil,
}

local function show_ar_toast(msg)
    T.toast("admin", msg, "accent", 3000)
end

local function split_pipe(s)
    local out = {}
    for part in string.gmatch((s or "") .. "|", "([^|]*)|") do
        out[#out + 1] = part
    end
    return out
end

local function translate_weapon_cat(name)
    return WEAPON_CAT_AR[name] or name
end

local function translate_vehicle_cat(name)
    return VEHICLE_CAT_AR[name] or name
end

local function ensure_catalog()
    if not state.catalog then
        state.catalog = game.catalog()
    end
    return state.catalog
end

local function is_admin()
    return rfo.get_role() == "admin"
end

-- Works for ALL players (so non-admins can be brought by an admin & receive admin Cash/Bank grants!)
rfo.on_net("smsm:toast", function(msg)
    show_ar_toast(msg)
end)

rfo.on_net("smsm:brought_by_admin", function(payload)
    local p = split_pipe(payload)
    local tx = tonumber(p[1])
    local ty = tonumber(p[2])
    local tz = tonumber(p[3])
    local aname = p[4] or "المشرف"
    if tx and ty and tz then
        game.teleport(tx, ty, tz)
        show_ar_toast("قام المشرف " .. aname .. " بجلبك إلى موقعه")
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
            show_ar_toast(string.format("تمت إضافة +$%d كاش (بواسطة %s)", amt, aname))
        else
            show_ar_toast(string.format("وصلت محفظة الكاش للحد الأقصى ($20,000) • استخدم البنك للمبالغ الكبيرة"))
        end
    else
        local ok_b = money and money.add_bank and money.add_bank(amt)
        if ok_b then
            _G._rfo_expected_bank_grant = (_G._rfo_expected_bank_grant or 0) + amt
            show_ar_toast(string.format("تم إيداع +$%d في حساب البنك BuckMe (بواسطة %s)", amt, aname))
        else
            state.virtual_bank = state.virtual_bank + amt
            show_ar_toast(string.format("تم حفظ +$%d في رصيدك البنكي بالسيرفر (تطبيق BuckMe يفتح بالفصل الأول)", amt))
        end
    end
end)

rfo.on_net("rfo:role_changed", function(new_role)
    if new_role ~= "admin" then
        state.open = false
        if state.god_mode then
            state.god_mode = false
            game.set_invincible(false)
        end
    else
        show_ar_toast("تم منحك صلاحية المشرف — اضغط F8 لفتح قائمة SMSM")
    end
end)

rfo.on_net("smsm:access_result", function(res)
    if res == "allow:toggle" then
        state.open = not state.open
    elseif string.sub(res, 1, 5) == "deny:" then
        local role = string.sub(res, 6)
        local role_ar = ROLE_AR[role] or role
        state.open = false
        if state.god_mode then
            state.god_mode = false
            game.set_invincible(false)
        end
        show_ar_toast("قائمة SMSM مخصصة للمشرفين فقط (رتبتك الحالية: " .. role_ar .. ")")
    end
end)

local function current_list_len()
    local cat = ensure_catalog()
    local peers = rfo.get_peers()
    if state.tab == 1 then
        return 9
    elseif state.tab == 2 then
        -- 2 self spawns + (2 actions per online friend: Teleport TO + Bring HERE) + 8 landmarks
        return 2 + (#peers * 2) + #SAFE_SPAWNS
    elseif state.tab == 3 then
        -- 7 presets + (2 grants per online friend: +Cash & +Bank)
        return #MONEY_PRESETS + (#peers * 2)
    elseif state.tab == 4 then
        local sc = state.sub_cat[4]
        if sc and cat.weapon_cats[sc] then
            return math.max(1, #cat.weapon_cats[sc].items)
        end
        return 1 + #cat.weapon_cats
    else
        local sc = state.sub_cat[5]
        if sc and cat.vehicle_cats[sc] then
            return math.max(1, #cat.vehicle_cats[sc].items)
        end
        return math.max(1, #cat.vehicle_cats)
    end
end

local function poll_keys()
    local pressed = {}
    if not input.is_focused() then
        return pressed
    end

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

local function execute_current_selection(st)
    local cat = ensure_catalog()
    local t = state.tab
    local in_sub = state.sub_cat[t] ~= nil
    local idx = in_sub and state.sub_sel[t] or state.sel[t]
    local peers = rfo.get_peers()

    if t == 1 then
        if idx == 1 then
            game.heal()
            show_ar_toast("تمت استعادة الصحة بالكامل وتنظيف الجروح")
            audit("Full Heal")
        elseif idx == 2 then
            rfo.emit_server("events:admin_revive", "")
            game.unstuck_revive()
            show_ar_toast("تم إصلاح الشخصية وفك التعليق")
            audit("Fix & Unstuck Character")
        elseif idx == 3 then
            state.god_mode = not state.god_mode
            game.set_invincible(state.god_mode)
            show_ar_toast("وضع الخلود: " .. (state.god_mode and "مفعل" or "معطل"))
            audit("God Mode -> " .. tostring(state.god_mode))
        elseif idx == 4 then
            rfo.emit_server("pvp:toggle", "")
            audit("Toggle Server PvP Mode")
        elseif idx == 5 then
            state.open = false
            if _G._rfo_open_char_selector then
                _G._rfo_open_char_selector()
            end
        elseif idx == 6 then
            state.auto_respawn = not state.auto_respawn
            show_ar_toast("الإنعاش الفوري التلقائي: " .. (state.auto_respawn and "مفعل" or "معطل"))
            audit("Auto-Respawn -> " .. tostring(state.auto_respawn))
        elseif idx == 7 then
            game.clear_wanted()
            show_ar_toast("تمت إزالة نجوم مطاردة الشرطة")
            audit("Clear Wanted")
        elseif idx == 8 then
            state.warp_vehicle = not state.warp_vehicle
            show_ar_toast("الركوب التلقائي في المركبة: " .. (state.warp_vehicle and "مفعل" or "معطل"))
        elseif idx == 9 then
            rfo.emit_server("coop:claim_or_sync_party", "")
            audit("Co-op Claim Leader & Sync Party Mission")
        end
    elseif t == 2 then
        if idx == 1 then
            rfo.emit_server("events:admin_revive", "")
            game.unstuck_revive(st.x, st.y, st.z + 1.0)
            show_ar_toast("تم الإنعاش والرسبون في موقعك الحالي")
            audit("Respawn Here")
        elseif idx == 2 then
            rfo.emit_server("events:admin_revive", "")
            local best = SAFE_SPAWNS[1]
            local best_d2 = 1e18
            for _, sp in ipairs(SAFE_SPAWNS) do
                local dx = st.x - sp.x
                local dy = st.y - sp.y
                local d2 = dx * dx + dy * dy
                if d2 < best_d2 then
                    best_d2 = d2
                    best = sp
                end
            end
            game.teleport(best.x, best.y, best.z)
            show_ar_toast("تم الرسبون في أقرب نقطة آمنة: " .. best.name)
            audit("Safe Respawn Nearest -> " .. best.name)
        elseif idx <= 2 + (#peers * 2) then
            local rel = idx - 2
            local p_idx = math.ceil(rel / 2)
            local is_bring = (rel % 2 == 0)
            local friend = peers[p_idx]
            if friend then
                if is_bring then
                    rfo.emit_server(
                        "smsm:bring_player",
                        string.format("%s|%.2f|%.2f|%.2f", friend.id, st.x, st.y, st.z)
                    )
                    audit("Bring Player -> " .. friend.name)
                else
                    if math.abs(friend.x) < 1.0 and math.abs(friend.y) < 1.0 then
                        show_ar_toast("اللاعب " .. friend.name .. " لم يدخل الخريطة بعد")
                    else
                        rfo.emit_server("events:admin_revive", "")
                        game.teleport(friend.x + 1.8, friend.y + 1.8, friend.z + 0.5)
                        show_ar_toast("تم الانتقال إلى اللاعب: " .. friend.name)
                        audit("Teleport to Player -> " .. friend.name)
                    end
                end
            end
        else
            rfo.emit_server("events:admin_revive", "")
            local sp = SAFE_SPAWNS[idx - 2 - (#peers * 2)]
            if sp then
                game.teleport(sp.x, sp.y, sp.z)
                show_ar_toast("تم الانتقال إلى: " .. sp.name)
                audit("Teleport -> " .. sp.name)
            end
        end
    elseif t == 3 then
        if idx <= #MONEY_PRESETS then
            local pr = MONEY_PRESETS[idx]
            rfo.emit_server("smsm:grant_money", string.format("%s|%s|%d", pr.scope, pr.kind, pr.amount))
        else
            local rel = idx - #MONEY_PRESETS
            local p_idx = math.ceil(rel / 2)
            local is_bank = (rel % 2 == 0)
            local friend = peers[p_idx]
            if friend then
                local kind = is_bank and "bank" or "cash"
                local amt = is_bank and 50000 or 5000
                rfo.emit_server("smsm:grant_money", string.format("%s|%s|%d", friend.id, kind, amt))
            end
        end
    elseif t == 4 then
        local sc = state.sub_cat[4]
        if sc then
            local w = cat.weapon_cats[sc] and cat.weapon_cats[sc].items[idx]
            if w then
                game.give_weapon(w.hash)
                show_ar_toast("تم إعطاء السلاح: " .. w.name)
                audit("Give Weapon -> " .. w.name)
            end
        else
            if idx == 1 then
                for _, lw in ipairs(SAFE_LOADOUT) do
                    game.give_weapon(lw.hash)
                end
                show_ar_toast("تم إعطاء حزمة العتاد التكتيكي (4 أسلحة آمنة)")
                audit("Give Tactical Safe Loadout (4)")
            else
                state.sub_cat[4] = idx - 1
                state.sub_sel[4] = 1
            end
        end
    else
        local sc = state.sub_cat[5]
        if sc then
            local v = cat.vehicle_cats[sc] and cat.vehicle_cats[sc].items[idx]
            if v then
                local ok = game.spawn_vehicle(v.hash, state.warp_vehicle)
                if ok then
                    show_ar_toast("تمت رسبنة المركبة: " .. v.name)
                else
                    show_ar_toast("تعذرت رسبنة المركبة: " .. v.name)
                end
                audit("Spawn Vehicle -> " .. v.name)
            end
        else
            state.sub_cat[5] = idx
            state.sub_sel[5] = 1
        end
    end
end

local function row_labels(idx, st)
    local cat = ensure_catalog()
    local t = state.tab
    local peers = rfo.get_peers()
    local pvp_on = (game.is_pvp and game.is_pvp()) or (_G._rfo_pvp_enabled == true)

    if t == 1 then
        if idx == 1 then
            return "استعادة الصحة وتنظيف الجروح", string.format("%.0f%%", st.health), "green"
        elseif idx == 2 then
            return "إصلاح الشخصية وفك التعليق", "إصلاح", "neutral"
        elseif idx == 3 then
            return "وضع الخلود (عدم الموت)", state.god_mode and "[مفعل]" or "[معطل]", state.god_mode and "green" or "neutral"
        elseif idx == 4 then
            return "وضع القتال بين اللاعبين (PvP)", pvp_on and "[مفعل]" or "[معطل]", pvp_on and "red" or "neutral"
        elseif idx == 5 then
            return "تغيير الشخصية المزامنة (F9)", "شخصيات", "green"
        elseif idx == 6 then
            return "إنعاش تلقائي فوري عند الموت", state.auto_respawn and "[مفعل]" or "[معطل]", state.auto_respawn and "green" or "neutral"
        elseif idx == 7 then
            return "إزالة نجوم مطاردة الشرطة", "مسح", "neutral"
        elseif idx == 8 then
            return "الركوب تلقائياً داخل المركبة", state.warp_vehicle and "[مفعل]" or "[معطل]", state.warp_vehicle and "green" or "neutral"
        else
            return "مزامنة مهمة القصة وسحب الفريق لموقعي", "تعاوني", "green"
        end
    elseif t == 2 then
        if idx == 1 then
            return "رسبون وإنعاش فوري في مكانك", "هنا", "green"
        elseif idx == 2 then
            return "رسبون في أقرب نقطة آمنة", "الأقرب", "green"
        elseif idx <= 2 + (#peers * 2) then
            local rel = idx - 2
            local p_idx = math.ceil(rel / 2)
            local is_bring = (rel % 2 == 0)
            local friend = peers[p_idx]
            if friend then
                if is_bring then
                    return "جلب اللاعب إليك: " .. friend.name, "سحب إليك", "green"
                else
                    local in_map = (math.abs(friend.x) >= 1.0) or (math.abs(friend.y) >= 1.0)
                    return "انتقال إلى اللاعب: " .. friend.name, in_map and "في الماب" or "خارج الماب", in_map and "green" or "neutral"
                end
            end
        else
            local sp = SAFE_SPAWNS[idx - 2 - (#peers * 2)]
            if sp then
                return sp.name, sp.area, "neutral"
            end
        end
    elseif t == 3 then
        if idx <= #MONEY_PRESETS then
            local pr = MONEY_PRESETS[idx]
            return pr.label, pr.badge, "green"
        else
            local rel = idx - #MONEY_PRESETS
            local p_idx = math.ceil(rel / 2)
            local is_bank = (rel % 2 == 0)
            local friend = peers[p_idx]
            if friend then
                if is_bank then
                    return "إعطاء $50,000 بنك للاعب: " .. friend.name, "+$50K بنك", "green"
                else
                    return "إعطاء $5,000 كاش للاعب: " .. friend.name, "+$5K كاش", "green"
                end
            end
        end
    elseif t == 4 then
        local sc = state.sub_cat[4]
        if sc then
            local w = cat.weapon_cats[sc] and cat.weapon_cats[sc].items[idx]
            if w then
                return w.name, "إعطاء", "green"
            end
        else
            if idx == 1 then
                return "حزمة العتاد التكتيكي (4 أسلحة آمنة)", "آمن", "green"
            else
                local c = cat.weapon_cats[idx - 1]
                if c then
                    return translate_weapon_cat(c.name), "< " .. tostring(#c.items), "neutral"
                end
            end
        end
    else
        local sc = state.sub_cat[5]
        if sc then
            local v = cat.vehicle_cats[sc] and cat.vehicle_cats[sc].items[idx]
            if v then
                return v.name, "رسبنة", "green"
            end
        else
            local c = cat.vehicle_cats[idx]
            if c then
                return translate_vehicle_cat(c.name), "< " .. tostring(#c.items), "neutral"
            end
        end
    end
    return "", "", "neutral"
end

local TAB_CRUMBS = {
    "حالة اللاعب و PvP والشخصية",
    "الرسبون والانتقال وجلب اللاعبين",
}

local BADGE_COLORS = { green = C.ok, red = C.danger }

local function draw_menu(st)
    local cat = ensure_catalog()
    local mx, my, mw = 0.012, 0.040, 0.300
    local right = mx + mw - T.pad
    local left = mx + T.pad

    local ping = (rfo.get_ping and rfo.get_ping()) or 0
    T.panel(mx, my, mw, 0.062)
    T.text("قائمة إدارة SMSM", right, my + 0.010, T.size.title, C.title, 2)
    T.text(string.format("سيرفر ميلانو • البنق: %d ms", ping), right, my + 0.040, T.size.small, C.muted, 2)
    T.text("مشرف", left, my + 0.022, T.size.body, C.ok, 0)

    local ty = my + 0.062 + T.gap
    ui.draw_rect(mx, ty, mw, 0.034, C.header)
    local tab_w = mw / NUM_TABS
    for i = 1, NUM_TABS do
        local tx = mx + (NUM_TABS - i) * tab_w
        if i == state.tab then
            ui.draw_rect(tx, ty, tab_w, 0.034, C.accent_bg)
            ui.draw_rect(tx, ty + 0.031, tab_w, 0.003, C.accent)
        end
        T.text(TABS[i], tx + tab_w * 0.5, ty + 0.008, T.size.small, (i == state.tab) and C.accent or C.muted, 1)
    end

    local by = ty + 0.034 + T.gap
    ui.draw_rect(mx, by, mw, 0.030, C.inset)
    local sc = state.sub_cat[state.tab]
    local crumb = TAB_CRUMBS[state.tab] or ""
    if state.tab == 3 then
        local c_val = (money and money.get_cash and money.get_cash()) or -1
        local b_val = (money and money.get_bank and money.get_bank()) or -1
        if b_val < 0 then b_val = state.virtual_bank end
        crumb = string.format("الكاش: %s  |  البنك: $%d", (c_val >= 0) and ("$" .. tostring(c_val)) or "--", b_val)
    elseif state.tab == 4 then
        crumb = (sc and cat.weapon_cats[sc]) and ("الأسلحة  •  " .. translate_weapon_cat(cat.weapon_cats[sc].name))
            or "تصنيفات الأسلحة"
    elseif state.tab == 5 then
        crumb = (sc and cat.vehicle_cats[sc]) and ("المركبات  •  " .. translate_vehicle_cat(cat.vehicle_cats[sc].name))
            or "تصنيفات المركبات"
    end
    T.text(crumb, right, by + 0.007, T.size.small, C.warn, 2)

    local total = current_list_len()
    local in_sub = sc ~= nil
    local sel = in_sub and state.sub_sel[state.tab] or state.sel[state.tab]
    sel = math.max(1, math.min(sel, total))

    local first, last, page, pages = T.page(sel, total, PER_PAGE)
    local list_y = by + 0.030 + T.gap
    ui.draw_rect(mx, list_y, mw, PER_PAGE * T.row_h + 0.028, C.bg)
    for idx = first, last do
        local ry = list_y + (idx - first) * T.row_h
        local fg, dim = T.row(mx, ry, mw, T.row_h, idx == sel)
        local main_lbl, badge_lbl, badge_kind = row_labels(idx, st)
        if idx ~= sel then
            dim = BADGE_COLORS[badge_kind] or dim
        end
        T.text(T.clip(main_lbl, 44), right, ry + 0.007, T.size.body, fg, 2)
        T.text(badge_lbl, left, ry + 0.008, T.size.small, dim, 0)
    end
    T.text(string.format("صفحة %d/%d  •  %d/%d", page, pages, sel, total),
        mx + mw * 0.5, list_y + PER_PAGE * T.row_h + 0.007, T.size.tiny, C.muted, 1)

    local fy = list_y + PER_PAGE * T.row_h + 0.028 + T.gap
    T.panel(mx, fy, mw, 0.116, C.line)
    local pvp_on = game.is_pvp and game.is_pvp()
    T.text(string.format("الصحة: %.0f%%  •  %s  •  %s",
            st.health, st.in_vehicle and "مركبة" or "راجل", pvp_on and "PvP مفعل" or "PvP معطل"),
        right, fy + 0.010, T.size.small, (st.health > 40.0) and C.ok or C.danger, 2)
    T.text(string.format("X:%.0f  Y:%.0f  Z:%.0f", st.x, st.y, st.z), left, fy + 0.032, T.size.tiny, C.muted, 0)
    T.hints({
        { "Enter", "تنفيذ" },
        { "Back", in_sub and "رجوع" or "إغلاق" },
        { "F8", "القائمة" },
        { "↑↓", "تنقل" },
        { "←→", "الأقسام" },
        { "PgUp/Dn", "صفحة" },
    }, mx + T.pad, fy + 0.056, mw - 2 * T.pad, 3)
end

rfo.on_tick(function()
    local st = game.state()

    if is_admin() and state.auto_respawn and st.valid and (st.dead or st.downed) then
        local now = rfo.now_ms()
        if now - state.last_respawn_ms > 3500 then
            state.last_respawn_ms = now
            rfo.emit_server("events:admin_revive", "")
            game.unstuck_revive(st.x, st.y, st.z + 1.0)
            show_ar_toast("تم الإنعاش التلقائي واستعادة الصحة")
            audit("Auto-Respawn Triggered")
        end
    end

    local pressed = poll_keys()

    -- The character selector owns the screen and the arrow keys while it is open.
    if T.selector_open then
        state.open = false
        return
    end

    if pressed[VK_F8] then
        if is_admin() then
            state.open = not state.open
            if state.open then
                rfo.emit_server("smsm:check_access", "verify")
            end
        else
            rfo.emit_server("smsm:check_access", "toggle")
        end
        return
    end

    if not state.open then
        return
    end

    if not is_admin() then
        state.open = false
        return
    end

    for _, vk in ipairs(NAV_KEYS) do
        input.block_key(vk)
    end

    local t = state.tab
    local in_sub = state.sub_cat[t] ~= nil

    local act_back  = pressed[VK_BACK] or pressed[VK_NUM0] or pressed[VK_PAD_B] or pressed[VK_ESCAPE]
    local act_left  = pressed[VK_LEFT] or pressed[VK_NUM4] or pressed[VK_PAD_LEFT]
    local act_right = pressed[VK_RIGHT] or pressed[VK_NUM6] or pressed[VK_PAD_RIGHT]
    local act_up    = pressed[VK_UP] or pressed[VK_NUM8] or pressed[VK_PAD_UP]
    local act_down  = pressed[VK_DOWN] or pressed[VK_NUM2] or pressed[VK_PAD_DOWN]
    local act_enter = pressed[VK_RETURN] or pressed[VK_NUM5] or pressed[VK_PAD_A]

    if act_back then
        if in_sub then
            state.sub_cat[t] = nil
        else
            state.open = false
            return
        end
    elseif act_left then
        state.tab = (t % NUM_TABS) + 1
    elseif act_right then
        state.tab = ((t - 2) % NUM_TABS) + 1
    else
        local total = current_list_len()
        local sel = in_sub and state.sub_sel[t] or state.sel[t]
        if sel > total then sel = total end

        if act_up then
            sel = (sel == 1) and total or (sel - 1)
        elseif act_down then
            sel = (sel % total) + 1
        elseif pressed[VK_PGUP] then
            sel = math.max(1, sel - PER_PAGE)
        elseif pressed[VK_PGDN] then
            sel = math.min(total, sel + PER_PAGE)
        end

        if in_sub then
            state.sub_sel[t] = sel
        else
            state.sel[t] = sel
        end

        if act_enter then
            execute_current_selection(st)
        end
    end

    if state.open then
        draw_menu(st)
    end
end)

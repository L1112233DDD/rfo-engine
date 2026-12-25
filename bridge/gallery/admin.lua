-- bridge/gallery/admin.lua
-- The admin menu: every row of its five tabs, and what it does while people come, go and change.

local F8, ESC, UP, DOWN, LEFT, RIGHT, ENTER, BACK = 0x77, 0x1B, 0x26, 0x28, 0x25, 0x27, 0x0D, 0x08
local PGUP, PGDN = 0x21, 0x22

local function category(name, items)
    local list = {}
    for i, item in ipairs(items) do
        list[i] = { name = item, model = "model_" .. i, hash = #name * 1000 + i }
    end
    return { name = name, items = list }
end

local WEAPONS = {
    category("Pistols", { "Klose K17", "Klose K17 Extended", "Vom Feuer P9", "Hawk & Little .45", "Shrewsbury Compact", "Coil Stun Pistol" }),
    category("Revolvers", { "Hawk & Little .357", "Double Action Revolver" }),
    category("SMGs", { "Vom Feuer VF5", "Shrewsbury Micro SMG", "Coil PDW" }),
    category("Assault Rifles", { "Duke 556", "Vom Feuer Carbine Mk II", "Shrewsbury AK" }),
    category("Rifles", { "Hawk & Little Ranch Rifle" }),
    category("Shotguns", { "Fortune & Son Moreland 850", "Shrewsbury Sawed-Off", "Vom Feuer Auto Shotgun" }),
    category("Sniper Rifles", { "Vom Feuer Marksman", "Hawk & Little Heavy Sniper" }),
    category("Machine Guns", { "Shrewsbury Gusenberg" }),
    category("Launchers", { "Grenade Launcher", "Rocket Launcher" }),
    category("Throwables", { "Molotov", "Smoke Grenade", "Pipe Bomb" }),
    category("Knives & Blades", { "Combat Knife", "Machete", "Hatchet" }),
    category("Bats, Clubs & Tools", { "Baseball Bat", "Crowbar", "Golf Club" }),
    category("Gadgets", { "Binoculars", "Fishing Rod" }),
}

local VEHICLES = {
    category("Super", { "Grotti Cheetah", "Pegassi Tezeract", "Overflod Entity XF" }),
    category("Sports", { "Annis Elegy RH8", "Dinka Jester", "Invetero Coquette" }),
    category("Muscle", { "Vapid Dominator", "Bravado Gauntlet Hellfire", "Declasse Tampa" }),
    category("Coupes & Sedans", {
        "Albany Emperor", "Albany Primo Custom", "Albany Washington", "Benefactor Glendale", "Benefactor Schafter V12 (Armored)",
        "Bravado Greenwood", "Canis Kamacho Limited Edition", "Cheval Fugitive", "Cheval Surge", "Chariot Romero Hearse",
        "Dewbauchee Exemplar", "Dundreary Admiral", "Dundreary Regina", "Dundreary Stretch", "Enus Cognoscenti Cabrio",
        "Enus Cognoscenti 55 (Armored)", "Enus Super Diamond", "Enus Windsor Drop", "Karin Asterope GZ", "Karin Intruder",
        "Lampadati Felon GT", "Obey Tailgater S", "Ocelot F620", "Ocelot Jackal", "Schyster Fusilade", "Ubermacht Oracle XS",
        "Ubermacht Sentinel Classic Widebody", "Ubermacht Zion Cabrio", "Vapid Stanier LE Cruiser", "Vulcar Ingot", "Vulcar Warrener HKR",
        "Zirconium Stratum",
    }),
    category("SUVs & Pickups", { "Coast Guard Granger 3600LX", "Gallivanter Baller LE LWB (Armored)", "Vapid Sandking XL" }),
    category("Motorcycles & Bicycles", { "Shitzu Hakuchou Drag", "Western Zombie Chopper", "Whippet Race Bike" }),
    category("Police & Service", { "Police Buffalo Classic", "Police Lurepredator (boat)", "Valiant Tempesta (Police)" }),
    category("Emergency & Military", { "Ambulance", "Fire Truck" }),
    category("Helicopters", { "Buckingham Maverick", "Western Annihilator" }),
    category("Planes", { "Buckingham Luxor Deluxe", "JoBuilt Velum 5-Seater" }),
    category("Boats", { "Dinka Marquis", "Pegassi Speeder" }),
    category("Industrial & Utility", { "HVY Dozer", "Jobuilt Phantom Wedge" }),
    category("Trailers & Trains", { "Army Trailer (Flatbed)" }),
}

game.catalog = function()
    return { weapon_cats = WEAPONS, vehicle_cats = VEHICLES }
end

-- The bridge gives the health in percent.
stage.state.health = 84.0

local FAISAL, ADEL, NOURA = stage.peers[1], stage.peers[2], stage.peers[3]

-- The messages on the screen, the newest last.
local messages, toast = {}, rfo_ui.toast
rfo_ui.toast = function(key, msg, ...)
    messages[#messages + 1] = msg
    return toast(key, msg, ...)
end

local function said(part)
    local last = messages[#messages] or "nothing"
    return last:find(part, 1, true) ~= nil, last
end

local function sent(event)
    local n = 0
    for _, letter in ipairs(stage.sent) do
        n = n + (letter[1] == event and 1 or 0)
    end
    return n
end

local function audited(what)
    return stage.last_sent("smsm:audit") == what, stage.last_sent("smsm:audit")
end

-- Whether game.<name> was last called with these.
local function got(name, ...)
    local n, last = stage.called(name)
    for i, want in ipairs({ ... }) do
        if n == 0 or (type(want) == "number" and math.abs(last[i] - want) > 0.001 or type(want) ~= "number" and last[i] ~= want) then
            return false, name .. " got something else"
        end
    end
    return n > 0, name .. " was not called"
end

local function go(vk, times)
    for _ = 1, times or 1 do
        stage.tap(vk)
    end
end

local function open(tab, mode)
    stage.into_world(mode)
    go(F8)
    go(LEFT, tab - 1)
    stage.wait(500)
    assert(rfo_ui.admin_open, "the menu did not open")
end

scene("admin-player", function()
    stage.into_world()
    stage.tap(F8)
    stage.shot("admin-opening")
    assert(stage.last_sent("smsm:check_access") == "verify")
    stage.wait(400)
    stage.shot("admin-player")
    go(ENTER)
    assert(stage.called("heal") == 1)
    assert(audited("Full Heal"))
    go(DOWN)
    go(ENTER)
    assert(stage.called("unstuck_revive") == 1 and sent("events:admin_revive") == 1)
    go(DOWN)
    go(ENTER)
    assert(got("set_invincible", true))
    assert(audited("God Mode -> true"))
    go(DOWN)
    go(ENTER)
    assert(sent("pvp:toggle") == 1)
    -- The server answers; meanwhile the player is shot at in a car and wanted.
    stage.net("live:set", "*|pvp|1")
    stage.net("pvp:state", "1")
    stage.state.in_vehicle, stage.state.health, stage.state.wanted_level = true, 35.0, 3
    stage.wait(5000)
    stage.shot("admin-player-on")
    -- Another admin switches it off again.
    stage.net("live:set", "*|pvp")
    stage.net("pvp:state", "0")
    go(DOWN, 2)
    go(ENTER)
    assert(audited("Auto-Respawn -> true"))
    stage.state.downed = true
    stage.wait(4000)
    assert(stage.called("unstuck_revive") == 3, "once at once and once after 3.5 seconds")
    stage.state.downed = false
    go(DOWN)
    go(ENTER)
    assert(stage.called("clear_wanted") == 1)
    stage.state.wanted_level = 0
    go(DOWN, 2)
    go(ENTER)
    assert(sent("coop:claim_or_sync_party") == 1)
    stage.wait(5000)
    stage.shot("admin-player-last")
    go(UP, 4)
    go(ENTER)
    stage.wait(100)
    assert(rfo_ui.selector_open and not rfo_ui.admin_open, "the characters take over")
end)

scene("admin-spawn", function()
    open(2)
    stage.shot("admin-spawn")
    go(ENTER)
    assert(got("unstuck_revive", stage.state.x, stage.state.y, stage.state.z + 1.0))
    go(DOWN)
    go(ENTER)
    assert(got("teleport", -6105.7, 4371.8, 16.3))
    go(DOWN)
    go(ENTER)
    assert(got("teleport", FAISAL.x + 1.8, FAISAL.y + 1.8, FAISAL.z + 0.5))
    assert(audited("Teleport to Player -> Faisal"))
    stage.wait(5000)
    stage.shot("admin-spawn-go")
    go(DOWN)
    go(ENTER)
    assert(stage.last_sent("smsm:bring_player") == FAISAL.id .. "|-6326.80|3882.90|17.90")
    assert(audited("Bring Player -> Faisal"))
    -- Still in the first screens: there is nowhere to go to.
    NOURA.x, NOURA.y, NOURA.z = 0.0, 0.0, 0.0
    stage.net("live:gone", NOURA.id)
    go(DOWN)
    local before = stage.called("teleport")
    go(ENTER)
    assert(stage.called("teleport") == before and said("لم يدخل الخريطة بعد"))
    stage.wait(300)
    stage.shot("admin-spawn-outside")
    go(PGDN)
    stage.wait(5000)
    stage.shot("admin-spawn-places")
    go(ENTER)
    assert(audited("Teleport -> موتيل بلازا آيلاند"))
end)

-- In PvP the area has to come along, which only the server can do.
scene("admin-goes-in-pvp", function()
    open(2, "pvp")
    local before = stage.called("teleport")
    go(DOWN)
    go(ENTER)
    assert(stage.last_sent("smsm:go") == "-6105.70|4371.80|16.30", stage.last_sent("smsm:go"))
    go(DOWN)
    go(ENTER)
    assert(stage.last_sent("smsm:go") == string.format("%.2f|%.2f|%.2f", FAISAL.x + 1.8, FAISAL.y + 1.8, FAISAL.z + 0.5))
    assert(audited("Teleport to Player -> Faisal"))
    assert(stage.called("teleport") == before, "not before the area is there")
    stage.net("smsm:go", stage.last_sent("smsm:go"))
    stage.step(2)
    assert(got("teleport", FAISAL.x + 1.8, FAISAL.y + 1.8, FAISAL.z + 0.5))
end)

scene("admin-people", function()
    open(2)
    go(DOWN, 7)
    stage.wait(300)
    stage.shot("admin-people-before") -- the light is on bringing عادل
    -- Someone comes and someone goes above that row, and everybody changes.
    table.remove(stage.peers, 1)
    stage.net("live:gone", FAISAL.id)
    table.insert(stage.peers, 1, { id = "44444444-4444-4444-8444-444444444444", name = "Abdulrahman_Al-Mutairi_2002", x = -6320.0, y = 3860.0,
        z = 18.0, heading = 0.0, health = 100.0, in_vehicle = true, ping_ms = 210, model_hash = "0x0000000000000004" })
    table.insert(stage.peers, { id = "55555555-5555-4555-8555-555555555555", name = "Bandar", x = 0.0, y = 0.0, z = 0.0, heading = 0.0,
        health = 100.0, in_vehicle = false, ping_ms = 0, model_hash = "0x0000000000000004" })
    stage.net("live:set", "44444444-4444-4444-8444-444444444444|mode|story")
    stage.net("live:set", ADEL.id .. "|mode|pvp")
    stage.net("live:set", ADEL.id .. "|area|ميناء جيلهورن")
    stage.net("live:set", ADEL.id .. "|char|جيسون")
    ADEL.health, ADEL.in_vehicle = 65.0, false
    stage.wait(300)
    stage.shot("admin-people-changed")
    go(ENTER)
    assert(stage.last_sent("smsm:bring_player"):find(ADEL.id, 1, true) == 1, "still the same one")
    -- He leaves while Enter is on its way.
    for i, p in ipairs(stage.peers) do
        if p == ADEL then
            table.remove(stage.peers, i)
        end
    end
    local brought, revived = sent("smsm:bring_player"), stage.called("unstuck_revive")
    go(ENTER)
    assert(said("عادل طلع من السيرفر"))
    go(DOWN)
    go(ENTER)
    assert(sent("smsm:bring_player") == brought and stage.called("unstuck_revive") == revived and stage.called("teleport") == 0)
    stage.wait(300)
    stage.shot("admin-people-left")
    stage.wait(700)
    go(UP)
    go(ENTER)
    assert(stage.called("unstuck_revive") == revived + 1, "it works again a moment later")
    -- The server is gone, and all of them with it.
    go(DOWN, 2)
    stage.connected, stage.ping, stage.peers = false, 0, {}
    stage.wait(5000)
    assert(not said("طلع من السيرفر"))
    stage.shot("admin-people-offline")
end)

scene("admin-money", function()
    open(3)
    stage.shot("admin-money")
    go(DOWN, 4)
    go(ENTER)
    assert(stage.last_sent("smsm:grant_money") == "self|bank|1000000")
    -- What the server sends back runs up in the line above the rows.
    stage.net("smsm:receive_money", "bank|1000000|Sultan")
    stage.wait(120)
    stage.shot("admin-money-counting")
    go(DOWN)
    go(ENTER)
    assert(stage.last_sent("smsm:grant_money") == "all|cash|5000")
    go(DOWN, 2)
    go(ENTER)
    assert(stage.last_sent("smsm:grant_money") == FAISAL.id .. "|cash|5000")
    go(DOWN)
    go(ENTER)
    assert(stage.last_sent("smsm:grant_money") == FAISAL.id .. "|bank|50000")
    go(PGDN)
    stage.wait(5000)
    stage.shot("admin-money-people")
end)

scene("admin-weapons", function()
    open(4)
    stage.shot("admin-weapons")
    go(ENTER)
    assert(stage.called("give_weapon") == 4)
    go(DOWN, 6)
    go(ENTER)
    stage.wait(5000)
    stage.shot("admin-weapons-open")
    go(ENTER)
    assert(got("give_weapon", WEAPONS[6].items[1].hash))
    assert(audited("Give Weapon -> Fortune & Son Moreland 850"))
    go(BACK)
    assert(rfo_ui.admin_open)
    go(DOWN)
    go(ENTER)
    go(ENTER)
    assert(got("give_weapon", WEAPONS[7].items[1].hash), "back on the row it was opened with")
    go(BACK)
    go(PGDN)
    stage.wait(5000)
    stage.shot("admin-weapons-more")
end)

scene("admin-vehicles", function()
    open(5)
    stage.shot("admin-vehicles")
    go(DOWN, 3)
    go(ENTER)
    stage.wait(400)
    stage.shot("admin-vehicles-open")
    go(PGDN)
    stage.step(1)
    stage.shot("admin-vehicles-turning")
    go(DOWN, 5)
    go(ENTER)
    assert(got("spawn_vehicle", VEHICLES[4].items[17].hash, true))
    assert(audited("Spawn Vehicle -> Enus Super Diamond") and said("تمت"))
    game.spawn_vehicle = function() return false end
    go(PGDN)
    go(DOWN, 4)
    go(ENTER)
    assert(said("تعذرت"))
    stage.wait(300)
    stage.shot("admin-vehicles-refused")
    go(BACK)
    go(BACK)
    assert(not rfo_ui.admin_open)
end)

scene("admin-vehicles-pvp", function()
    open(5, "pvp")
    stage.net("pvp:state", "1")
    stage.wait(100)
    stage.shot("admin-vehicles-pvp")
    go(DOWN, 2)
    go(ENTER)
    assert(said("المركبات مقفلة في PvP"))
    go(ENTER)
    stage.wait(300)
    stage.shot("admin-vehicles-pvp-chosen")
    -- Everything else goes on as ever.
    go(RIGHT)
    go(ENTER)
    assert(stage.called("give_weapon") == 4)
    go(LEFT)
    -- Out of PvP it opens, and closes again under an open category.
    _G._rfo_mode = "story"
    go(ENTER)
    _G._rfo_mode = "pvp"
    go(DOWN)
    go(ENTER)
    assert(stage.called("spawn_vehicle") == 0 and said("المركبات مقفلة في PvP"))
    stage.wait(300)
    stage.shot("admin-vehicles-pvp-open")
end)

-- Everybody a server takes, with the longest names it lets in.
scene("admin-crowd", function()
    stage.into_world()
    for i = #stage.peers + 1, 31 do
        local id = string.format("%08d-0000-4000-8000-000000000000", i)
        stage.peers[i] = { id = id, name = (i % 2 == 0 and "Player_With_The_Longest_Name_" or "عبدالرحمن المطيري الشمري القحطا") .. (i % 2 == 0 and i or ""),
            x = -6000.0 + i * 90, y = 3000.0, z = 18.0, heading = 0.0, health = i * 3.0, in_vehicle = i % 3 == 0, ping_ms = i * 9,
            model_hash = "0x0000000000000004" }
        stage.net("live:set", id .. "|mode|" .. (i % 3 == 0 and "story" or "pvp"))
        stage.net("live:set", id .. "|area|مطار فايس سيتي الدولي")
        stage.net("live:set", id .. "|char|رئيس العصابة")
    end
    go(F8)
    go(LEFT)
    go(PGDN)
    go(DOWN)
    stage.wait(400)
    stage.shot("admin-crowd")
    go(DOWN)
    go(LEFT)
    go(PGDN)
    stage.wait(400)
    stage.shot("admin-crowd-money")
end)

-- Nobody else is here, and the game has given no lists.
scene("admin-alone", function()
    game.catalog = function() return { weapon_cats = {}, vehicle_cats = {} } end
    stage.into_world()
    stage.peers = {}
    go(F8)
    go(LEFT)
    stage.wait(400)
    stage.shot("admin-alone")
    go(LEFT, 3)
    go(DOWN)
    go(PGDN)
    go(ENTER)
    stage.wait(400)
    stage.shot("admin-alone-vehicles")
end)

-- The server's table has not arrived: the switch shows what the bridge was told.
scene("admin-unknown", function()
    stage.into_world()
    stage.net("live:all", "")
    stage.net("pvp:state", "1")
    go(F8)
    go(DOWN, 3)
    stage.wait(400)
    stage.shot("admin-unknown")
end)

scene("admin-mouse", function()
    open(1)
    stage.click(0.105, 0.222) -- the tab with the weapons
    stage.click(0.200, 0.336) -- its second row
    stage.wait(300)
    stage.shot("admin-mouse-open")
    stage.click(0.200, 0.336)
    assert(got("give_weapon", WEAPONS[1].items[2].hash))
    stage.click(0.200, 0.336, 2)
    assert(rfo_ui.admin_open, "the right button goes back one step")
    stage.click(0.220, 0.222)
    stage.click(0.200, 0.416) -- bringing Faisal
    assert(stage.last_sent("smsm:bring_player"):find(FAISAL.id, 1, true) == 1)
    -- He goes, and now someone else is under the pointer.
    local before = sent("smsm:bring_player")
    table.remove(stage.peers, 1)
    stage.step(1)
    stage.pointer[3] = 1
    stage.step(2)
    stage.pointer[3] = 0
    assert(sent("smsm:bring_player") == before)
    stage.wait(800)
    stage.pointer[4] = -240
    stage.step(1)
    stage.shot("admin-mouse-wheel")
    stage.click(0.200, 0.336, 2)
    assert(not rfo_ui.admin_open)
end)

scene("admin-moving", function()
    open(2)
    stage.keys[LEFT] = true
    stage.step(1)
    stage.shot("admin-turning")
    stage.keys[LEFT] = nil
    stage.wait(400)
    stage.keys[F8] = true
    stage.step(1)
    stage.shot("admin-closing")
    stage.keys[F8] = nil
end)

scene("admin-way-out", function()
    open(4)
    go(DOWN)
    go(ENTER)
    go(ESC)
    assert(rfo_ui.admin_open and not rfo_ui.pause_open, "first out of the category")
    go(ESC)
    stage.wait(200)
    assert(not rfo_ui.admin_open and not rfo_ui.pause_open)
    -- From the pause menu's row, after the server has said yes.
    _G._rfo_open_admin()
    assert(stage.last_sent("smsm:check_access") == "toggle")
    stage.net("smsm:access_result", "allow:toggle")
    stage.wait(200)
    assert(rfo_ui.admin_open)
    go(RIGHT, 3)
    go(DOWN, 2)
    go(ENTER)
    assert(got("set_invincible", true))
    -- No admin any more.
    stage.role = "player"
    stage.net("rfo:role_changed", "player")
    stage.wait(200)
    assert(not rfo_ui.admin_open)
    assert(got("set_invincible", false))
    go(F8)
    assert(not rfo_ui.admin_open and stage.last_sent("smsm:check_access") == "toggle")
    stage.net("smsm:access_result", "deny:player")
    stage.wait(200)
    assert(said("لاعب"))
    stage.shot("admin-denied")
end)

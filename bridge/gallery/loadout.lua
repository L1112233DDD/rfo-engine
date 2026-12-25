-- bridge/gallery/loadout.lua
-- PvP: the page with the weapons a player puts together, and the edge of the area they fight in.

local LEFT, RIGHT, DOWN, UP, ENTER, ESC = 0x25, 0x27, 0x28, 0x26, 0x0D, 0x1B
local E, Q, X, TWO, THREE = 0x45, 0x51, 0x58, 0x32, 0x33
local KEPT = "2;298D4E30|F238661C|63701876|C4E9D4ED;5EA6E528|DD26FA33|5875B5DC|-;D1882243|218CBD7D|29EB8AE0|13A8DC79"

local ME = "99999999-9999-4999-8999-999999999999"

-- The area reaches this far from where the player stands to the west, south, east and north.
local function area(west, south, east, north)
    local st = stage.state
    stage.net("radar:you", ME)
    stage.net("live:set", ME .. "|mode|pvp")
    stage.net("live:set", ME .. "|area|أوشن بيتش")
    stage.net("pvp:zone", string.format("%.1f|%.1f|%.1f|%.1f|أوشن بيتش", st.x - west, st.y - south, st.x + east, st.y + north))
end

-- What was drawn in the next frame: how many shapes and texts, and whether `what` was one of the texts.
local function drawn(what)
    local count, found, before = 0, false, {}
    for _, name in ipairs({ "draw_rect", "draw_gradient", "draw_poly", "draw_line", "draw_text" }) do
        before[name] = ui[name]
        ui[name] = before[name] and function(first, ...)
            count = count + 1
            found = found or (what and name == "draw_text" and first:gsub("\226\128[\143\170-\172]", ""):find(what, 1, true) ~= nil)
            return before[name](first, ...)
        end
    end
    stage.step(1)
    for name, draw in pairs(before) do
        ui[name] = draw
    end
    return found, count
end

-- In the world and in PvP, up to the frame in which the page opens by itself.
local function into_pvp(kept)
    stage.into_world("pvp")
    area(400, 400, 400, 400)
    stage.wait(6500)
    stage.net("pvp:loadouts", kept)
    while rfo_ui.page_open ~= "loadout" do
        stage.step(1)
    end
end

-- The middle of a row of the slots and of the weapons.
local function slot(row) return 0.200, 0.1722 + (row - 0.5) * 0.041 end
local function gun(row) return 0.200, 0.3842 + (row - 0.5) * 0.036 end

scene("loadout", function()
    into_pvp()
    stage.shot("loadout-opening")
    stage.wait(600)
    stage.shot("loadout")
    -- The third one is next to the first of the other end; a slot may stay empty.
    stage.tap(DOWN)
    stage.tap(X)
    stage.wait(300)
    stage.shot("loadout-nothing")
    stage.tap(LEFT)
    assert(drawn("Shrewsbury Hobo"))
    stage.wait(300)
    stage.shot("loadout-second-page")
    -- Another kind of weapon: nothing is taken until one of them is.
    stage.tap(UP)
    stage.keys[E] = true
    stage.step(1)
    stage.shot("loadout-turning")
    stage.keys[E] = nil
    stage.wait(300)
    assert(drawn("رشاشات خفيفة") and drawn("Duke 556"))
    stage.shot("loadout-other-kind")
    stage.tap(RIGHT)
    assert(drawn("AdB PD-90"))
    stage.tap(Q)
    assert(drawn("رشاشات هجومية"))
    stage.tap(THREE)
    assert(drawn("AdB M350"))
    stage.wait(300)
    stage.shot("loadout-third")
    stage.keys[ENTER] = true
    stage.step(1)
    stage.shot("loadout-closing-1")
    stage.shot("loadout-closing-2")
    stage.keys[ENTER] = nil
    assert(stage.last_sent("pvp:save_loadouts")
        == "3;78F78BAD|F6A49C8C|63701876|C4E9D4ED;5EA6E528|A4C51AAE|5875B5DC|F6F083A9;D1882243|218CBD7D|29EB8AE0|13A8DC79")
    local _, lent = stage.called("set_loadout")
    assert(#lent[1] == 4 and lent[1][1].hash == 0xD1882243 and not rfo_ui.page_open)
    stage.bag = 0x218CBD7D
    stage.wait(4000)
    stage.shot("loadout-bag")
    -- The dodge: only while aiming, once for a press, and not again right away.
    local SPACE = 0x20
    stage.tap(SPACE)
    assert(stage.called("dodge") == 0)
    stage.state.aiming = true
    stage.tap(SPACE)
    assert(stage.called("dodge") == 1)
    stage.tap(SPACE)
    assert(stage.called("dodge") == 1)
    stage.wait(2100)
    stage.keys[SPACE] = true
    stage.wait(3000)
    assert(stage.called("dodge") == 2)
    -- The same press goes on: neither the end of aiming nor aiming anew makes it a new one, for us or for the game.
    stage.state.aiming = false
    stage.wait(300)
    assert(stage.blocked(SPACE), "still kept from the game")
    stage.state.aiming = true
    stage.wait(3000)
    assert(stage.called("dodge") == 2)
    stage.keys[SPACE] = nil
    stage.state.aiming = false
    stage.wait(300)
    assert(not stage.blocked(SPACE))
    -- Pressed before aiming.
    stage.keys[SPACE] = true
    stage.wait(300)
    assert(not stage.blocked(SPACE))
    stage.state.aiming = true
    stage.wait(300)
    assert(stage.called("dodge") == 2)
    stage.keys[SPACE] = nil
    stage.state.aiming = false
end)

scene("loadout-mouse", function()
    into_pvp(KEPT)
    stage.wait(300)
    -- A tab, a slot, a weapon, the kinds, and nothing at all.
    stage.click(0.240, 0.144)
    stage.click(slot(2))
    stage.click(gun(3))
    assert(drawn("Girardi AZ1200"))
    stage.click(slot(1))
    stage.click(0.274, 0.360)
    stage.click(0.274, 0.360)
    assert(drawn("رشاشات ثقيلة"))
    stage.click(0.028, 0.360)
    stage.click(gun(7))
    assert(drawn("Wortham W-10"))
    stage.click(slot(4))
    stage.click(0.080, 0.771)
    stage.pointer = { 0.200, 0.471, 0, 0 }
    stage.wait(300)
    stage.shot("loadout-mouse")
    stage.click(0.210, 0.771)
    assert(stage.last_sent("pvp:save_loadouts")
        == "1;241C85A2|2E40179C|63701876|-;5EA6E528|DD26FA33|5875B5DC|-;D1882243|218CBD7D|29EB8AE0|13A8DC79")
    local _, lent = stage.called("set_loadout")
    assert(#lent[1] == 3)
end)

-- Opened again later: friends come and go meanwhile, and Esc changes nothing.
scene("loadout-friends", function()
    into_pvp(KEPT)
    stage.wait(300)
    stage.tap(ENTER)
    assert(not stage.last_sent("pvp:save_loadouts"), "nothing is new")
    stage.wait(5000)
    assert(_rfo_open_loadout())
    stage.wait(300)
    assert(drawn("معك 1"))
    -- Someone far off, whose area only has the same name.
    stage.net("live:set", stage.peers[3].id .. "|area|أوشن بيتش")
    stage.wait(100)
    assert(drawn("معك 1"))
    stage.peers[2].name, stage.peers[3].name = "Abdulrahman Al-Mutairi 2007", "عبدالعزيز بن عبدالمحسن"
    stage.peers[3].x, stage.peers[3].y = stage.state.x + 30.0, stage.state.y
    stage.net("live:set", stage.peers[2].id .. "|mode|pvp")
    stage.wait(100)
    assert(drawn("معك 3"))
    stage.shot("loadout-friends")
    stage.peers = {}
    stage.tap(TWO)
    stage.tap(DOWN)
    stage.tap(X)
    stage.wait(100)
    assert(drawn("معك 0"))
    stage.shot("loadout-alone")
    local lent = stage.called("set_loadout")
    stage.tap(ESC)
    assert(not rfo_ui.page_open and not stage.last_sent("pvp:save_loadouts") and stage.called("set_loadout") == lent)
    _rfo_open_loadout()
    stage.wait(100)
    assert(drawn("Mason & Keen Shortstraw"), "it is as it was")
    -- The game takes everyone out of a page they cannot use.
    stage.state.downed = true
    stage.step(1)
    assert(not rfo_ui.page_open)
end)

-- The world as the game's camera sees it from behind the player, who looks along `yaw` and `down`.
local function camera(yaw, down)
    local sin_p, cos_p = math.sin(math.rad(-down)), math.cos(math.rad(-down))
    local sin_y, cos_y = math.sin(math.rad(yaw)), math.cos(math.rad(yaw))
    local tall = math.tan(math.rad(25))
    game.on_screen = function(places)
        local st, out = stage.state, {}
        local cx, cy, cz = st.x + 4.0 * sin_y, st.y - 4.0 * cos_y, st.z + 1.4
        for i = 1, #places, 3 do
            local dx, dy, dz = places[i] - cx, places[i + 1] - cy, places[i + 2] - cz
            local depth = -dx * sin_y * cos_p + dy * cos_y * cos_p + dz * sin_p
            local right, up = dx * cos_y + dy * sin_y, dx * sin_y * sin_p - dy * cos_y * sin_p + dz * cos_p
            out[#out + 1] = depth > 0.25
                and { 0.5 + 0.5 * right / (depth * tall * 16 / 9), 0.5 - 0.5 * up / (depth * tall) } or false
        end
        return out
    end
end

-- A mission of the story and PvP do not go together. One that ran before PvP began changes nothing.
scene("mission-in-pvp", function()
    -- How often the server is asked for the story while a mission begins or ends.
    local function asked(mission)
        local n = 0
        for _, e in ipairs(stage.sent) do
            n = n - (e[1] == "char:arrive" and 1 or 0)
        end
        stage.state.on_mission = mission
        stage.wait(300)
        for _, e in ipairs(stage.sent) do
            n = n + (e[1] == "char:arrive" and 1 or 0)
        end
        return n
    end
    stage.state.on_mission = true
    stage.into_world("pvp")
    assert(asked(true) == 0 and asked(false) == 0)
    assert(asked(true) == 1 and stage.last_sent("char:arrive") == "story|here")
    stage.net("char:go", "story")
    stage.shot("mission-in-pvp")
    assert(asked(false) == 0 and asked(true) == 0, "in the story a mission is nothing special")
end)

scene("fence", function()
    stage.into_world("pvp")
    stage.peers[1].y = stage.state.y - 20.0
    camera(0, 10)
    area(300, 300, 300, 300)
    stage.step(2)
    stage.shot("fence-announced")
    stage.wait(7000)
    local _, without = drawn()
    area(300, 300, 300, 22)
    stage.wait(7000)
    local near, with = drawn("هنا تنتهي")
    assert(not near and with > without and with < without + 60, with - without)
    stage.shot("fence-ahead")
    area(300, 300, 9, 14)
    stage.wait(7000)
    stage.shot("fence-corner")
    -- The message comes at twelve metres, and goes again.
    area(300, 300, 300, 6)
    stage.step(1)
    stage.shot("fence-plate-coming")
    stage.wait(7000)
    assert(drawn("هنا تنتهي") and drawn("أوشن بيتش • معك 1") and drawn("2 يقاتلون"), "both say the same")
    stage.shot("fence-close")
    -- Messages stand above it, however many there are.
    local function heights(what)
        local found, draw = {}, ui.draw_text
        ui.draw_text = function(s, x, y, ...)
            if s:gsub("\226\128[\143\170-\172]", ""):find(what, 1, true) then
                found[#found + 1] = y
            end
            return draw(s, x, y, ...)
        end
        stage.step(1)
        ui.draw_text = draw
        return found
    end
    local alone = heights("هنا تنتهي")[1]
    for i = 1, 3 do
        rfo_ui.toast("three" .. i, "رسالة رقم " .. i, "info", 3000)
    end
    stage.wait(600)
    local plate, lowest = heights("هنا تنتهي")[1], math.max(table.unpack(heights("رسالة رقم")))
    assert(plate > lowest + 0.020 and plate > alone, plate .. " " .. lowest)
    stage.shot("fence-messages")
    stage.wait(4000)
    assert(math.abs(heights("هنا تنتهي")[1] - alone) < 0.001, "back in its place")
    area(300, 300, 300, 30)
    stage.step(1)
    stage.shot("fence-plate-going")
    stage.wait(300)
    assert(not drawn("هنا تنتهي"))
    camera(-60, 10)
    area(300, 300, 300, 9)
    stage.wait(7000)
    stage.shot("fence-side")
    camera(0, 10)
    area(300, 300, 300, -4)
    stage.wait(7000)
    assert(drawn("خارج منطقة"))
    stage.shot("fence-outside")
    stage.net("pvp:back", "-6320|3880|18")
    stage.wait(300)
    stage.shot("fence-brought-back")
    stage.state.speed_kmh, stage.state.in_vehicle = 140.0, true
    area(300, 300, 300, 90)
    stage.wait(7000)
    stage.shot("fence-at-speed")
    local _, fast = drawn()
    -- No other mode has one: nothing more is drawn than with an area far away. Both at once, the rest of the screen changes.
    rfo_ui.toast = function() end
    stage.net("pvp:zone", "")
    stage.wait(300)
    local _, none = drawn()
    area(300, 300, 300, 300)
    stage.wait(300)
    assert(none < fast and select(2, drawn()) == none)
end)

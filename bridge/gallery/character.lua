-- bridge/gallery/character.lua
-- The character page and the design page: one after the other as on the way in, and opened again later.

local LEFT, UP, RIGHT, DOWN, ENTER, SPACE, BACK, ESC, F9 = 0x25, 0x26, 0x27, 0x28, 0x0D, 0x20, 0x08, 0x1B, 0x78
local PGUP, PGDN, A, D, E, Q, R, X = 0x21, 0x22, 0x41, 0x44, 0x45, 0x51, 0x52, 0x58
local JASON, LUCIA, PILOT = "جيسون (Jason - بطل القصة)", "لوسيا (Lucia - بطلة القصة)", "كابتن طيار"

-- The clothes as the game sorts them: { part, styles, style worn, colours, colour worn, may be nothing }.
local function wardrobe(more)
    local slots = {}
    for i, s in ipairs({
        { "hair", 46, 12, 9, 3, false }, { "beard", 38, 0, 0, 0, true }, { "hat", 112, 0, 0, 0, true },
        { "glasses", 64, 7, 5, 2, true }, { "mask", 21, 0, 0, 0, true }, { "top", 214, 131, 12, 10, false },
        { "jacket", 97, 0, 0, 0, true }, { "bottom", 143, 58, 8, 4, false }, { "shoes", 88, 3, 1, 1, false },
        { "gloves", 14, 0, 0, 0, true }, { "watch", 33, 21, 2, 1, true }, { "bag", 19, 0, 0, 0, true }, more,
    }) do
        slots[i] = { id = s[1], styles = s[2], style = s[3], colors = s[4], color = s[5], removable = s[6] }
    end
    return slots
end

-- A friend takes a character, as the server tells everyone.
local function plays(peer, who)
    stage.net("live:set", stage.peers[peer].id .. "|char|" .. who)
end

-- Whether a text with `what` in it is drawn in the next frame.
local function shows(what)
    local found, draw = false, ui.draw_text
    ui.draw_text = function(s, ...)
        found = found or s:gsub("\226\128[\143\170-\172]", ""):find(what, 1, true) ~= nil
        return draw(s, ...)
    end
    stage.step(1)
    ui.draw_text = draw
    return found
end

-- Through the arrival screen, up to the frame in which the character page appears.
local function arrive(mode)
    stage.wait(300)
    stage.tap(ENTER)
    stage.net("char:go", mode or "story")
    stage.net("live:all", stage.facts)
    stage.step(1)
    while rfo_ui.arrival_open do
        stage.step(1)
    end
end

-- The middle of a row of the character page and of the design page.
local function person(row) return 0.150, 0.1182 + (row - 0.5) * 0.044 end
local function part(row) return 0.1482 + (row - 0.5) * 0.040 end

scene("character", function()
    stage.wardrobe = wardrobe()
    arrive()
    stage.shot("character-opening")
    plays(1, PILOT)
    plays(2, LUCIA)
    stage.wait(6000)
    stage.shot("character")
    -- Two friends change while the page is open.
    stage.tap(DOWN)
    assert(shows("يلعب بها الآن: عادل"))
    plays(2, PILOT)
    plays(3, PILOT)
    stage.wait(100)
    assert(shows("ما أحد من أصدقائك يلعب بها الآن"))
    for _ = 1, 6 do stage.tap(DOWN) end
    stage.wait(300)
    stage.shot("character-friends")
    assert(shows("Faisal، عادل، Noura_99"))
    -- The next page, and what Space does there.
    stage.tap(DOWN)
    stage.keys[DOWN] = true
    stage.step(1)
    stage.shot("character-turning")
    stage.keys[DOWN] = nil
    stage.step(1)
    stage.tap(DOWN)
    stage.wait(300)
    stage.tap(SPACE)
    assert(select(2, stage.called("set_player_model"))[1] == "0x6BAFD28370729341")
    stage.wait(200)
    stage.shot("character-last-page")
    -- The mouse: moving onto a row chooses it, a click tries it on.
    stage.tap(PGUP)
    stage.pointer = { 0.150, 0.500, 0, 0 }
    stage.step(1)
    stage.click(person(3))
    assert(select(2, stage.called("set_player_model"))[1] == "0xB6A8EC0EA3E41801")
    stage.wait(300)
    stage.pointer = { 0.150, 0.645, 0, 0 }
    stage.wait(200)
    stage.shot("character-mouse")
    stage.click(0.150, 0.645)
    assert(stage.last_sent("char:confirm_spawn") == "0xB6A8EC0EA3E41801|ضابط شرطة فايس سيتي")
end)

scene("character-back", function()
    arrive()
    stage.wait(500)
    stage.tap(BACK)
    assert(rfo_ui.arrival_open, "back to the mode and the place")
    stage.wait(60)
    stage.shot("character-back")
end)

scene("character-again", function()
    stage.into_world()
    stage.peers[1].name = "Abdulrahman Al-Mutairi 2007"
    plays(1, JASON)
    game.set_player_model = function() return false end
    stage.tap(F9)
    stage.wait(400)
    stage.tap(SPACE)
    stage.wait(300)
    stage.shot("character-again")
    stage.keys[ESC] = true
    stage.shot("character-closing-1")
    stage.shot("character-closing-2")
    stage.keys[ESC] = nil
    stage.wait(300)
    assert(not rfo_ui.selector_open and stage.called("set_char_freeze") > 0)
    -- A character that does not load is not the one the friends are told about.
    stage.tap(F9)
    stage.wait(100)
    stage.tap(DOWN)
    stage.tap(ENTER)
    assert(stage.last_sent("char:confirm_spawn") == "0xFBF1DAE41545B75D|" .. JASON)
end)

-- Whoever only looks at the others and leaves the page is who they were, with the same clothes on.
scene("character-cancel", function()
    stage.into_world()
    local before, changes = game.get_player_model(), stage.called("set_player_model")
    local worn = "2|" .. before:sub(3) .. "|01|01|000000010000000200000003"
    game.worn_look = function() return worn end
    stage.tap(F9)
    stage.wait(100)
    stage.tap(ESC)
    stage.wait(1000)
    assert(stage.called("set_player_model") == changes, "nothing was tried on")

    stage.tap(F9)
    stage.wait(100)
    stage.tap(DOWN)
    stage.tap(SPACE)
    stage.tap(DOWN)
    stage.tap(SPACE)
    assert(game.get_player_model() ~= before)
    game.worn_look = function() return "2|0000000000000001|01|01|000000040000000200000003" end
    stage.shot("character-cancel")
    stage.tap(ESC)
    stage.wait(1000)
    assert(game.get_player_model() == before, "back to who they were")
    assert(select(2, stage.called("wardrobe_put_on"))[1] == worn)
    assert(not stage.last_sent("char:confirm_spawn"):find("0xB6A8EC0EA3E41801", 1, true))

    -- A death closes the page as well. Nobody changes while they lie there.
    -- What the bridge knows of their clothes is about somebody else this time, and what was put on last no longer
    -- counts.
    stage.wait(5000)
    changes = stage.called("set_player_model")
    local dressed = stage.called("wardrobe_put_on")
    stage.tap(F9)
    stage.wait(100)
    stage.tap(DOWN)
    stage.tap(SPACE)
    stage.state.dead = true
    stage.wait(2000)
    assert(stage.called("set_player_model") == changes + 1 and game.get_player_model() ~= before)
    stage.state.dead = false
    stage.wait(6000)
    assert(game.get_player_model() == before and stage.called("wardrobe_put_on") == dressed)

    -- Who takes the character they tried on keeps it.
    stage.tap(F9)
    stage.wait(100)
    stage.tap(DOWN)
    stage.tap(SPACE)
    stage.tap(ENTER)
    stage.wait(3000)
    local chosen = game.get_player_model()
    assert(chosen ~= before)
    -- The same just after a death, before the page has given back who they were.
    stage.tap(ESC)
    stage.wait(200)
    assert(not rfo_ui.selector_open, "the design page came after the choice")
    stage.tap(F9)
    stage.wait(100)
    stage.tap(DOWN)
    stage.tap(SPACE)
    stage.state.dead = true
    stage.wait(300)
    stage.state.dead = false
    stage.step(2)
    stage.tap(F9)
    stage.wait(100)
    stage.tap(ENTER)
    local taken = game.get_player_model()
    stage.wait(6000)
    assert(taken ~= chosen and game.get_player_model() == taken)
end)

scene("design", function()
    stage.wardrobe = wardrobe()
    arrive()
    stage.wait(600)
    stage.keys[ENTER] = true
    for i = 1, 4 do stage.shot("flow-" .. i) end
    stage.keys[ENTER] = nil
    stage.wait(300)
    stage.shot("design-waiting")
    while not shows("رجّع الأول") do end
    stage.shot("design-ready-2")
    stage.wait(5000)
    stage.shot("design")
    local function worn()
        local _, last = stage.called("wardrobe_wear")
        return last and table.concat(last, " ", 1, 3)
    end
    stage.tap(RIGHT)
    assert(worn() == "hair 13 1", worn())
    stage.tap(E)
    assert(worn() == "hair 13 2")
    stage.tap(Q)
    assert(worn() == "hair 13 1")
    -- A part without anything has no colours; one step back from nothing is its last style.
    stage.tap(DOWN)
    stage.tap(LEFT)
    assert(worn() == "beard 38 1")
    stage.tap(X)
    assert(worn() == "beard 0 0")
    stage.wait(300)
    stage.shot("design-nothing")
    -- The mouse: a row, then its arrows for the style and the colour.
    stage.click(0.250, part(6))
    stage.click(0.212, part(6))
    assert(worn() == "top 132 1", worn())
    stage.click(0.124, part(6))
    stage.click(0.094, part(6))
    assert(worn() == "top 131 2", worn())
    stage.click(0.036, part(6))
    assert(worn() == "top 131 1")
    stage.pointer = { 0.250, part(8), 0, 0 }
    stage.wait(300)
    stage.shot("design-mouse")
    -- Dragging beside the panel turns the camera, on it nothing does.
    local function yaw() return select(2, stage.called("sky_cam"))[5] end
    local function drag(x, to)
        stage.pointer = { x, 0.060, 0, 0 }
        stage.step(2)
        stage.pointer[3] = 1
        stage.step(1)
        stage.pointer[1] = to
        stage.step(1)
        stage.pointer[3] = 0
        stage.step(1)
    end
    stage.wait(2000)
    local before = yaw()
    drag(0.120, 0.180)
    assert(math.abs(yaw() - before) < 0.1)
    drag(0.290, 0.390)
    assert(math.abs(yaw() - before + 26.0) < 0.1, yaw() - before)
    -- The buttons: nothing, any, the first again, and the way out.
    stage.click(0.070, part(13) + 0.009)
    assert(worn() == "top 131 1", "this part cannot be nothing")
    local count, wear, frames = stage.called("wardrobe_wear"), game.wardrobe_wear, {}
    game.wardrobe_wear = function(...)
        frames[rfo.now_ms()] = true
        return wear(...)
    end
    stage.click(0.151, part(13) + 0.009)
    stage.wait(400)
    game.wardrobe_wear = wear
    assert(stage.called("wardrobe_wear") > count + 2)
    assert(next(frames) and not next(frames, (next(frames))), "a whole outfit is one change for the game")
    stage.click(0.233, part(13) + 0.009)
    assert(stage.called("wardrobe_undo") == 1)
    stage.click(0.151, part(13) + 0.057)
    assert(stage.last_sent("char:save_look") == "look" and not rfo_ui.page_open)
    stage.shot("design-closing-1")
    stage.shot("design-closing-2")
end)

-- Every part there is, opened from the pause menu, and left without keeping anything.
scene("design-again", function()
    stage.wardrobe = wardrobe({ "dress", 57, 0, 0, 0, true })
    stage.into_world()
    stage.tap(ESC)
    stage.wait(400)
    stage.tap(DOWN)
    stage.tap(DOWN)
    stage.keys[ENTER] = true
    stage.shot("design-over-pause-1")
    stage.shot("design-over-pause-2")
    stage.keys[ENTER] = nil
    stage.wait(1500)
    stage.tap(UP)
    stage.wait(300)
    stage.shot("design-all-parts")
    local undone = stage.called("wardrobe_undo")
    stage.tap(ESC)
    assert(stage.called("wardrobe_undo") == undone + 1 and not stage.last_sent("char:save_look") and not rfo_ui.page_open)
    -- A game that cannot say what it has in the wardrobe.
    stage.wardrobe, stage.wardrobe_why = nil, "no"
    _rfo_open_design()
    stage.wait(1500)
    assert(not rfo_ui.page_open)
end)

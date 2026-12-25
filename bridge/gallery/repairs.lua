-- repairs.lua
-- What the scripts did wrong before the second round of repairs: each scene fails with the scripts from before it.

local DOWN, ENTER, ESC, RIGHT, F7, F9 = 0x28, 0x0D, 0x1B, 0x27, 0x76, 0x78
local MODEL_MS = 7000 -- as in select.lua

-- How many of these events the scripts sent, and how many of them have `part` in their text.
local function sent(event, part)
    local n, with = 0, 0
    for _, e in ipairs(stage.sent) do
        if e[1] == event then
            n = n + 1
            with = with + (part and e[2]:find(part, 1, true) and 1 or 0)
        end
    end
    return n, with
end

-- (1) A mission that begins in PvP has its streets back in the same frame, whatever the server says and when.
scene("repair-mission-world", function()
    stage.into_world("pvp")
    local calls, last = stage.called("empty_world")
    assert(calls > 0 and last[1] == true, "PvP has emptied the world")
    local asked = sent("char:arrive")
    stage.state.on_mission = true
    stage.step(1)
    local n, now = stage.called("empty_world")
    assert(sent("char:arrive") == asked + 1 and stage.last_sent("char:arrive") == "story|here", "the server is asked")
    assert(_rfo_mode == "pvp", "the server has not answered yet")
    assert(n == calls + 1 and now[1] == false, "the world is given back at once")
    -- Once, however long the answer takes; the answer itself says it again.
    stage.wait(3000)
    assert(stage.called("empty_world") == calls + 1 and sent("char:arrive") == asked + 1)
    stage.net("char:go", "story")
    stage.wait(300)
    assert(select(2, stage.called("empty_world"))[1] == false and _rfo_mode == "story")
end)

-- The other side of it: a mission that ran before PvP began leaves the world empty.
scene("repair-mission-before", function()
    stage.state.on_mission = true
    stage.into_world("pvp")
    stage.wait(1000)
    assert(select(2, stage.called("empty_world"))[1] == true)
    stage.state.on_mission = false
    stage.wait(300)
    assert(select(2, stage.called("empty_world"))[1] == true, "its end changes nothing")
end)

-- (2) An arrest has the screen to itself: the design page goes, and what was not saved is taken off.
scene("repair-design-arrest", function()
    stage.into_world("story")
    assert(_rfo_open_design())
    for _ = 1, 400 do
        if stage.shows("رجّع الأول") then break end
    end
    stage.wait(300)
    stage.tap(RIGHT)
    assert(stage.called("wardrobe_wear") > 0, "the page is being used")
    assert(rfo_ui.page_open == "design")
    local undone, off = stage.called("wardrobe_undo"), stage.called("sky_cam_off")
    stage.state.being_arrested = true
    stage.step(1)
    assert(rfo_ui.page_open == nil, "the page stays open during an arrest")
    assert(stage.called("wardrobe_undo") == undone + 1 and stage.called("sky_cam_off") == off + 1)
    assert(select(2, stage.called("set_char_freeze"))[1] == false and not stage.last_sent("char:save_look"))
    stage.wait(1000)
    assert(rfo_ui.page_open == nil and stage.called("wardrobe_undo") == undone + 1, "once")
end)

-- The same while the page still waits for the clothes: nothing was changed, so nothing is taken back.
scene("repair-design-arrest-waiting", function()
    stage.into_world("story")
    game.wardrobe_slots = function() return nil end
    assert(_rfo_open_design())
    stage.wait(300)
    local undone = stage.called("wardrobe_undo")
    stage.state.being_arrested = true
    stage.step(1)
    assert(rfo_ui.page_open == nil, "the page stays open during an arrest")
    assert(stage.called("wardrobe_undo") == undone)
end)

-- Into the world with the arrival page opened again from the menu.
local function arrival_again()
    stage.into_world("story")
    _rfo_open_arrival(false)
    stage.wait(500)
    assert(rfo_ui.arrival_open)
end

local function close_arrival()
    stage.tap(ESC)
    assert(not rfo_ui.arrival_open, "Esc closes the page")
end

-- (3) The key held while the page goes away was pressed under the page.
scene("repair-meetup-held", function()
    arrival_again()
    stage.keys[F7] = true
    stage.wait(300)
    assert(sent("radar:request_meetup") == 0, "nothing under the page")
    close_arrival()
    stage.wait(500)
    assert(sent("radar:request_meetup") == 0, "it goes off after the page has closed")
    stage.keys[F7] = nil
    stage.wait(200)
    stage.tap(F7)
    assert(sent("radar:request_meetup") == 1, "a new press counts")
end)

-- A tap under the page, with a bridge that keeps a press until somebody reads it (0.2.9, lib.rs lua_is_key_down).
scene("repair-meetup-tapped", function()
    local latch = {}
    input.is_key_down = function(vk)
        local seen = stage.keys[vk] == true or latch[vk] == true
        latch[vk] = nil
        return seen
    end
    arrival_again()
    latch[F7] = true
    stage.tap(F7)
    stage.wait(300)
    assert(sent("radar:request_meetup") == 0, "nothing under the page")
    close_arrival()
    stage.wait(500)
    assert(sent("radar:request_meetup") == 0, "it goes off after the page has closed")
    latch[F7] = true
    stage.wait(100)
    assert(sent("radar:request_meetup") == 1, "a new tap counts")
end)

-- (4) Somebody dies right after choosing. The character loads only when they stand again, and until then the others
-- are not told that it did not.
local function chosen_then(out)
    stage.into_world("story")
    local real, before, wish = game.set_player_model, game.get_player_model(), nil
    game.set_player_model = function(m) wish = m return true end
    stage.tap(F9)
    stage.wait(100)
    stage.tap(DOWN)
    stage.tap(ENTER)
    assert(wish and wish ~= before and game.get_player_model() == before, "chosen, not loaded")
    assert(stage.last_sent("char:confirm_spawn"):find(wish, 1, true))
    stage.wait(1000)
    stage.state[out] = true
    stage.wait(MODEL_MS + 5000)
    assert(select(2, sent("char:confirm_spawn", "|fix")) == 0, "the wait counted while " .. out)
    stage.state[out] = false
    stage.wait(3000)
    assert(select(2, sent("char:confirm_spawn", "|fix")) == 0, "the wait begins again afterwards")
    return real, wish, before
end

scene("repair-chosen-dead", function()
    local real, wish = chosen_then("dead")
    real(wish)
    stage.wait(MODEL_MS + 3000)
    assert(select(2, sent("char:confirm_spawn", "|fix")) == 0, "it loaded after all")
end)

scene("repair-chosen-downed", function()
    local _, _, before = chosen_then("downed")
    -- One that never loads is still put right, a whole wait after the player is back.
    stage.wait(MODEL_MS)
    assert(select(2, sent("char:confirm_spawn", "|fix")) == 1, "the others learn who is really there")
    assert(stage.last_sent("char:confirm_spawn"):find(before, 1, true) == 1)
end)

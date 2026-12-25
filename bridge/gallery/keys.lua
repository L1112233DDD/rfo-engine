-- bridge/gallery/keys.lua
-- The page that changes the shortcut keys.

local ESC, UP, DOWN, ENTER = 0x1B, 0x26, 0x28, 0x0D
local K, V, F9 = 0x4B, 0x56, 0x78

local function saved(what)
    return (stage.last_sent("keys:save") or ""):find(what, 1, true) ~= nil
end

scene("keys", function()
    stage.into_world()
    _G._rfo_open_keys()
    stage.wait(400)
    stage.shot("keys")
    -- The question, given up with Esc, which leaves the page open.
    stage.tap(DOWN)
    stage.tap(ENTER)
    stage.wait(200)
    assert(stage.shows("...") and stage.shows("اضغط الزر الجديد"))
    stage.shot("keys-waiting")
    stage.tap(ESC)
    assert(not stage.shows("...") and rfo_ui.page_open == "keys" and not stage.last_sent("keys:save"))
    -- A key the game uses too, a free one, and one that belongs to another action.
    stage.tap(ENTER)
    stage.tap(V)
    assert(saved("emote=86;") and stage.shows("اللعبة تستخدمه"))
    stage.shot("keys-game")
    stage.tap(DOWN)
    stage.tap(ENTER)
    stage.tap(K)
    assert(saved("swap_gun=75;"))
    stage.tap(DOWN)
    stage.tap(DOWN)
    stage.tap(ENTER)
    stage.tap(F9)
    assert(saved("meetup=120;") and saved("character=118;"))
    stage.wait(200)
    stage.shot("keys-changed")
end)

scene("keys-end", function()
    stage.into_world()
    stage.net("keys:saved", "character=75;emote=86;")
    _G._rfo_open_keys()
    stage.wait(200)
    assert(stage.shows("كان F9"))
    stage.tap(UP)
    stage.tap(UP)
    stage.wait(200)
    stage.shot("keys-reset")
    stage.tap(ENTER)
    assert(saved("character=120;") and saved("emote=116;") and not stage.shows("كان F9"))
    stage.tap(DOWN)
    stage.wait(3000)
    stage.shot("keys-last")
    stage.tap(ENTER)
    assert(stage.called("open_game_menu") == 1 and not rfo_ui.page_open)
    -- With the mouse: a click on a row asks, the right button goes back.
    _G._rfo_open_keys()
    stage.click(0.200, 0.219 + 0.042)
    assert(stage.shows("..."))
    stage.click(0.200, 0.219, 2)
    assert(not stage.shows("...") and rfo_ui.page_open == "keys")
    stage.click(0.200, 0.219, 2)
    assert(not rfo_ui.page_open)
end)

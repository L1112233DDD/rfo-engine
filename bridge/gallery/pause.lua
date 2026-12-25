-- bridge/gallery/pause.lua
-- The pause menu and its list of servers.

local ESC, UP, DOWN, ENTER = 0x1B, 0x26, 0x28, 0x0D

scene("pause", function()
    stage.into_world()
    stage.tap(ESC)
    stage.wait(60)
    stage.shot("pause-opening")
    stage.wait(400)
    stage.shot("pause")
    stage.tap(DOWN)
    stage.keys[DOWN] = true
    stage.step(2)
    stage.shot("pause-sliding")
    stage.keys[DOWN] = nil
    stage.wait(300)
    stage.shot("pause-third")
    -- The row before the last one is the list of servers.
    for _ = 1, 4 do
        stage.tap(UP)
    end
    stage.tap(ENTER)
    stage.wait(40)
    stage.shot("pause-turning")
    stage.wait(400)
    stage.shot("pause-other")
    stage.tap(DOWN)
    stage.tap(ENTER)
    assert(stage.called("switch_server") == 0, "it asks first")
    stage.wait(200)
    stage.shot("pause-other-sure")
    stage.tap(ENTER)
    local _, what = stage.called("switch_server")
    assert(what and what[1] == "two.example.com:30120")
end)

-- The click on a row is used up by it: what lies under the pointer on the page it opens is a friend's row.
scene("pause-to-voice", function()
    stage.into_world()
    stage.tap(ESC)
    stage.wait(300)
    stage.click(0.150, 0.1922 + 6.5 * 0.045)
    assert(rfo_ui.page_open == "voice", "the seventh row is the microphone")
    stage.wait(300)
    assert(stage.called("mic_mute") == 0 and not stage.last_sent("voice:save"), "nobody was muted by that click")
    stage.click(0.150, 0.1922 + 6.5 * 0.045)
    assert(stage.called("mic_mute") == 1, "the next one is meant for them")
end)

scene("pause-live", function()
    stage.into_world()
    stage.tap(ESC)
    stage.wait(400)
    -- A friend changes the mode while the menu is open.
    stage.net("live:set", stage.peers[2].id .. "|mode|pvp")
    stage.net("live:set", stage.peers[3].id .. "|state")
    stage.net("live:gone", stage.peers[1].id)
    table.remove(stage.peers, 1)
    stage.wait(200)
    stage.shot("pause-live")
end)

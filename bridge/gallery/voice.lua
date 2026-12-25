-- bridge/gallery/voice.lua
-- The page of the microphone and the signs of who is talking.

local ESC, UP, DOWN, LEFT, RIGHT, ENTER = 0x1B, 0x26, 0x28, 0x25, 0x27, 0x0D
-- The arrows of a setting (row 1 to 3), and a friend's row.
local LEFT_X, RIGHT_X, FIRST_Y, ROW_H = 0.040, 0.138, 0.219, 0.042

local function saved()
    return stage.last_sent("voice:save")
end

scene("voice", function()
    stage.into_world()
    _G._rfo_open_voice()
    stage.mic_level = 0.45
    stage.step(2)
    stage.shot("voice-opening")
    stage.wait(400)
    stage.shot("voice")
    -- By the keys, and by the arrows of the setting itself.
    stage.tap(RIGHT)
    assert(saved() == "mode=open;to=all;volume=100;", saved())
    stage.click(LEFT_X, FIRST_Y)
    assert(saved() == "mode=key;to=all;volume=100;", saved())
    stage.click(RIGHT_X, FIRST_Y + ROW_H)
    assert(saved() == "mode=key;to=near;volume=100;", saved())
    stage.click(LEFT_X, FIRST_Y + 2 * ROW_H)
    stage.click(LEFT_X, FIRST_Y + 2 * ROW_H)
    assert(saved() == "mode=key;to=near;volume=80;", saved())
    local _, set = stage.called("mic_set")
    assert(set[1] == false and set[2] == true and set[3] == 80)
    stage.wait(200)
    stage.shot("voice-changed")
    -- The same settings changed on the phone meanwhile.
    stage.net("voice:saved", "mode=off;to=all;volume=200;")
    stage.step(2)
    assert(stage.shows("200%") and stage.shows("مايكك مقفل"))
    stage.shot("voice-off")
    stage.tap(ESC)
    assert(not rfo_ui.page_open and not stage.shows("مين يسمعني"))
end)

scene("voice-friends", function()
    stage.into_world()
    _G._rfo_open_voice()
    stage.mic_level = 0.8
    stage.wait(200)
    for _ = 1, 4 do
        stage.tap(DOWN)
    end
    -- The second friend, who stays selected when the first one leaves.
    local first, second = stage.peers[1].id, stage.peers[2].id
    stage.tap(ENTER)
    local _, muted = stage.called("mic_mute")
    assert(muted[1] == second and muted[2] == true)
    stage.speaking = { { id = first, level = 0.7 } }
    stage.wait(300)
    stage.shot("voice-friends")
    table.remove(stage.peers, 1)
    stage.speaking = {}
    stage.step(2)
    stage.shot("voice-friend-left")
    stage.tap(ENTER)
    _, muted = stage.called("mic_mute")
    assert(muted[1] == second and muted[2] == false)
    -- The first friend in the list now, with the mouse.
    stage.click(0.200, FIRST_Y + 4 * ROW_H)
    _, muted = stage.called("mic_mute")
    assert(muted[1] == second and muted[2] == true)
    -- He leaves and comes back, as somebody new for the bridge.
    local back = stage.peers[1]
    table.remove(stage.peers, 1)
    stage.step(5)
    local times = stage.called("mic_mute")
    back.id = "44444444-4444-4444-8444-444444444444"
    table.insert(stage.peers, back)
    stage.step(5)
    local again, last = stage.called("mic_mute")
    assert(again == times + 1 and last[1] == back.id and last[2] == true, "still not to be heard")
    assert(_G._rfo_voice_mute(back.id) and not _G._rfo_voice_mute(stage.peers[1].id))
end)

scene("voice-many", function()
    stage.into_world()
    for i = 1, 8 do
        stage.peers[#stage.peers + 1] = { id = "many-" .. i, name = i == 1 and "أبو عبدالرحمن بن محمد العتيبي الثاني عشر" or "Player_" .. i,
            x = -6300.0, y = 3890.0, z = 18.0, heading = 0.0, health = 100.0, in_vehicle = false, ping_ms = 40, model_hash = "0x1" }
    end
    stage.mic_trouble = "blocked"
    _G._rfo_open_voice()
    stage.speaking = { { id = "many-1", level = 1.0 } }
    stage.wait(200)
    stage.tap(UP)
    stage.wait(400)
    stage.shot("voice-many")
    assert(stage.shows("صفحة 2 من 2") and stage.shows("Player_8") and not stage.shows("Player_4"))
    stage.tap(DOWN)
    assert(stage.shows("صفحة 1 من 2"))
    -- The wheel goes on from there, over the end of the page.
    stage.pointer = { 0.600, 0.500, 0, 0 }
    stage.step(2)
    stage.pointer[4] = -120 * 12
    stage.wait(400)
    stage.shot("voice-many-wheel")
    assert(stage.shows("صفحة 2 من 2"))
    stage.pointer = nil
    stage.mic_trouble = "no_udp"
    stage.speaking, stage.peers = {}, {}
    stage.wait(400)
    stage.shot("voice-alone")
end)

scene("voice-signs", function()
    stage.into_world()
    local B = 0x42
    stage.mic_trouble = "no_device"
    stage.tap(B)
    assert(stage.shows("ما لقيت مايك"))
    stage.mic_trouble = ""
    stage.wait(6000)
    local first, second, third = stage.peers[1].id, stage.peers[2].id, stage.peers[3].id
    stage.speaking = { { id = second, level = 0.2 }, { id = first, level = 0.7 } }
    stage.mic_level, stage.mic_sending = 0.5, true
    stage.wait(400)
    stage.shot("voice-signs")
    -- Who goes on talking keeps the place, whatever the order the bridge lists them in.
    stage.speaking = { { id = third, level = 0.9 }, { id = first, level = 0.5 } }
    stage.mic_sending = false
    stage.wait(400)
    stage.shot("voice-signs-after")
end)

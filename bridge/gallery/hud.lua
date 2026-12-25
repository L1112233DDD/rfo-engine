-- bridge/gallery/hud.lua
-- What is on the screen while playing: the list of friends, the story or the PvP area under it, the kill feed, the
-- countdown after a death, the greeting.

local ESC = 0x1B
local BEACH = "أوشن بيتش"

-- In PvP the server also says where the area ends, and the game announces it for a while.
local function into_world(mode, area)
    stage.into_world(mode)
    stage.net("pvp:state", mode == "pvp" and "1" or "0")
    if area then
        local at = stage.state
        stage.net("pvp:zone", string.format("%.1f|%.1f|%.1f|%.1f|%s", at.x - 400, at.y - 400, at.x + 400, at.y + 400, area))
        stage.wait(7000)
    end
end

local function story(is_leader, leader, objective)
    stage.net("coop:state", string.format("%d|%s|0x80375723|0x80375723|12|%s|18|20|0|0|0|0|0", is_leader and 1 or 0, leader, objective))
end

local function friend(n, name, mode, x)
    local id = string.format("%08d-0000-4000-8000-000000000000", n)
    stage.peers[#stage.peers + 1] = { id = id, name = name, x = x or -6400.0, y = 3890.0, z = 18.0, heading = 0.0, health = 100.0,
        in_vehicle = false, ping_ms = 55, model_hash = "0x0000000000000001" }
    stage.net("live:set", id .. "|mode|" .. mode)
    return id
end

scene("hud-story", function()
    into_world("story")

    story(false, "عادل", "وصّل السيارة إلى المرسى قبل لا يوصلون الشرطة")
    stage.speaking = { { id = stage.peers[1].id, level = 0.6 } }
    stage.wait(600)
    stage.shot("hud-story")
    -- Somebody comes: the list grows by a row and pushes the story down.
    friend(4, "سلطان", "story", -6330.0)
    stage.step(3)
    stage.shot("hud-story-joining")
    stage.wait(400)
    stage.shot("hud-story-joined")
    -- Another one leaves: those below move up.
    stage.net("live:gone", stage.peers[1].id)
    table.remove(stage.peers, 1)
    stage.step(3)
    stage.shot("hud-story-leaving")
    -- After a while only what is needed all the time is left, and the pause menu brings the keys back.
    stage.speaking = {}
    stage.wait(41000)
    assert(not stage.shows("مزامنة المهمة") and not stage.shows("انتقال لصديق"))
    stage.shot("hud-story-small")
    stage.tap(ESC)
    stage.wait(400)
    assert(stage.shows("مزامنة المهمة") and stage.shows("انتقال لصديق"))
    stage.shot("hud-story-pause")
end)

-- The leader reads whether their progress is kept: not while they wear another body than the story's two.
scene("hud-story-saves", function()
    stage.peers = {}
    into_world("story")
    story(true, "Host", "")
    game.set_player_model("0x6B13B6B43F959856")
    stage.wait(600)
    assert(stage.shows("تقدمك ينحفظ") and not stage.shows("الحفظ موقف"))
    stage.shot("hud-story-saves")
    game.set_player_model("0xB6A8EC0EA3E41801")
    stage.wait(300)
    assert(stage.shows("الحفظ موقف مع هالشخصية") and not stage.shows("تقدمك ينحفظ"))
    stage.shot("hud-story-saves-held")
    -- A guest's own save is out of reach whatever they wear.
    story(false, "عادل", "")
    stage.wait(300)
    assert(stage.shows("تخزينتك محمية") and not stage.shows("الحفظ موقف"))
end)

scene("hud-story-many", function()
    into_world("story")
    story(true, "Host", "")
    friend(4, "أبو عبدالرحمن بن محمد العتيبي", "pvp", -5000.0)
    stage.net("live:set", stage.peers[4].id .. "|area|بورت غيلهورن")
    friend(5, "The_Longest_Player_Name_1", "story", 0.0)
    stage.peers[5].y = 0.0 -- not in the world yet
    friend(6, "Sami", "story")
    friend(7, "Omar", "story")
    stage.peers[4].in_vehicle, stage.peers[4].health, stage.peers[4].ping_ms = true, 20.0, 240
    stage.wait(600)
    stage.shot("hud-story-many")
end)

scene("hud-story-alone", function()
    stage.peers = {}
    into_world("story")
    stage.wait(400)
    stage.shot("hud-story-alone")
end)

-- Names in other alphabets keep the order of their letters inside an Arabic line.
scene("hud-names", function()
    local RLM, LRE, PDF = "\226\128\143", "\226\128\170", "\226\128\172"
    local function whole(name, line)
        return rfo_ui.bidi(line):find(RLM .. LRE .. name .. PDF .. RLM, 1, true) ~= nil
    end
    for _, name in ipairs({ "José", "Zoë 22", "Ångström_9", "Łukasz W", "Иван 7", "Faisal" }) do
        assert(whole(name, "معك " .. name .. "، عادل"), name)
        assert(whole(name, "رجع «" .. name .. "» و «عادل»"), "the quotes belong to the line: " .. name)
        assert(rfo_ui.bidi(name) == name)
    end
    assert(whole("3", "3 × 4 متر") and whole("4", "3 × 4 متر"), "a sign is no letter")
    into_world("pvp", BEACH)
    for i, name in ipairs({ "José Muñoz", "Zoë", "Łukasz_22" }) do
        stage.net("live:set", friend(i, name, "pvp", stage.state.x + 20) .. "|area|" .. BEACH)
    end
    stage.wait(400)
    stage.shot("hud-names")
end)

scene("hud-pvp", function()
    into_world("pvp", BEACH)
    -- The bridge says that this player may fight, which is not the switch for the whole server.
    stage.pvp = true
    stage.step(1)
    assert(stage.shows("PvP") and not stage.shows("PvP للكل"))
    stage.net("live:set", "*|pvp|1")
    stage.step(1)
    assert(stage.shows("PvP للكل"))
    stage.net("live:set", "*|pvp")
    stage.step(1)
    for _, word in ipairs({ "قصة", "القائد", "مختوم", "مزامنة", "تخزينتك" }) do
        assert(not stage.shows(word), word .. " belongs to the story")
    end
    assert(stage.shows("2 يقاتلون"))
    stage.shot("hud-pvp")
    -- A friend changes to the same area, one leaves it.
    stage.net("live:set", stage.peers[2].id .. "|mode|pvp")
    stage.net("live:set", stage.peers[2].id .. "|area|" .. BEACH)
    stage.step(2)
    assert(stage.shows("3 يقاتلون"))
    stage.shot("hud-pvp-more")
    -- Areas without a name of their own are all called the same: only who is really in this one counts.
    stage.net("live:set", friend(4, "سلطان", "pvp", stage.state.x + 900) .. "|area|" .. BEACH)
    stage.step(2)
    assert(stage.shows("3 يقاتلون"))
    for _, p in ipairs(stage.peers) do
        stage.net("live:set", p.id .. "|mode|story")
    end
    stage.step(2)
    assert(stage.shows("ما فيه غيرك"))
    -- As long as the server has not said which area it is, and out of PvP, where the story has its place again.
    stage.net("pvp:zone", "")
    stage.step(2)
    assert(stage.shows("نحدد منطقتك") and not stage.shows("ما فيه غيرك"))
    stage.shot("hud-pvp-unknown")
    _G._rfo_mode = "story"
    stage.wait(400)
    assert(not stage.shows("نحدد منطقتك") and stage.shows("مختوم"))
end)

scene("hud-feed", function()
    into_world("story")
    stage.wait(35000)
    for _, line in ipairs({
        "Noura_99 طاح\nسقوط من مرتفع", "عادل طاح\nقتال PvP على يد: Faisal", "Faisal مسكته الشرطة",
        "أبو عبدالرحمن بن محمد العتيبي طاح\nحادث مركبة (Karin Previon Custom Racer)", "Sami مات\nغرق في الماء",
    }) do
        stage.net("events:killfeed", line)
        stage.wait(150)
    end
    stage.shot("hud-feed-coming")
    stage.wait(400)
    assert(not stage.shows("سقوط من مرتفع"), "four at most")
    stage.shot("hud-feed")
    stage.wait(6000)
    assert(not stage.shows("غرق في الماء"))
end)

scene("hud-downed", function()
    into_world("pvp", BEACH)
    stage.net("pvp:banner", "سامي دخل طور PvP")
    stage.net("pvp:take_damage", "40|Faisal")
    stage.step(2)
    stage.state.dead = true
    stage.step(1)
    stage.state.dead, stage.state.downed = false, true
    assert(stage.last_sent("events:player_died"):find("|قتال PvP على يد: Faisal", 1, true))
    stage.net("events:downed_ack", "5000|قتال PvP على يد: Faisal")
    stage.net("events:killfeed", "Smsm طاح\nقتال PvP على يد: Faisal")
    stage.step(2)
    stage.shot("hud-downed-coming")
    stage.wait(800)
    stage.shot("hud-downed")
    stage.wait(3000)
    stage.shot("hud-downed-late")
    stage.wait(1200)
    stage.shot("hud-downed-end")
    stage.state.downed = false
    stage.net("events:respawn_now", "1.00|2.00|3.00|أوشن بيتش")
    stage.step(1)
    assert(stage.last_sent("events:player_respawned") == "1.00|2.00|3.00|أوشن بيتش")
    stage.wait(400)
    assert(not stage.shows("ثواني") and stage.shows("رجعت للعب") and stage.called("notify") == 0)
    stage.shot("hud-downed-back")
end)

scene("hud-arrested", function()
    into_world("pvp", BEACH)
    stage.state.being_arrested = true
    stage.step(1)
    stage.state.being_arrested, stage.state.downed = false, true
    stage.net("events:downed_ack", "5000|انتهت المطاردة")
    stage.wait(1500)
    stage.shot("hud-arrested")
end)

scene("hud-story-death", function()
    into_world("story")
    stage.state.dead = true
    stage.wait(300)
    assert(stage.last_sent("events:story_out") == "dead|إصابة قاتلة")
    assert(not stage.last_sent("events:player_died") and not stage.shows("ثواني"), "the story keeps the game's own death")
end)

scene("hud-messages", function()
    local F7 = 0x76
    into_world("story")
    story(false, "عادل", "")
    stage.net("coop:grant_shared_reward", "500|1200|أبو عبدالرحمن بن محمد العتيبي")
    stage.net("radar:toast", "عادل صار بجنبك\nتشوفه على الخريطة")
    stage.wait(400)
    assert(stage.shows("مكافأة المهمة") and stage.shows("تشوفه على الخريطة"))
    stage.shot("hud-messages")
    stage.tap(F7)
    assert(stage.last_sent("radar:request_meetup"))
    stage.net("radar:meetup_coords", "10.0|20.0|3.0|Noura_99")
    stage.state.downed = true
    stage.net("coop:force_sync", "0x80375723|1|2|3|عادل|")
    stage.wait(400)
    local _, to = stage.called("teleport")
    assert(to[1] == 10.0 and to[2] == 20.0 and to[3] == 3.0)
    assert(stage.shows("صرت بجانب") and stage.shows("انتظر لين ترجع للعب"))
    stage.shot("hud-messages-more")
    stage.state.downed, stage.peers = false, {}
    stage.tap(F7)
    story(true, "Smsm", "")
    stage.wait(400)
    assert(stage.shows("ما فيه أحد معك") and stage.shows("أنت قائد القصة"))
    stage.shot("hud-messages-alone")
end)

scene("hud-welcome", function()
    local covered = true
    ui.visible = function() return not covered end
    stage.wait(3000)
    assert(not stage.shows("أهلاً بك"), "nobody sees it under the loading screen")
    covered = false
    stage.wait(400)
    assert(stage.shows("أهلاً بك"))
    stage.shot("hud-welcome")
    stage.ping = 190
    stage.step(2)
    assert(stage.shows("190 ms"), "the ping is always the newest")
    stage.wait(8000)
    assert(not stage.shows("أهلاً بك"), "once")
    stage.connected = false
    stage.wait(200)
    stage.connected = true
    stage.wait(300)
    assert(stage.shows("أهلاً بك"), "and again on the next connection")
end)

-- The SMSM phone. Its pictures are in the phone's own screen (gal.py -p), those of the toasts in the window.

local UP, DOWN, LEFT, RIGHT, ENTER, BACK, ESC = 0x26, 0x28, 0x25, 0x27, 0x0D, 0x08, 0x1B
local FAISAL, ADEL, NOURA = stage.peers[1], stage.peers[2], stage.peers[3]

-- What was written in the last frame, without the marks that keep Latin words in order.
local texts, fresh = {}, {}
local draw_text = ui.draw_text
ui.draw_text = function(s, ...)
    fresh[#fresh + 1] = s:gsub("\xE2\x80[\x8F\xAA-\xAC]", "")
    return draw_text(s, ...)
end
function stage.after()
    texts, fresh = fresh, {}
end

-- A keyboard with a space bar.
local key_text = input.key_text
input.key_text = function(vk)
    return vk == 0x20 and " " or key_text(vk)
end

local function shows(what)
    for _, s in ipairs(texts) do
        if s:find(what, 1, true) then
            return true
        end
    end
    return false
end

local function sent(event)
    local n = 0
    for _, s in ipairs(stage.sent) do
        n = n + (s[1] == event and 1 or 0)
    end
    return n
end

-- The answer to "phone:news": the messages up to number `last`.
local NEWS = {
    "11\tFaisal\tSMSM\t40\tوينك؟ أنا عند الشاطئ",
    "12\tSMSM\tFaisal\t95\tجاي لك الحين",
    "13\tعادل\t\t640\tمين يبي يلعب مهمة البنك؟",
    "14\tNoura_99\tSMSM\t760\tارسل لي مكانك",
    "15\tFaisal\tSMSM\t880\tجيب معك ذخيرة وتعال من الباب الخلفي عشان ما يشوفونك الشرطة",
}
local function news(last, more)
    local lines = { "SMSM", table.unpack(NEWS, 1, last or #NEWS) }
    for _, line in ipairs(more or {}) do
        lines[#lines + 1] = line
    end
    stage.net("phone:messages", table.concat(lines, "\n"))
end

local function start(saved, last)
    stage.into_world()
    assert(stage.last_sent("phone:get") and stage.last_sent("phone:news"))
    stage.net("phone:saved", saved or "theme=sunset;seen=12;")
    news(last)
    stage.wait(100)
end

local function take_out()
    stage.tap(UP)
    stage.phone_open = true
    stage.wait(400)
    assert(rfo_ui.page_open == "phone" and shows("18:24"))
end

local function taps(...)
    for _, vk in ipairs({ ... }) do
        stage.tap(vk)
    end
    stage.wait(300)
end

local function say(text)
    for c in text:gmatch(".") do
        stage.tap(c:byte())
    end
end

scene("phone-home", function()
    start()
    take_out()
    assert(shows("رسائل جديدة") and shows("Faisal: ") and shows("3 معك") and shows("غروب SMSM"))
    stage.shot("phone-home-new")
    stage.tap(LEFT)
    stage.shot("phone-home-glide")
    stage.badges = 2
    taps(DOWN, DOWN, LEFT)
    stage.shot("phone-home-keys")
    -- A message comes while the phone is out, and somebody goes.
    news(5, { "16\tعادل\tSMSM\t1000\tوين رحت؟" })
    stage.peers = { FAISAL, ADEL }
    stage.wait(300)
    assert(shows("عادل: وين رحت؟") and shows("2 معك"))
    stage.shot("phone-home-more")
    stage.tap(ESC)
    assert(stage.called("phone_close") == 1 and rfo_ui.page_open == nil and not shows("الرسائل"))
end)

scene("phone-home-alone", function()
    stage.peers, stage.role, stage.ping = {}, "player", 0
    start("theme=night;seen=99;")
    stage.net("char:go", "pvp")
    take_out()
    assert(not shows("رسائل جديدة") and not shows("الإدارة") and shows("1 في السيرفر"))
    stage.shot("phone-home-alone")
    taps(ENTER)
    stage.shot("phone-messages-alone")
    taps(ESC, LEFT, ENTER)
    assert(shows("ما في أحد غيرك الآن") and not shows("انتقال لصديق"))
    stage.shot("phone-players-alone")
end)

scene("phone-messages", function()
    start()
    take_out()
    taps(ENTER)
    assert(shows("نفس محادثات اللانشر") and shows("عادل: مين يبي") and shows("قبل 2 د"))
    stage.shot("phone-messages")
    -- The light stays on Noura while Adel's conversation goes to the top.
    taps(DOWN, DOWN)
    stage.shot("phone-messages-noura")
    news(5, { "16\tعادل\tSMSM\t1000\tوين رحت؟", "17\tعبدالرحمن بن سعود الحربي\tSMSM\t1001\t" .. ("طيب "):rep(30) })
    stage.step(1)
    stage.shot("phone-messages-moving")
    stage.wait(300)
    stage.shot("phone-messages-more")
    taps(ENTER)
    assert(shows("ارسل لي مكانك") and not shows("وين رحت؟"))
    taps(ESC)
    -- More conversations than there is room for.
    local many = {}
    for i = 1, 14 do
        many[i] = (20 + i) .. "\tلاعب" .. i .. "\tSMSM\t" .. (900 + i) .. "\tهلا"
    end
    news(5, many)
    taps(UP, UP)
    assert(shows("2/2"))
    stage.shot("phone-messages-page")
    taps(ESC, ESC)
end)

scene("phone-thread", function()
    start()
    take_out()
    taps(ENTER, DOWN, ENTER)
    assert(shows("وينك؟") and shows("جاي لك الحين") and shows("PvP • أوشن بيتش"))
    assert(stage.last_sent("phone:save") == "theme=sunset;seen=15;", stage.last_sent("phone:save"))
    stage.shot("phone-thread")
    say("HALA 5")
    stage.wait(100)
    assert(shows("hala 5|") and rfo_ui.typing)
    stage.shot("phone-thread-writing")
    stage.tap(ENTER)
    assert(stage.last_sent("phone:send") == "Faisal\nhala 5" and shows("ينرسل..."))
    stage.shot("phone-thread-sending")
    news(5, { "16\tSMSM\tFaisal\t1000\thala 5" })
    stage.wait(200)
    assert(shows("hala 5") and not shows("ينرسل..."))
    -- His answer is read as soon as it is here, a message from somebody else is not.
    stage.net("launcher:message", "Faisal\nهلا والله")
    local asked = sent("phone:news")
    stage.wait(600)
    assert(sent("phone:news") == asked + 1)
    news(5, { "16\tSMSM\tFaisal\t1000\thala 5", "17\tFaisal\tSMSM\t1001\tهلا والله" })
    stage.step(3)
    stage.shot("phone-thread-gliding")
    assert(stage.last_sent("phone:save") == "theme=sunset;seen=17;")
    news(5, { "16\tSMSM\tFaisal\t1000\thala 5", "17\tFaisal\tSMSM\t1001\tهلا والله", "18\tعادل\tSMSM\t1002\tوينكم",
        "19\tFaisal\tSMSM\t1003\tتعال" })
    stage.wait(200)
    assert(shows("تعال") and not shows("وينكم") and stage.last_sent("phone:save") == "theme=sunset;seen=17;")
    -- Faisal goes to the story, falls, and leaves.
    stage.net("live:set", FAISAL.id .. "|mode|story")
    stage.step(2)
    assert(shows("قصة"))
    stage.net("live:set", FAISAL.id .. "|state|down")
    stage.step(2)
    assert(shows("طايح"))
    stage.peers = { ADEL, NOURA }
    stage.wait(200)
    assert(shows("مو في السيرفر الحين"))
    stage.shot("phone-thread-gone")
    taps(BACK)
    stage.shot("phone-messages-unread")
    taps(ESC)
    assert(shows("رسالة جديدة") and shows("عادل: وينكم"))
end)

scene("phone-thread-refused", function()
    start("theme=ocean;seen=15;")
    take_out()
    taps(ENTER, DOWN, ENTER)
    say(("ABCDEFGHI KLMNOPQRSTU WXYZ "):rep(7))
    stage.wait(100)
    stage.shot("phone-thread-long")
    stage.tap(ENTER)
    stage.net("phone:refused", "too_many")
    stage.wait(200)
    assert(shows("شوي شوي") and shows("|") and not shows("ينرسل..."))
    stage.shot("phone-thread-refused")
    stage.keys[BACK] = true
    stage.wait(14000)
    stage.keys[BACK] = nil
    stage.wait(100)
    assert(shows("اكتب رسالتك..."))
    taps(ESC, ESC, ESC)
    assert(stage.called("phone_close") == 1 and not rfo_ui.typing)
end)

scene("phone-everyone", function()
    news(1, { "12\tSMSM\t\t60\tالسلام عليكم" })
    start("theme=palm;seen=12;")
    take_out()
    taps(ENTER, ENTER)
    assert(shows("الكل") and shows("مين يبي يلعب") and shows("عادل"))
    say("ANA")
    stage.tap(ENTER)
    local more = { "16\tSMSM\t\t1000\tana", "17\tNoura_99\t\t1001\tوأنا بعد، بس أخلص الي بيدي وأجيكم على طول ان شاء الله" }
    news(5, { more[1] })
    stage.wait(200)
    -- A phone that is out asks once, and shows it itself.
    stage.net("launcher:everyone", "Noura_99\nوأنا بعد")
    stage.net("launcher:everyone", "Noura_99\nبس لحظة")
    local asked = sent("phone:news")
    stage.wait(700)
    assert(sent("phone:news") == asked + 1)
    news(5, more)
    stage.wait(300)
    assert(shows("وأنا بعد") and not shows("للكل من"))
    stage.shot("phone-everyone")
    taps(ESC, ESC, ESC)
    stage.phone_open = false
    stage.wait(3000)
    asked = sent("phone:news")
    stage.net("launcher:everyone", "Noura_99\nمستنيتكم عند الشاطئ")
    stage.wait(300)
    assert(shows("مستنيتكم") and shows("للكل من Noura_99"))
    stage.shot("phone-everyone-toast")
    stage.wait(9000)
    assert(sent("phone:news") == asked, "a phone in the pocket asks only for what is for its owner")
    stage.net("launcher:message", "Noura_99\nوينك")
    stage.wait(100)
    assert(sent("phone:news") == asked + 1)
end)

scene("phone-players", function()
    start()
    take_out()
    taps(LEFT, ENTER)
    assert(shows("3 معك في السيرفر") and shows("27 م") and shows("قائد القصة"))
    stage.shot("phone-players")
    stage.tap(ENTER)
    assert(sent("phone:share_spot") == 1)
    stage.net("phone:spot_sent", "2")
    taps(DOWN, DOWN, DOWN)
    assert(shows("وصل مكانك لـ 2"))
    -- Adel is chosen; the light stays on him while the one above him leaves and he himself drives on.
    stage.peers = { ADEL, NOURA }
    stage.net("live:gone", FAISAL.id)
    ADEL.x, ADEL.health, ADEL.in_vehicle = -6320.0, 12.0, false
    stage.net("live:set", ADEL.id .. "|mode|pvp")
    stage.net("live:set", ADEL.id .. "|area|مطار فايس سيتي الدولي")
    stage.wait(300)
    stage.shot("phone-players-changed")
    taps(ENTER)
    assert(shows("عادل") and shows("12%") and shows("71 ms"))
    stage.shot("phone-player")
    taps(DOWN, ENTER)
    local _, muted = stage.called("mic_mute")
    assert(muted[1] == ADEL.id and muted[2] == true and shows("مكتوم"))
    stage.shot("phone-player-muted")
    stage.peers = { NOURA }
    stage.wait(300)
    assert(shows("طلع من السيرفر") and shows("عادل"))
    stage.shot("phone-player-gone")
    taps(ENTER)
    assert(shows("1 معك في السيرفر"))
    NOURA.x, NOURA.y, NOURA.name = 0.0, 0.0, "عبدالرحمن بن سعود الحربي القحطاني"
    stage.net("live:gone", NOURA.id)
    stage.wait(100)
    assert(shows("خارج الماب") and shows("يختار الطور"))
    stage.shot("phone-players-choosing")
    taps(UP)
    stage.tap(ENTER)
    assert(stage.called("phone_close") == 1 and sent("radar:request_meetup") == 1)
end)

scene("phone-players-many", function()
    local all = {}
    for i = 1, 17 do
        all[i] = { id = "p" .. i, name = "Player_" .. i, x = -6326.8 + i * 70, y = 3882.9, z = 18.0, heading = 0.0,
            health = 100.0 - i * 6, in_vehicle = i % 3 == 0, ping_ms = i * 12 }
    end
    stage.peers = all
    start("theme=rose;seen=15;")
    take_out()
    taps(LEFT, ENTER, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN, DOWN)
    assert(shows("1/3"))
    stage.shot("phone-players-many")
    stage.tap(DOWN)
    stage.shot("phone-players-turning")
    stage.wait(300)
    assert(shows("2/3"))
    stage.shot("phone-players-second")
    -- Two with the same name are two rows all the same.
    taps(ESC, LEFT, ENTER)
    all[1].name, all[2].name = "Twin", "Twin"
    taps(DOWN, DOWN, DOWN, DOWN, DOWN, UP, UP, ENTER)
    local _, muted = stage.called("mic_mute")
    assert(muted[1] == "p1", muted[1])
end)

scene("phone-mic", function()
    start("theme=ocean;seen=15;")
    take_out()
    taps(LEFT, LEFT, ENTER)
    stage.mic_level = 0.62
    taps(DOWN)
    assert(shows("مين يسمعني") and shows("استمر ضاغط B"))
    stage.shot("phone-mic")
    taps(RIGHT)
    assert(stage.last_sent("voice:save") == "mode=key;to=near;volume=100;")
    taps(DOWN, DOWN, LEFT)
    assert(stage.called("mic_mute") == 1 and shows("مكتوم"))
    stage.shot("phone-mic-muted")
    stage.mic_trouble = "blocked"
    stage.wait(200)
    assert(shows("المايك مو شغال"))
    stage.shot("phone-mic-blocked")
    taps(ESC)
    assert(shows("مو شغال") and not shows("بالزر"))
    stage.shot("phone-home-blocked")
    taps(ESC)
end)

scene("phone-themes", function()
    start("theme=sunset;seen=15;")
    take_out()
    taps(DOWN, DOWN, DOWN, ENTER)
    assert(shows("غروب SMSM") and shows("وردي") and shows("الحالي"))
    for _, id in ipairs({ "ocean", "night", "palm", "rose" }) do
        stage.tap(DOWN)
        stage.tap(ENTER)
        if id == "palm" then
            stage.shot("phone-theme-changing")
        end
        stage.wait(700)
        assert(stage.last_sent("phone:save") == "theme=" .. id .. ";seen=15;")
        stage.shot("phone-theme-" .. id)
    end
    taps(ESC)
    assert(shows("وردي"))
    stage.shot("phone-home-rose")
end)

scene("phone-turning", function()
    start()
    take_out()
    stage.tap(ENTER)
    stage.shot("phone-turn-1")
    stage.wait(300)
    stage.keys[ESC] = true
    stage.step(3)
    stage.shot("phone-turn-back")
    stage.keys[ESC] = nil
    -- Keys are never too fast for it.
    stage.wait(60)
    taps(LEFT, ENTER, DOWN, DOWN, ENTER, ENTER)
    assert(shows("اكتب رسالتك...") and shows("Faisal"))
    stage.shot("phone-from-player")
    taps(ESC)
    assert(shows("صوته عندي"))
end)

scene("phone-away", function()
    -- The game takes its phone out by itself, for a call in the story: it keeps its own screen.
    start()
    stage.phone_open = true
    stage.wait(300)
    assert(not shows("الرسائل") and rfo_ui.page_open == nil)
    stage.phone_open = false
    stage.wait(3000)
    -- An app of ours that is a menu: the phone goes into the pocket first.
    take_out()
    taps(DOWN, ENTER)
    assert(stage.called("phone_close") == 1 and rfo_ui.selector_open)
    taps(ESC)
    -- The game's own phone, and one that will not go away.
    take_out()
    taps(RIGHT, ENTER)
    assert(stage.called("phone_hide") > 0 and not shows("الرسائل") and stage.phone_open)
    stage.phone_open = false
    stage.wait(300)
    phone.close = function() end
    take_out()
    stage.tap(ESC)
    stage.wait(2000)
    assert(not shows("الرسائل") and rfo_ui.page_open == nil)
    -- After a new connection everything is asked for again.
    local asked = sent("phone:get")
    stage.connected = false
    stage.wait(200)
    stage.connected = true
    stage.wait(200)
    assert(sent("phone:get") == asked + 1)
end)

scene("phone-toasts", function()
    start()
    stage.net("phone:spot", FAISAL.id .. "|-6300|3890|18|Faisal")
    stage.net("launcher:message", "عادل\nمين يبي يلعب مهمة البنك؟")
    stage.net("launcher:message", "عبدالرحمن بن سعود الحربي\n" .. ("تعال عند الجسر القديم "):rep(6))
    stage.wait(400)
    assert(shows("Faisal أرسل لك مكانه") and shows("رسالة من عادل"))
    stage.shot("phone-toasts")
    stage.wait(8000)
    assert(not shows("رسالة من عادل"))
end)

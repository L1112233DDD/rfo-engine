-- bridge/gallery/arrival.lua
-- The first screen in the world: where to land, and in which mode.

local UP, DOWN, LEFT, ENTER = 0x26, 0x28, 0x25, 0x0D

local PLACES = "keys|منزل جيسون • كي لينتو|-2339.1|-5535.5|3.2;beach|شاطئ أوشن بيتش|1941.1|1154.6|5.0;"
    .. "sunlite|نزل سانلايت • أوشن بيتش|1914.6|414.8|7.0;downtown|وسط فايس سيتي|-1778.3|-513.0|4.0;"
    .. "majestic|غراند ماجستيك • تيكيستا|-1077.5|-1303.6|3.8;ambrosia|نزل بيغ داي • أمبروزيا|-2787.8|4520.2|23.8;"
    .. "gellhorn|نزل إيزي إن • بورت غيلهورن|-6105.7|4371.8|16.3;watson|جزيرة بلازا • واتسون باي|-5141.3|-3120.5|3.8;"
local ZONES = "beach|1310|-370|2210|1500;sunlite|1310|-370|2210|1500;keys|-3440|-6880|-1860|-5140;downtown|-2180|-910|-1370|-100;"

scene("arrival", function()
    stage.net("char:places", PLACES)
    stage.net("char:zones", ZONES)
    stage.net("live:all", stage.facts)
    stage.wait(60)
    stage.shot("arrival-opening")
    stage.wait(700)
    stage.shot("arrival")
    stage.tap(LEFT)
    for _ = 1, 4 do
        stage.tap(DOWN)
    end
    stage.shot("arrival-moving")
    stage.wait(500)
    stage.shot("arrival-pvp")
    stage.tap(ENTER)
    assert(stage.last_sent("char:arrive") == "pvp|beach", tostring(stage.last_sent("char:arrive")))
    stage.net("char:go", "pvp|1941.1|1154.6|5.0")
    stage.wait(60)
    stage.shot("arrival-landing")
    stage.wait(1200)
    assert(stage.called("teleport") == 1)
end)

-- objects_fleets' appliers and designs, on a loaded world
local world = require("engine.world")
local E = require("engine.systems").effects
local objects = require("engine.script.objects")
local out = {}
local function show(r)
    if type(r) == "table" then return "table" end
    return tostring(r)
end
local function call(name, t)
    local ok, r = pcall(E[name], t)
    out[#out + 1] = name .. " -> " .. tostring(ok) .. " " .. (ok and show(r) or "ERR")
    return ok and r or nil
end
local countries = world.all("country")
local planets = world.all("planet")
local systems = world.all("galactic_object")
local D = objects.fleets.designs
-- designs
for i = 1, math.min(6, #countries) do
    local c = countries[i]
    for _, size in ipairs({ "corvette", "destroyer", "science", "constructor", "colonizer", "transport", "starbase_outpost", "military_station_small" }) do
        local ok, r = pcall(D.find_random, c, size)
        out[#out + 1] = "find_random " .. c .. " " .. size .. " " .. tostring(ok) .. " " .. tostring(r)
    end
end
for i = 1, math.min(4, #countries) do
    for _, size in ipairs({ "corvette", "destroyer", "starbase_outpost", "military_station_small", "no_such_size" }) do
        local ok, r = pcall(D.default, countries[i], size)
        out[#out + 1] = "default " .. countries[i] .. " " .. size .. " " .. tostring(ok) .. " " .. tostring(r)
    end
end
for _, name in ipairs({ "NAME_Mining_Drone", "NAME_Amoeba", "NAME_Crystal_Ship", "NO_SUCH_DESIGN", "NAME_Amoeba" }) do
    local ok, r = pcall(D.global, name)
    out[#out + 1] = "global " .. name .. " " .. tostring(ok) .. " " .. tostring(r)
end
out[#out + 1] = "made " .. tostring(D.made)
-- fleets
local c1, c2 = countries[1], countries[2]
local f1 = call("create_fleet", {})
local f2 = call("create_fleet", { name = { { key = { text = "key" }, op = "=", value = { text = "FLEET_X", quoted = true } } }, settings = { { "spawn_debris", "no" }, { "can_upgrade", "yes" } } })
call("set_fleet_owner", { id = f1, country = c1 })
call("set_fleet_owner", { id = f1, country = c1 })
call("set_fleet_owner", { id = f2, country = c2 })
call("set_fleet_owner", { id = f2, country = c1 })
call("set_fleet_owner", { id = 999999, country = c1 })
call("create_ship", { fleet = f1, size = "corvette", name = "random" })
call("create_ship", { fleet = f1, size = "corvette", name = "random", prefix = false })
call("create_ship", { fleet = f1, size = "science", unnamed = true })
call("create_ship", { fleet = f2, global = "NAME_Amoeba", name = { { key = { text = "key" }, op = "=", value = { text = "SHIP_Y", quoted = true } } } })
call("create_ship", { fleet = f2, global = "NO_SUCH_DESIGN" })
call("create_ship", { fleet = f2, design = 1 })
call("create_ship", { fleet = 999999, size = "corvette" })
local f3 = call("create_fleet", {})
call("create_ship", { fleet = f3, size = "corvette" })
for _, st in ipairs({ "passive", "evasive", "aggressive", "no_such" }) do
    call("set_fleet_stance", { id = f1, stance = st })
    call("set_fleet_stance", { id = f2, stance = st })
end
call("set_location", { id = f1, target = { kind = "planet", id = planets[3] } })
call("set_location", { id = f1, target = { kind = "planet", id = planets[5] }, distance = 20, angle = 45 })
call("set_location", { id = f1, target = { kind = "planet", id = planets[7] }, distance = 15, random_angle = true })
call("set_location", { id = f2, target = { kind = "planet", id = planets[9] }, distance = 30, direction = "in_system", angle = 10 })
call("set_location", { id = f2, target = { kind = "planet", id = planets[11] }, distance = 30, direction = "out_system" })
call("set_location", { id = f2, target = { kind = "galactic_object", id = systems[4] }, distance = 5 })
call("set_location", { id = f2, target = { kind = "galactic_object", id = 999999 } })
call("set_location", { id = 999999, target = { kind = "planet", id = planets[3] } })
return table.concat(out, "\n")

-- every objects_starbase applier, on a new game's started world; returns what each call gave
local world = require("engine.world")
local defs = require("engine.defs")
local E = require("engine.systems").effects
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
local function nth(kind, n) return world.all(kind)[n or 1] end
local function first_def(folder)
    local names = {}
    for k in pairs(defs.folder(folder)) do names[#names + 1] = k end
    table.sort(names)
    return names[1]
end

local c1, c2 = nth("country", 1), nth("country", 2)
local sb = nth("starbase", 1)
-- starbases
call("set_starbase_item", { id = sb, kind = "module", slot = 2, item = "shipyard" })
call("set_starbase_item", { id = sb, kind = "module", slot = 3, item = "shipyard" })
call("set_starbase_item", { id = sb, kind = "module", slot = 2, item = "anchorage" })
call("set_starbase_item", { id = sb, kind = "building", slot = 1, item = "crew_quarters" })
call("set_starbase_item", { id = sb, kind = "building", slot = 2, item = "crew_quarters" })
call("set_starbase_item", { id = sb, kind = "module", slot = 0, item = "shipyard" })
call("set_starbase_item", { id = sb, kind = "module", slot = 1, item = "no_such_module" })
call("set_starbase_item", { id = 999999, kind = "module", slot = 1, item = "shipyard" })
call("remove_starbase_item", { id = sb, kind = "module", slot = 3 })
call("remove_starbase_item", { id = sb, kind = "building", random = true, count = 2 })
call("remove_starbase_item", { id = sb, kind = "module", item = "all" })
call("remove_starbase_item", { id = sb, kind = "module", item = "shipyard" })
call("starbase_component", { id = sb, add = true, component = "STARBASE_TEST_1" })
call("starbase_component", { id = sb, add = true, component = "STARBASE_TEST_1" })
call("starbase_component", { id = sb, component = "STARBASE_TEST_1" })
call("starbase_component", { id = sb, component = "STARBASE_TEST_1" })
call("set_starbase_size", { id = sb, size = "starbase_starfortress" })
call("set_starbase_size", { id = sb, size = "no_such_size" })
-- countries
call("ai_starbase_override", { id = c1, what = "weapon_preference", value = "kinetic", quoted = true })
call("ai_starbase_override", { id = c1, what = "armor_ratio", value = 0.5 })
call("ai_starbase_override", { id = c1, what = "armor_ratio" })
call("ai_starbase_override", { id = 999999, what = "armor_ratio", value = 1 })
call("add_seen_bypass", { id = c1, bypass_type = "gateway" })
call("add_seen_bypass", { id = c1, bypass_type = "gateway" })
call("add_seen_bypass", { id = c1, bypass = nth("bypasses", 1) })
call("add_seen_bypass", { id = c1, bypass = 999999 })
call("set_closed_borders", { id = c1, who = c2, status = true, forced = 5 })
call("set_closed_borders", { id = c1, who = c2, status = false })
-- systems
local all = world.all("galactic_object")
local s1, s2, s3, sl = all[1], all[2], all[3], all[#all]
call("add_hyperlane", { from = s1, to = sl })
call("add_hyperlane", { from = s1, to = sl })
call("add_hyperlane", { from = s1, to = s1 })
call("remove_hyperlane", { from = s1, to = sl })
call("remove_hyperlane", { from = s1, to = sl })
call("asteroid_belt", { id = s2, belt = "rocky_asteroid_belt", radius = 40 })
call("asteroid_belt", { id = s2, belt = "icy_asteroid_belt", radius = 40, set = true })
call("asteroid_belt", { id = s2, belt = "icy_asteroid_belt", radius = 55, set = true })
call("asteroid_belt", { id = s2, belt = "no_such_belt", radius = 40 })
call("set_star_class", { id = s2, class = "sc_b" })
call("set_star_class", { id = s2, class = "no_such_class" })
call("set_star_class", { id = 999999, class = "sc_b" })
-- megastructures and bypasses
local m1, m2 = nth("megastructures", 1), nth("megastructures", 2)
local b1 = call("create_bypass", { id = m1, bypass_type = "gateway" })
local b2 = call("create_bypass", { id = m2, bypass_type = "gateway" })
call("create_bypass", { id = m1, bypass_type = "no_such_type" })
call("activate_gateway", { id = m1 })
call("activate_gateway", { id = m2 })
call("activate_gateway", { id = 999999 })
call("link_to", { id = m1, target = m2 })
call("link_to", { id = m1, target = m1 })
call("lock_bypass", { id = b1, renew = true })
call("lock_bypass", { id = b1, country = c1, duration = 10 })
call("lock_bypass", { id = b1, renew = true })
call("lock_bypass", { id = b2, country = 999999 })
call("lock_bypass", { id = b2, country = c2 })
local mtype = first_def("common/megastructures")
call("upgrade_megastructure", { id = m1, to = mtype })
call("set_halted", { id = m1, days = 5 })
call("upgrade_megastructure", { id = m1, finish = true })
call("upgrade_megastructure", { id = m1, finish = true })
call("upgrade_megastructure", { id = m1, to = "no_such_type" })
local oc = first_def("common/megastructure_overclock_types")
call("set_overclock", { id = m1, overclock = oc, cooldown = true })
call("set_overclock", { id = m1, overclock = "no_such_overclock" })
call("set_megastructure_owner", { id = m1, country = c1 })
call("set_megastructure_owner", { id = m1, country = 999999 })
call("remove_megastructure", { id = m2 })
call("remove_megastructure", { id = m2 })
call("destroy_ambient_object", { id = nth("ambient_object", 1) })
call("destroy_ambient_object", { id = 999999 })
-- object fields
local p1, p2 = nth("planet", 1), nth("planet", 2)
call("set_object_field", { store = "planet", ids = { p1, p2 }, key = "trigger_megastructure_icon", value = "yes" })
call("set_object_field", { store = "planet", id = p1, key = "animation_state", value = 3, quoted = true })
call("set_object_field", { store = "planet", id = 999999, key = "animation_state", value = 3 })
-- sectors
local col = nth("colony", 1)
local sec = call("create_sector", { system = s3, colony = col, owner = c1 })
call("create_sector", { system = s3, colony = col, owner = c1 })
call("set_sector_capital", { sector = sec, colony = col })
call("set_sector_capital", { sector = 999999, colony = col })
-- psionic auras
call("psionic_aura", { op = "spawn", country = c1, system = s1, aura_type = "aura_test" })
call("psionic_aura", { op = "spawn", country = c2, system = s1 })
call("psionic_aura", { op = "add", system = s1, value = 2 })
call("psionic_aura", { op = "set", system = s1, value = 5 })
call("psionic_aura", { op = "add", system = s1, value = 1.5 })
call("psionic_aura", { op = "destroy", system = s1 })
call("psionic_aura", { op = "destroy", system = s1 })
call("psionic_aura", { op = "spawn", country = c1, system = s2 })
-- stations
call("create_starbase", { country = c1, planet = p2, size = "starbase_starport", module = "shipyard", building = "crew_quarters" })
call("create_starbase", { country = 999999, planet = p2 })
call("create_mining_station", { country = c1, planet = p2 })
-- nebulas, systems
local nt = { id = s1, radius = 60, name = "NEB_TEST" }
call("create_nebula", nt)
out[#out + 1] = "nebula systems " .. #(nt.systems or {})
call("move_system", { id = s3, x = 10.123, y = -5.555, hyperlane = true })
call("move_system", { id = 999999, x = 1, y = 1 })
call("spawn_system", { star_class = "sc_g", x = 12.3456, y = 78.9, name = "NEWSYS", hyperlane = true })
call("spawn_system", { star_class = "no_such_class", x = 1, y = 1 })
-- debris
local f = nth("fleet", 1)
local ships = {}
local fo = world.object("fleet", f)
for _, x in ipairs(world.list(fo and world.field(fo, "ships"))) do ships[#ships + 1] = tonumber(x) end
call("spawn_debris", { fleet = f, country = c1, ships = ships, must_scavenge = true })
call("spawn_debris", { fleet = 999999, country = c1, ships = {} })
-- a pair with a relation, a country that can build stations
local D = require("engine.diplomacy")
local ca, cb
for _, a in ipairs(world.all("country")) do
    for _, b in ipairs(world.all("country")) do
        if not ca and a ~= b and D.relation(a, b) then ca, cb = a, b end
    end
end
out[#out + 1] = "pair " .. tostring(ca) .. " " .. tostring(cb)
call("set_closed_borders", { id = ca, who = cb, status = true, forced = 5 })
call("set_closed_borders", { id = ca, who = cb, status = false })
local done_sb, done_ms = false, false
local planets = world.all("planet")
for _, co in ipairs(world.all("country")) do
    for k = #planets, math.max(1, #planets - 40), -1 do
        if not done_sb then
            done_sb = call("create_starbase", { country = co, planet = planets[k], size = "starbase_starport", module = "shipyard", building = "crew_quarters", design = "NAME_Starbase" }) and true or false
        end
        if not done_ms then
            done_ms = call("create_mining_station", { country = co, planet = planets[k] }) and true or false
        end
    end
end
out[#out + 1] = "stations " .. tostring(done_sb) .. " " .. tostring(done_ms)
local okh, aura = pcall(require("engine.script.objects").starbase.aura_holder)
out[#out + 1] = "aura holder " .. tostring(okh) .. " " .. (okh and #world.blocks(aura) or "ERR")
return table.concat(out, "\n")

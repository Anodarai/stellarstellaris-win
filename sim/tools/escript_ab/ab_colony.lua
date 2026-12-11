-- every objects_colony applier and export, on a started world; returns what each call gave
local world = require("engine.world")
local defs = require("engine.defs")
local E = require("engine.systems").effects
local col = require("engine.script.objects").colony
local out = {}
local function show(...)
    local n, parts = select("#", ...), {}
    for i = 1, n do
        local r = select(i, ...)
        if type(r) == "table" then
            local k = 0
            for _ in pairs(r) do k = k + 1 end
            local items = {}
            for j = 1, math.min(#r, 12) do
                local v = r[j]
                items[#items + 1] = type(v) == "table" and "t" or tostring(v)
            end
            parts[#parts + 1] = "table(" .. k .. ":" .. table.concat(items, ",") .. ")"
        else
            parts[#parts + 1] = tostring(r)
        end
    end
    return table.concat(parts, " ")
end
local function call(name, t)
    local ok, r = pcall(E[name], t)
    out[#out + 1] = name .. " -> " .. tostring(ok) .. " " .. (ok and show(r) or "ERR")
    return ok and r or nil
end
local function ex(name, ...)
    local res = { pcall(col[name], ...) }
    out[#out + 1] = "colony." .. name .. " -> " .. tostring(res[1]) .. " " .. (res[1] and show(unpack(res, 2, table.maxn(res))) or "ERR")
    return unpack(res, 2, table.maxn(res))
end
local function sorted(folder, pred)
    local names = {}
    for k, v in pairs(defs.folder(folder)) do
        if not pred or pred(k, v) then names[#names + 1] = k end
    end
    table.sort(names)
    return names
end
local function every(list, step)
    local r = {}
    for i = 1, #list, step do r[#r + 1] = list[i] end
    return r
end

local districts = sorted("common/districts")
local zones = sorted("common/zones")
local buildings = sorted("common/buildings")
local blockers = sorted("common/deposits", function(k) return col.is_blocker_type(k) end)
local deposits = sorted("common/deposits", function(k) return not col.is_blocker_type(k) end)
out[#out + 1] = "defs " .. #districts .. " " .. #zones .. " " .. #buildings .. " " .. #blockers .. " " .. #deposits

local planets = world.all("planet")
local colonized, bare = {}, nil
for _, p in ipairs(planets) do
    if world.planet_colony[p] then colonized[#colonized + 1] = p elseif not bare then bare = p end
end
out[#out + 1] = "planets " .. #planets .. " colonized " .. #colonized .. " bare " .. tostring(bare)

-- skips
call("add_district", { kind = "planet", id = bare, district = districts[1] })
call("add_district", { kind = "planet", id = colonized[1], district = "no_such_district" })
call("remove_district", { kind = "planet", id = bare, district = districts[1] })
call("add_zone", { kind = "planet", id = colonized[1], zone = "no_such_zone" })
call("add_zone", { kind = "planet", id = bare, zone = zones[1] })
call("add_building", { kind = "planet", id = colonized[1], building = "no_such_building" })
call("add_building", { kind = "planet", id = bare, building = buildings[1] })
call("remove_building", { kind = "planet", id = bare, building = buildings[1] })
call("clear_blockers", { kind = "planet", id = 999999 })
call("add_blocker", { kind = "planet", id = 999999, blocker = blockers[1] })
call("add_blocker", { kind = "planet", id = colonized[1], blocker = "no_such_deposit" })
call("create_pop_group", { kind = "planet", id = bare, species = 0, size = 3 })
call("create_pop_group", { kind = "planet", id = colonized[1], species = 999999, size = 3 })
call("change_planet_size", { kind = "planet", id = 999999, amount = 1 })

for ci = 1, math.min(4, #colonized) do
    local p = colonized[ci]
    local cid = world.planet_colony[p]
    out[#out + 1] = "== planet " .. p .. " colony " .. cid
    ex("colony_of", "planet", p)
    ex("colony_of", "colony", cid)
    ex("planet_of", "planet", p)
    ex("planet_of", "colony", cid)
    ex("max_districts", p)
    ex("free_district_slots", p)
    local c = world.object("colony", cid)
    ex("district_ids", c)
    for i, dt in ipairs(every(districts, ci)) do
        call("add_district", { kind = "planet", id = p, district = dt })
        if i % 3 == 0 then call("add_district", { kind = "colony", id = cid, district = dt, ignore_cap = true }) end
    end
    ex("max_districts", p)
    ex("free_district_slots", p)
    for i, zt in ipairs(every(zones, ci)) do
        call("add_zone", { kind = "planet", id = p, zone = zt })
        call("add_zone", { kind = "planet", id = p, zone = zt, district = 0 })
        call("add_zone", { kind = "planet", id = p, zone = zt, district = districts[i % #districts + 1] })
        call("add_zone", { kind = "planet", id = p, zone = zt, district = 1, zone_slot = i % 3 })
        call("add_zone", { kind = "planet", id = p, zone = zt, district = 0, zone_slot = 1, replace = true })
    end
    for i, bk in ipairs(every(buildings, 2 * ci)) do
        call("add_building", { kind = "planet", id = p, building = bk })
        if i % 7 == 0 then call("add_building", { kind = "planet", id = p, building = bk, zone = zones[i % #zones + 1] }) end
        if i % 11 == 0 then call("add_building", { kind = "planet", id = p, building = bk, district = districts[i % #districts + 1] }) end
    end
    ex("district_ids", c)
    for _, bk in ipairs(every(buildings, 3 * ci)) do
        call("remove_building", { kind = "planet", id = p, building = bk })
    end
    for i, dt in ipairs(every(districts, ci + 1)) do
        call("remove_district", { kind = "planet", id = p, district = dt })
        if i % 2 == 0 then call("remove_district", { kind = "planet", id = p, district = dt }) end
    end
    -- blockers
    local dl = world.field(world.object("planet", p), "deposits")
    local first_dep = dl and tonumber(world.list(dl)[1])
    call("add_blocker", { kind = "planet", id = p, blocker = blockers[ci] or blockers[1], blocked = "random" })
    call("add_blocker", { kind = "planet", id = p, blocker = blockers[ci + 1] or blockers[1], blocked = first_dep })
    call("add_blocker", { kind = "planet", id = p, blocker = blockers[ci + 2] or blockers[1] })
    call("add_blocker", { kind = "planet", id = p, blocker = deposits[1], blocked = "random" })
    call("clear_blockers", { kind = "planet", id = p })
    call("clear_blockers", { kind = "planet", id = p })
    -- pops
    local species = world.all("species_db")
    local sid = species[ci] or species[1]
    call("create_pop_group", { kind = "planet", id = p, species = sid, size = 5, category = "worker" })
    call("create_pop_group", { kind = "planet", id = p, species = sid, size = 4, category = "worker", ethos = { "ethic_militarist", "ethic_xenophobe" } })
    call("create_pop_group", { kind = "colony", id = cid, species = sid, size = 7 })
    call("create_pop_group", { kind = "planet", id = p, species = sid, size = 0, category = "specialist" })
    call("create_pop_group", { kind = "planet", id = p, species = sid, size = 3, category = "ruler", ethos = {} })
    ex("add_pops", cid, sid, 2, nil, nil)
    ex("add_pops", cid, sid, 0, "worker", nil)
    ex("add_pops", cid, sid, 3, "slave", { "ethic_egalitarian" })
    ex("sums", c)
    local owner = tonumber(world.field(world.object("planet", p), "owner"))
    ex("country_ethics", owner)
    call("change_planet_size", { kind = "planet", id = p, amount = 2 })
    call("change_planet_size", { kind = "colony", id = cid, amount = -1 })
    call("change_planet_size", { kind = "planet", id = p })
    ex("max_districts", p)
    ex("free_district_slots", p)
    ex("district_ids", c)
    ex("rebuild_cache", c)
    ex("district_of_type", c, districts[1])
    ex("district_of_type", c, "no_such_district")
end
-- exports on their own
ex("is_blocker_type", blockers[1])
ex("is_blocker_type", deposits[1])
ex("is_blocker_type", "no_such")
ex("names", defs.get("common/districts", districts[1]), "zone_slots")
ex("names", nil, "zone_slots")
local c1 = colonized[1] and world.planet_colony[colonized[1]]
if c1 then
    local gid = ex("new_group", c1, world.all("species_db")[1], "civilian")
    out[#out + 1] = "new_group gid " .. tostring(gid)
    ex("add_building", c1, buildings[2], nil, nil)
    ex("add_building", c1, "no_such_building", nil, nil)
end
return table.concat(out, "\n")

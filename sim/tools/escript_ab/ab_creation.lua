-- every engine.script.creation applier and export, on a started world; returns what each call gave
local world = require("engine.world")
local defs = require("engine.defs")
local E = require("engine.systems").effects
local cr = require("engine.script.creation")
local source = require("stellar.script.source")
local out = {}
local function show(...)
    local n, parts = select("#", ...), {}
    for i = 1, n do
        local r = select(i, ...)
        if type(r) == "table" then
            local k = 0
            for _ in pairs(r) do k = k + 1 end
            parts[#parts + 1] = "table(" .. k .. "," .. #r .. ")"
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
    local res = { pcall(cr[name], ...) }
    out[#out + 1] = "creation." .. name .. " -> " .. tostring(res[1]) .. " " .. (res[1] and show(unpack(res, 2, table.maxn(res))) or "ERR")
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
local function has(v, key) return defs.field(v.block, key) ~= nil end

local countries = world.all("country")
local planets = world.all("planet")
local colonized = {}
for _, p in ipairs(planets) do
    if world.planet_colony[p] then colonized[#colonized + 1] = p end
end
local ships, fleets = world.all("ship"), world.all("fleet")
local c1, c2, c3 = countries[1], countries[2], countries[3]
local p1, p2, pc = planets[1], planets[math.floor(#planets / 2)], colonized[1]
local cid = pc and world.planet_colony[pc]
local deposits = sorted("common/deposits")
local blockers = sorted("common/deposits", function(k, v)
    local cat = defs.field(v.block, "category")
    local c = cat and defs.get("common/deposit_categories", cr.unq(cat))
    return c ~= nil and defs.field(c.block, "blocker") == "yes"
end)
out[#out + 1] = "counts " .. #countries .. " " .. #planets .. " " .. #colonized .. " " .. #ships .. " " .. #deposits .. " " .. #blockers

-- exports
ex("fp", "1.23456")
ex("fp", 0.000004)
ex("fp", nil)
ex("fmul", 150000, -33333)
ex("trunc", -2.5)
ex("trunc", 2.5)
ex("unq", '"abc"')
ex("unq", 'abc')
ex("unq", 5)
ex("holder_of", "planet", p1)
ex("holder_of", "colony", cid)
ex("holder_of", "colony", 999999)
ex("holder_of", "ship", ships[1])
ex("holder_of", "astral_rift", 1)
ex("holder_of", "fleet", fleets[1])
ex("def_block", "common/deposits", deposits[1])
ex("def_block", "common/deposits", "no_such")
for _, c in ipairs({ c1, c2 }) do
    for _, r in ipairs({ "energy", "minerals", "physics_research", "unity", "no_such" }) do
        ex("last_month_income", c, r)
    end
end
ex("special_project_def", "no_such")

-- deposits
for i = 1, math.min(40, #deposits), 3 do
    local d = deposits[i]
    call("add_deposit", { kind = "planet", id = planets[i] or p1, deposit = d })
end
for i = 1, math.min(12, #blockers) do
    call("add_deposit", { kind = "planet", id = pc or p1, deposit = blockers[i] })
end
call("add_deposit", { kind = "colony", id = cid, deposit = deposits[2] })
call("add_deposit", { kind = "ship", id = ships[1], deposit = deposits[3] })
call("add_deposit", { kind = "astral_rift", id = 1, deposit = deposits[4] })
call("add_deposit", { kind = "planet", id = p1, deposit = "no_such_deposit" })
call("add_deposit", { kind = "planet", id = 999999, deposit = deposits[1] })
call("add_deposit", { kind = "fleet", id = fleets[1], deposit = deposits[1] })
local did = call("add_deposit", { kind = "planet", id = p2, deposit = deposits[5] })
call("remove_deposit", { kind = "deposit", id = did })
call("remove_deposit", { kind = "deposit", id = did })
call("remove_deposit", { kind = "planet", id = planets[1], deposit = deposits[1] })
call("remove_deposit", { kind = "planet", id = planets[1], deposit = deposits[1] })
call("remove_deposit", { kind = "planet", id = p1 })
call("remove_deposit", { kind = "colony", id = cid, deposit = deposits[2] })
local did2 = call("add_deposit", { kind = "planet", id = p2, deposit = deposits[6] })
ex("delete_deposit", did2)
ex("delete_deposit", did2)
ex("delete_deposit", 999999, true)
call("clear_deposits", { kind = "planet", id = pc or p1 })
call("clear_deposits", { kind = "ship", id = ships[1] })
call("clear_deposits", { kind = "planet", id = 999999 })

-- resources
for _, c in ipairs({ c1, c2, c3 }) do
    for _, r in ipairs({ "energy", "minerals", "physics_research", "society_research", "engineering_research", "alloys", "influence" }) do
        call("add_monthly_resource_mult", { kind = "country", id = c, resource = r, value = 50000 })
        call("add_monthly_resource_mult", { kind = "country", id = c, resource = r, value = 25000, min = 100000, max = 50000000, mult = 200000 })
        call("add_monthly_resource_mult", { kind = "country", id = c, resource = r, value = -400000, min = -900000000 })
    end
end
call("add_monthly_resource_mult", { kind = "planet", id = p1, resource = "energy", value = 1 })
call("add_monthly_resource_mult", { kind = "country", id = 999999, resource = "energy", value = 1 })
out[#out + 1] = "last_mult " .. show(cr.last_mult and cr.last_mult.country, cr.last_mult and cr.last_mult.resource, cr.last_mult and cr.last_mult.amount)

-- timed modifiers
local mods = sorted("common/static_modifiers")
for i = 1, math.min(6, #mods) do
    local m = mods[i * 7 % #mods + 1]
    call("add_timed_modifier", { kind = "country", id = c1, modifier = m, days = 360 })
    call("add_timed_modifier", { kind = "country", id = c1, modifier = m, days = 100, mult = 150000, clear = true })
    call("add_timed_modifier", { kind = "country", id = c1, modifier = m, days = 720, mult = 100000 })
    call("add_timed_modifier", { kind = "planet", id = p1, modifier = m, days = -1 })
    call("add_timed_modifier", { kind = "colony", id = cid, modifier = m, days = 30, mult = 50000 })
    call("add_timed_modifier", { kind = "fleet", id = fleets[i], modifier = m, days = 30 })
    call("add_timed_modifier", { kind = "ship", id = ships[i], modifier = m, days = 30 })
end
call("add_timed_modifier", { kind = "colony", id = 999999, modifier = mods[1], days = 30 })
call("add_timed_modifier", { kind = "planet", id = 999999, modifier = mods[1], days = 30 })
for i = 1, math.min(6, #mods) do
    local m = mods[i * 7 % #mods + 1]
    call("remove_timed_modifier", { kind = "country", id = c1, modifier = m })
    call("remove_timed_modifier", { kind = "country", id = c1, modifier = m })
    call("remove_timed_modifier", { kind = "fleet", id = fleets[i], modifier = m })
    call("remove_timed_modifier", { kind = "colony", id = cid, modifier = m })
end
out[#out + 1] = "changed " .. tostring(cr.modifiers_changed)
ex("after_root_effect")
out[#out + 1] = "changed " .. tostring(cr.modifiers_changed) .. " updates " .. tostring(cr.modifier_updates)
ex("after_root_effect")

-- opinion modifiers
local ops = sorted("common/opinion_modifiers")
local acc = sorted("common/opinion_modifiers", function(k, v) return defs.field(v.block, "accumulative") == "yes" end)
local uni = sorted("common/opinion_modifiers", function(k, v) return defs.field(v.block, "unique") == "yes" end)
local tmd = sorted("common/opinion_modifiers", function(k, v) return has(v, "months") or has(v, "decay") or has(v, "growth") end)
local dyn = sorted("common/opinion_modifiers", function(k, v) return type(defs.field(v.block, "opinion")) == "table" end)
out[#out + 1] = "opinions " .. #ops .. " " .. #acc .. " " .. #uni .. " " .. #tmd .. " " .. #dyn
local pick = {}
for _, l in ipairs({ acc, uni, tmd, dyn }) do
    for i = 1, math.min(4, #l) do pick[#pick + 1] = l[i] end
end
for _, k in ipairs(pick) do
    call("add_opinion_modifier", { kind = "country", id = c1, who = c2, modifier = k })
    call("add_opinion_modifier", { kind = "country", id = c1, who = c2, modifier = k })
    call("add_opinion_modifier", { kind = "country", id = c2, who = c3, modifier = k })
end
local far = countries[#countries]
call("add_opinion_modifier", { kind = "country", id = c1, who = far, modifier = pick[1] })
call("add_opinion_modifier", { kind = "country", id = c1, who = c1, modifier = pick[1] })
call("add_opinion_modifier", { kind = "country", id = c1, who = 999999, modifier = pick[1] })
call("add_opinion_modifier", { kind = "planet", id = c1, who = c2, modifier = pick[1] })
call("add_opinion_modifier", { kind = "country", id = c1, who = c2, modifier = "no_such_opinion" })
ex("relation_of", c1, c2, false)
ex("relation_of", c1, 999999, false)
ex("relation_of", c3, c1, true)
call("remove_opinion_modifier", { kind = "country", id = c1, who = c2, modifier = pick[1] })
call("remove_opinion_modifier", { kind = "country", id = c1, who = c2, modifier = pick[1] })
call("remove_opinion_modifier", { kind = "country", id = c2, who = "all", modifier = pick[2] })
call("remove_opinion_modifier", { kind = "country", id = c1, who = "all", modifier = pick[#pick] })
call("remove_opinion_modifier", { kind = "country", id = c1, who = 999999, modifier = pick[1] })
call("remove_opinion_modifier", { kind = "planet", id = c1, who = c2, modifier = pick[1] })

-- planets
local classes = sorted("common/planet_classes")
call("change_pc", { kind = "planet", id = p1, class = classes[3] })
call("change_pc", { kind = "planet", id = p1, class = classes[3] })
call("change_pc", { kind = "colony", id = cid, class = classes[5] })
call("change_pc", { kind = "planet", id = p2, class = "no_such_class" })
call("change_pc", { kind = "ship", id = ships[1], class = classes[3] })

-- surveys
local systems_ = world.all("galactic_object")
call("set_surveyed", { kind = "system", id = systems_[2], surveyor = c1, surveyed = true })
call("set_surveyed", { kind = "system", id = systems_[2], surveyor = c1, surveyed = false })
call("set_surveyed", { kind = "system", id = systems_[3], surveyor = c2, surveyed = true })
call("set_surveyed", { kind = "planet", id = p2, surveyor = c1, surveyed = true })
call("set_surveyed", { kind = "planet", id = p2, surveyor = c1, surveyed = false })
call("set_surveyed", { kind = "planet", id = p2, surveyor = c1, surveyed = false })
call("set_surveyed", { kind = "colony", id = cid, surveyor = c2, surveyed = true })
call("set_surveyed", { kind = "ship", id = ships[2], surveyor = c2, surveyed = true })
call("set_surveyed", { kind = "fleet", id = fleets[1], surveyor = c2, surveyed = true })
call("set_surveyed", { kind = "system", id = 999999, surveyor = c2, surveyed = true })
call("set_surveyed", { kind = "planet", id = p2, surveyor = 999999, surveyed = true })

-- timeline
call("add_timeline_event", { kind = "country", id = c1, definition = "timeline_first_contact", date = 72000 + 45 })
call("add_timeline_event", { kind = "country", id = c1, definition = "timeline_x", date = 72400, targets = { { kind = "system", id = systems_[1] }, { kind = "planet", id = p1 }, { kind = "country", id = c2 } } })
call("add_timeline_event", { kind = "country", id = c1, definition = "timeline_y", date = 72500, targets = {} })
call("add_timeline_event", { kind = "planet", id = p1, definition = "timeline_x", date = 1 })

-- event chains and special projects
local chains = sorted("common/event_chains")
local counted = sorted("common/event_chains", function(k, v) return type(defs.field(v.block, "counter")) == "table" end)
out[#out + 1] = "chains " .. #chains .. " " .. #counted
local projects, project_chain = {}, {}
local db = require("simscript.db")
for _, file in ipairs(source.files(db.fs, "common/special_projects", "txt")) do
    for _, e in ipairs(source.parse(db.fs, file) or {}) do
        if e.op and e.key and type(e.value) == "table" and e.value.text == nil then
            local k = cr.unq(defs.field(e.value, "key"))
            if k then
                projects[#projects + 1] = k
                project_chain[k] = cr.unq(defs.field(e.value, "event_chain"))
            end
        end
    end
end
table.sort(projects)
local chained = {}
for _, k in ipairs(projects) do if project_chain[k] then chained[#chained + 1] = k end end
out[#out + 1] = "projects " .. #projects .. " " .. #chained
local scope = { { key = { text = "this" }, op = "=", value = { { key = { text = "type" }, op = "=", value = { text = "country" } }, { key = { text = "id" }, op = "=", value = { text = tostring(c1) } } } } }
for i = 1, math.min(3, #counted) do
    local ch = counted[i]
    call("begin_event_chain", { country = c1, chain = ch, scope = scope })
    call("begin_event_chain", { country = c1, chain = ch, scope = scope })
    local cdef = defs.field(defs.get("common/event_chains", ch).block, "counter")
    for _, e in ipairs(cdef) do
        if e.op and e.key then
            call("add_event_chain_counter", { country = c1, chain = ch, counter = e.key.text, amount = 2 })
            call("add_event_chain_counter", { country = c1, chain = ch, counter = e.key.text, amount = 1000 })
            call("add_event_chain_counter", { country = c1, chain = ch, counter = e.key.text, amount = -5000 })
        end
    end
end
call("begin_event_chain", { country = c1, chain = "no_such_chain", scope = scope })
call("begin_event_chain", { country = 999999, chain = chains[1], scope = scope })
call("add_event_chain_counter", { country = c1, chain = "no_such_chain", counter = "x", amount = 1 })
for i = 1, math.min(4, #chained) do
    local k = chained[i]
    call("begin_event_chain", { country = c2, chain = project_chain[k], scope = scope })
    call("enable_special_project", { country = c2, project = k, scope = scope, location = { kind = "planet", id = p1 }, wait = 10 })
    call("enable_special_project", { country = c2, project = k, scope = scope, location = { kind = "system", id = systems_[1] } })
end
for i = 1, math.min(4, #projects) do
    local k = projects[i]
    call("enable_special_project", { country = c3, project = k, scope = scope, location = { kind = "ship", id = ships[1] }, wait = 3.7 })
end
call("enable_special_project", { country = c3, project = "no_such_project", scope = scope })
call("enable_special_project", { country = 999999, project = projects[1], scope = scope })
for i = 1, math.min(2, #chained) do
    call("end_event_chain", { country = c2, chain = project_chain[chained[i]] })
end
call("end_event_chain", { country = c1, chain = counted[1] })
call("end_event_chain", { country = c1, chain = counted[1] })
call("abort_special_project", { country = c3, project = projects[1] })
call("abort_special_project", { country = c3, project = projects[1] })
call("abort_special_project", { country = 999999, project = projects[1] })
ex("remove_project_research", c2, { 1, 2, 3 })
ex("special_project_def", projects[1])

-- sites and first contacts
local sites, fcs = world.all("sites"), world.all("first_contact")
out[#out + 1] = "sites " .. #sites .. " first contacts " .. #fcs
call("set_site_progress_locked", { kind = "archaeological_site", id = sites[1], locked = true })
call("set_site_progress_locked", { kind = "archaeological_site", id = sites[1], locked = false })
call("set_site_progress_locked", { kind = "archaeological_site", id = sites[1], locked = false })
call("set_site_progress_locked", { kind = "first_contact", id = fcs[1], locked = true })
call("set_site_progress_locked", { kind = "first_contact", id = fcs[1], locked = false })
call("set_site_progress_locked", { kind = "archaeological_site", id = 999999, locked = true })
call("set_site_progress_locked", { kind = "first_contact", id = 999999, locked = true })
call("set_site_progress_locked", { kind = "planet", id = p1, locked = true })

-- leaders
local leaders = world.all("leaders")
call("add_experience", { kind = "leader", id = leaders[1], amount = 150 })
call("add_experience", { kind = "leader", id = leaders[2], amount = 5000 })
call("add_experience", { kind = "leader", id = 999999, amount = 1 })
call("add_experience", { kind = "country", id = c1, amount = 1 })

local rep = cr.report()
out[#out + 1] = (rep:gsub("\nevents:[^\n]*", ""))
return table.concat(out, "\n")

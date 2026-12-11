-- simscript/handlers/empire_shared.lua : the helpers the empire area's Lua files share (`H`), made
-- by empire.lua until wave 4 moved its own keywords, empire_triggers.lua and empire_council.lua to
-- Rust (sim/src/script/handlers/empire.rs). The Rust area's setup calls this and hands the table to
-- empire_effects, empire_pops, empire_leaders and empire_species (empire B), which still need it;
-- it goes with them. It registers no keyword (numeric and boolean register when called).

return function(eval)
    local I = eval._internal
    local S, NONE, compare, push, yes, sync = I.S, I.NONE, I.compare, I.push, I.yes, I.sync
    local TRIG, EFF, LINKS, LISTS, TVAL = eval.TRIG, eval.EFF, eval.LINKS, eval.LISTS, eval.TVAL
    local E = I.E
    local world = require("engine.world")
    local floor = math.floor

    -- ------------------------------------------------------------------------------------------
    -- helpers

    local function unq(v)
        return type(v) == "string" and (v:gsub('"', "")) or v
    end
    local function obj(kind, id)
        if kind == nil or id == nil then return nil end
        return world.object(kind, id)
    end
    local function field(o, k)
        return o and world.field(o, k)
    end
    local function num(v)
        return tonumber(v) or 0
    end
    local function defs()
        return require("engine.defs")
    end
    -- a definition's block (engine.defs), and its file
    local function def(dir, key)
        if not key then return nil end
        local d = defs().get(dir, key)
        return d and d.block, d and d.file
    end
    local function dfield(block, key)
        return block and defs().field(block, key)
    end
    -- the tokens of a list block (`tags = { a b }`)
    local function tokens(block)
        local out = {}
        if type(block) ~= "table" then return out end
        for _, x in ipairs(block) do
            if x.text then out[#out + 1] = unq(x.text) end
        end
        return out
    end
    local function set_of(list)
        local s = {}
        for _, k in ipairs(list) do s[k] = true end
        return s
    end
    -- a block trigger's or effect's parameters: { [key] = statement } (the first of each), keys
    -- lowercased
    local function params(e)
        local t = {}
        if e.value.text then return t end
        for _, x in ipairs(e.value) do
            if x.op and x.key then
                local k = x.key.text:lower()
                if t[k] == nil then t[k] = x end
            end
        end
        return t
    end
    local function text_of(x)
        return x and x.value.text and unq(x.value.text) or nil
    end
    -- the scope a statement's text names (`who = root`), or nil
    local function target(x, ctx)
        if not x or not x.value.text then return nil end
        local found, sc = eval.resolve(x.value.text, ctx, x)
        if found and sc and sc ~= NONE then return sc end
        return nil
    end
    -- `<trigger> <op> <value>`, or `<trigger> = { value <op> n }`
    local function compare_value(v, e, ctx)
        if v == nil then return false end
        if e.value.text then
            return compare(v, e.op, eval.value(e.value, ctx, e))
        end
        local p = params(e)
        local x = p.value
        if not x then return false end
        return compare(v, x.op, eval.value(x.value, ctx, x))
    end
    -- a numeric trigger on some scope kinds; also a value (trigger:<name>): value(sc, ctx, e) ->
    -- number or nil (nil: the comparison false, the value 0)
    local function numeric(name, kinds, value)
        local ok = kinds and set_of(kinds)
        TRIG[name] = function(e, ctx)
            local sc = ctx.this
            if ok and not ok[sc.kind] then return false end
            sync()
            return compare_value(value(sc, ctx, e), e, ctx)
        end
        TVAL[name] = function(ctx, e)
            local sc = ctx.this
            if ok and not ok[sc.kind] then return 0 end
            sync()
            return value(sc, ctx, e) or 0
        end
    end
    -- a yes/no trigger: f(sc, ctx, e) -> bool or nil (nil: false for both yes and no)
    local function boolean(name, kinds, f)
        local ok = kinds and set_of(kinds)
        TRIG[name] = function(e, ctx)
            local sc = ctx.this
            if ok and not ok[sc.kind] then return false end
            sync()
            local r = f(sc, ctx, e)
            if r == nil then return false end
            return r == yes(e)
        end
    end
    local function today()
        return eval.today()
    end
    -- days since 1.1.1 of a "y.m.d" date (360-day years)
    local function days_of(d)
        local y, m, dd = tostring(d or ""):gsub('"', ""):match("^(-?%d+)%.(%d+)%.(%d+)")
        if not y then return nil end
        return (tonumber(y) * 12 + tonumber(m) - 1) * 30 + tonumber(dd) - 1
    end
    local function now_days()
        return days_of(tostring(world.meta.date or "")) or 0
    end
    -- a planet's owner (its `owner`; none: nil). E.owner_of answers starbases, ships and fleets only
    local function planet_owner(pid)
        local p = pid and world.object("planet", pid)
        local o = p and tonumber(world.field(p, "owner"))
        if not o or o == 4294967295 then return nil end
        return o
    end
    -- a colony's owner: its planet's, or for a colony carried by a ship (4.6 arks) the ship's fleet's
    local function colony_owner(cid)
        local p = world.colony_planet and world.colony_planet[cid]
        if p then return planet_owner(p) end
        local o = world.colony_owner and world.colony_owner(cid)
        if o and o ~= 4294967295 then return o end
        return nil
    end
    local function country_of(sc)
        if not sc or sc == NONE then return nil end
        if sc.kind == "country" then return sc.id end
        if sc.kind == "planet" then return planet_owner(sc.id) end
        if sc.kind == "colony" then return colony_owner(sc.id) end
        -- (a leader's country, a pop group's planet's owner)
        if sc.kind == "leader" then
            local l = world.object("leader", sc.id)
            local c = l and tonumber(world.field(l, "country"))
            if c then return c end
        elseif sc.kind == "pop_group" then
            local g = world.object("pop_groups", sc.id)
            local col = g and tonumber(world.field(g, "planet"))
            if col then return colony_owner(col) end
        end
        if E and E.owner_of then
            local o = E.owner_of(sc.kind, sc.id)
            if o then return o end
        end
        return nil
    end
    local function country(sc)
        local id = country_of(sc)
        return id and obj("country", id), id
    end
    local function gov(c)
        return field(c, "government")
    end
    -- the colony of a planet scope (world.planet_colony), and the planet of a colony
    local function colony_of_planet(pid)
        for col, p in pairs(world.colony_planet or {}) do
            if p == pid then return col end
        end
        return nil
    end
    -- the pop groups of a scope: a pop group; a planet's; a country's (its planets'); a pop faction's
    local function pop_groups(sc)
        local out = {}
        if sc.kind == "pop_group" then
            out[1] = sc.id
        elseif sc.kind == "planet" then
            for _, g in ipairs(world.pop_groups_of[sc.id] or {}) do out[#out + 1] = g end
        elseif sc.kind == "country" then
            for _, p in ipairs(E.colonies(sc.id)) do
                for _, g in ipairs(world.pop_groups_of[p] or {}) do out[#out + 1] = g end
            end
        elseif sc.kind == "pop_faction" then
            local f = obj("pop_factions", sc.id)
            for _, g in ipairs(world.list(field(f, "pop_groups"))) do out[#out + 1] = tonumber(g) end
        elseif sc.kind == "sector" then
            local s = obj("sector", sc.id)
            local systems = set_of(world.list(field(s, "systems")))
            local c = obj("country", tonumber(field(s, "owner")))
            for _, p in ipairs(c and E.colonies(tonumber(field(s, "owner"))) or {}) do
                local pl = obj("planet", p)
                local coord = field(pl, "coordinate")
                if coord and systems[tostring(field(coord, "origin"))] then
                    for _, g in ipairs(world.pop_groups_of[p] or {}) do out[#out + 1] = g end
                end
            end
        end
        return out
    end
    local function group(id)
        return obj("pop_groups", id)
    end
    local function group_size(g)
        return num(field(group(g), "size"))
    end
    local function group_species(g)
        local key = field(group(g), "key")
        return type(key) == "table" and tonumber(field(key, "species")) or nil
    end
    local function group_category(g)
        local key = field(group(g), "key")
        return type(key) == "table" and unq(field(key, "category")) or nil
    end
    -- a pop group's colony (its `planet` field holds the colony id), planet and owner
    local function group_colony(g)
        return tonumber(field(group(g), "planet"))
    end
    local function group_planet(g)
        local col = group_colony(g)
        return col and world.colony_planet and world.colony_planet[col] or col
    end
    local function group_owner(g)
        local p = group_planet(g)
        return p and planet_owner(p) or nil
    end
    -- the species of a scope (E.species_of: a pop group's, a leader's, an army's, a country's
    -- founder species, a species itself)
    local function species_of(sc)
        if not sc or sc == NONE then return nil end
        if sc.kind == "species" then return sc.id end
        return E.species_of and E.species_of(sc.kind, sc.id) or nil
    end
    local function species(id)
        return obj("species", id)
    end
    local function base_of(sid)
        local s = species(sid)
        return s and (tonumber(field(s, "base_ref")) or sid) or nil
    end
    local function species_traits(sid)
        local out = {}
        for _, t in ipairs(world.fields(field(species(sid), "traits"), "trait") or {}) do
            out[#out + 1] = unq(type(t) == "table" and t.text or t)
        end
        return out
    end
    local function class_archetype(class)
        local b = def("common/species_classes", class)
        return unq(dfield(b, "archetype")) or "BIOLOGICAL"
    end
    local function archetype_of(sid)
        return class_archetype(unq(field(species(sid), "class")))
    end
    local function robotic_archetype(a)
        local b = def("common/species_archetypes", a)
        return b ~= nil and dfield(b, "robotic") == "yes"
    end
    -- a trait's definition, its cost (a number; a scripted cost evaluated in the country's scope)
    local function trait_def(key)
        return def("common/traits", key)
    end
    local function trait_cost(key, cid)
        local b, file = trait_def(key)
        local v = dfield(b, "cost")
        if tonumber(v) then return tonumber(v) end
        if type(v) == "table" and cid then
            local ok, r = pcall(eval.value, v, eval.new_ctx(S("country", cid), nil, nil, file), nil)
            if ok and tonumber(r) then return tonumber(r) end
        end
        return 0
    end
    local function is_leader_trait(b)
        return b ~= nil and dfield(b, "leader_class") ~= nil
    end
    -- the country's leaders (owned_leaders) and its recruitable ones (the leader module's pool)
    local function owned_leaders(c)
        local out = {}
        for _, k in ipairs(world.list(field(c, "owned_leaders"))) do out[#out + 1] = tonumber(k) end
        return out
    end
    local function pool_leaders(c)
        local out = {}
        for _, k in ipairs(world.list(world.path(c, "modules", "standard_leader_module", "leaders"))) do
            out[#out + 1] = tonumber(k)
        end
        return out
    end
    local function leader(id)
        return obj("leader", id)
    end
    local function leader_traits(l)
        local out = {}
        for _, t in ipairs(world.fields(l, "traits") or {}) do
            out[#out + 1] = unq(type(t) == "table" and t.text or t)
        end
        return out
    end
    -- the species rights entry of a species in a country (standard_species_rights_module: the
    -- species' own entry, the primary's, else the default)
    local function rights_entry(cid, sid)
        local c = obj("country", cid)
        local m = world.path(c, "modules", "standard_species_rights_module")
        if type(m) ~= "table" then return nil, false end
        local primary = field(m, "primary")
        if type(primary) == "table" and tonumber(field(primary, "species_index")) == sid then return primary, true end
        for _, b in ipairs(world.blocks(field(m, "species_rights"))) do
            if tonumber(field(b, "species_index")) == sid then return b, true end
        end
        return field(m, "default"), false
    end
    -- the ethics of a country (ethos.ethics) and of a pop group (ethos.ethics with their pops)
    local function country_ethics(c)
        local out = {}
        for _, v in ipairs(world.list(world.path(c, "ethos", "ethics"))) do out[#out + 1] = unq(v) end
        return out
    end
    local function group_ethics(g)
        local o = group(g)
        local names = world.list(world.path(o, "ethos", "ethics"))
        local pops = world.list(world.path(o, "ethos", "pops"))
        local out = {}
        for i, n in ipairs(names) do out[#out + 1] = { unq(n), tonumber(pops[i]) or 0 } end
        return out
    end
    local function councils(c)
        local out = {}
        for _, k in ipairs(world.list(field(gov(c), "council_positions"))) do
            local p = obj("council_positions", tonumber(k))
            if p then out[#out + 1] = p end
        end
        return out
    end

    -- ------------------------------------------------------------------------------------------
    -- scopes and the species lists' helpers


    local function scopes(kind, ids)
        local out = {}
        for i, id in ipairs(ids) do out[i] = S(kind, id) end
        return out
    end
    -- the species traits (common/traits without leader_class), in the database's order [I: by key]
    local species_trait_keys
    local function all_species_traits()
        if not species_trait_keys then
            species_trait_keys = {}
            for k, d in pairs(defs().folder("common/traits")) do
                if not is_leader_trait(d.block) then species_trait_keys[#species_trait_keys + 1] = k end
            end
            table.sort(species_trait_keys)
        end
        return species_trait_keys
    end
    -- the species of a scope's pops (CCountry::_ListSpecies @23c35b0, CColony::ListSpecies
    -- @28a50a0 [V]): exact (each sub-species) or one per base species, the first sub-species met
    -- standing for it; a country's: every pop group of its planets, a size 0 one and pre-sapients
    -- too; a planet's: the species with pops there
    local function scope_species(sc, by_base)
        local out, seen = {}, {}
        local groups
        if sc.kind == "ship" or sc.kind == "fleet" then
            groups = {}
        else
            groups = pop_groups(sc)
        end
        local every = sc.kind == "country"
        for _, g in ipairs(groups) do
            local s = group_species(g)
            if s and species(s) and (every or group_size(g) > 0) then
                local k = by_base and base_of(s) or s
                if k and not seen[k] then
                    seen[k] = true
                    out[#out + 1] = S("species", s)
                end
            end
        end
        return out
    end

    -- a game rule (common/game_rules: a trigger block) with this and from
    local function rule(name, this, from)
        local b, file = def("common/game_rules", name)
        if type(b) ~= "table" then return true end
        local c = eval.new_ctx(this, from, nil, file)
        return eval.trigger(b, c) == true
    end
    -- the game rule species_has_happiness (CCountry::SpeciesHasHappiness @23b6580 [V]): this the
    -- species, from the country (none without an owner)
    local function species_has_happiness(sid, cid)
        return rule("species_has_happiness", S("species", sid), cid and S("country", cid) or NONE)
    end

    local H = {
        I = I, S = S, E = E, NONE = NONE, world = world, unq = unq, obj = obj, field = field, num = num,
        def = def, dfield = dfield, tokens = tokens, set_of = set_of, params = params, text_of = text_of,
        target = target, compare_value = compare_value, numeric = numeric, boolean = boolean,
        days_of = days_of, now_days = now_days, country_of = country_of, country = country, gov = gov,
        pop_groups = pop_groups, group = group, group_size = group_size, group_species = group_species,
        group_category = group_category, group_owner = group_owner, group_planet = group_planet, group_colony = group_colony,
        species_of = species_of, species = species, base_of = base_of, species_traits = species_traits,
        archetype_of = archetype_of, class_archetype = class_archetype, robotic_archetype = robotic_archetype,
        trait_def = trait_def, trait_cost = trait_cost, is_leader_trait = is_leader_trait,
        owned_leaders = owned_leaders, pool_leaders = pool_leaders, leader = leader,
        leader_traits = leader_traits, rights_entry = rights_entry, country_ethics = country_ethics,
        group_ethics = group_ethics, councils = councils, scopes = scopes, all_species_traits = all_species_traits,
        planet_owner = planet_owner,
        scope_species = scope_species, colony_of_planet = colony_of_planet, now_days = now_days,
    }
    H.rule = rule
    -- the country's runtime-only last changed policy group (CCountry +0x2a98: set by ChangePolicy,
    -- not saved [V]); the policy effects and commands set it, last_changed_policy reads it
    H.last_policy = {}
    H.species_has_happiness = species_has_happiness
    return H
end

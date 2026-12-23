-- simscript/handlers/ideology.lua : the ideologies of 4.6 (Corona Borealis): the `ideology` scope,
-- its links and iterators, its triggers and values, its effects (docs/script_ideology.md).
--
-- Read from the 4.6.1 save, not from the binary (the 4.6 builds have no symbols): every field
-- named here is one a 4.6.1 save writes [V: humanorder4 2250.09.28]:
--   ideologies = { ideologies = { <id> = { type origin custodian flag name tenet_info = { { tenet
--     cooldown } } affected_empires = { <country> = { faction } } emitters = { { emitter = { scope
--     id owner } reach } } low_priority_emitters = { ... } systems_within_reach = { { system
--     emitter reach } } advocates = { <leader> ... } pending_tenets last_reroll_date
--     custody_cooldown_date flags } } }
--   tenets = { <id> = { type tier } }                         (a top-level store)
--   country.modules.standard_ideology_module = { intel = { <ideology> = { intel max_reached_intel } }
--     detected_ideologies = { ... } adopted_ideology stage_durations = { { start end } ... } index
--     value past_monthly_strength_values past_monthly_strength_momenta pending_levels }
--   country.modules.standard_diplomacy_module.ideological_rivals = { <country> ... }
--   galactic_object.ideology (the ideology prevailing in the system), pop_factions.ideology,
--   a leader's location `type = ideology id = <ideology>` (an advocate)
-- The definitions are common/ideologies (types: ethic, faction, reach, strength_level,
-- on_destroy), common/ideologies/tenets and common/ideologies/actions.
--
-- What the save does not keep is said where it is used, marked [I] (inferred from the
-- documentation and the vanilla script that uses it).

return function(eval)
    local H = require("simscript.handlers.diplomacy_common")(eval)
    local I = eval._internal
    local TRIG, EFF, LINKS, LISTS = eval.TRIG, eval.EFF, eval.LINKS, eval.LISTS
    local D, world, defs = H.D, H.world, H.defs
    local S, NONE, compare, yes, sync = H.S, H.NONE, I.compare, H.yes, H.sync
    local NO_ID = H.NO_ID
    local floor = math.floor

    world.KINDS.ideology = world.KINDS.ideology or "ideologies"
    world.KINDS.pop_faction = world.KINDS.pop_faction or "pop_factions"
    H.STORE.ideology = "ideologies"
    H.STORE.tenet = "tenets"

    local function unq(t) return t and (tostring(t):gsub('"', "")) or nil end
    local function ref(v) v = tonumber(v) return (v and v ~= NO_ID) and v or nil end
    local function field(o, k) return o and world.field(o, k) or nil end
    local function num(v) return tonumber(v) or 0 end

    -- ------------------------------------------------------------------------------------------
    -- the objects

    local function ideo(id) return id and H.object("ideology", id) or nil end
    local function all_ideologies()
        local out = {}
        for _, id in ipairs(H.all("ideology")) do
            if ideo(id) then out[#out + 1] = id end
        end
        return out
    end
    local function type_of(i) return unq(field(i, "type")) end
    local function def_of(i) return H.def("common/ideologies", type_of(i)) end
    -- the ideology's ethic (its type's `ethic`: a fanatic ethic or gestalt)
    local function ethic_of(i)
        local d = def_of(i)
        return d and unq(H.def_field(d, "ethic")) or nil
    end
    local function country_obj(c) return c and world.object("country", c) or nil end
    local function module_of(c, create)
        local o = country_obj(c)
        if not o then return nil end
        if not create then return world.path(o, "modules", "standard_ideology_module") end
        return world.child(world.child(o, "modules"), "standard_ideology_module")
    end
    -- the ideology a country adopted (its module's adopted_ideology), or nil
    local function adopted(c)
        local m = module_of(c)
        local id = m and ref(field(m, "adopted_ideology"))
        return (id and ideo(id)) and id or nil
    end
    local function adopters(id)
        local out = {}
        for _, c in ipairs(world.all("country")) do
            if D.alive(c) and adopted(c) == id then out[#out + 1] = c end
        end
        return out
    end
    -- the countries an ideology affects (its affected_empires' keys), in the save's order
    local function affected(i)
        local out = {}
        local b = field(i, "affected_empires")
        if type(b) == "table" then
            for _, e in ipairs(b) do
                local c = e.op and e.key and ref(e.key.text)
                if c and D.alive(c) then out[#out + 1] = c end
            end
        end
        return out
    end
    local function affected_entry(i, c)
        local b = field(i, "affected_empires")
        if type(b) ~= "table" then return nil end
        for _, e in ipairs(b) do
            if e.op and e.key and tonumber(e.key.text) == c then return e end
        end
        return nil
    end
    -- an emitter entry's object: { scope id owner }, its reach
    local function emitters(i, low)
        local out = {}
        for _, key in ipairs(low == nil and { "emitters", "low_priority_emitters" } or { low and "low_priority_emitters" or "emitters" }) do
            local b = field(i, key)
            if type(b) == "table" then
                for _, e in ipairs(b) do
                    if not e.op and type(e) == "table" and e.text == nil then
                        local em = world.field(e, "emitter")
                        if type(em) == "table" then
                            out[#out + 1] = { block = e, list = b, scope = unq(world.field(em, "scope")),
                                id = tonumber(world.field(em, "id")), owner = ref(world.field(em, "owner")),
                                reach = num(world.field(e, "reach")), low = key == "low_priority_emitters" }
                        end
                    end
                end
            end
        end
        return out
    end
    -- the systems an ideology's emitters reach: { system, owner, reach }
    local function reached(i)
        local out = {}
        local b = field(i, "systems_within_reach")
        if type(b) == "table" then
            for _, e in ipairs(b) do
                if not e.op and type(e) == "table" and e.text == nil then
                    local em = world.field(e, "emitter")
                    out[#out + 1] = { system = tonumber(world.field(e, "system")),
                        owner = type(em) == "table" and ref(world.field(em, "owner")) or nil,
                        reach = num(world.field(e, "reach")) }
                end
            end
        end
        return out
    end
    -- the ideology prevailing in a system (its `ideology`)
    local function system_ideology(sid)
        local s = sid and world.object("galactic_object", sid)
        local id = s and ref(world.field(s, "ideology"))
        return (id and ideo(id)) and id or nil
    end
    -- the tenets an ideology holds (tenet_info -> the tenets store): { id, type, tier }
    local function tenets_of(i)
        local out = {}
        local b = field(i, "tenet_info")
        if type(b) == "table" then
            for _, e in ipairs(b) do
                if not e.op and type(e) == "table" and e.text == nil then
                    local tid = tonumber(world.field(e, "tenet"))
                    local t = tid and H.object("tenet", tid)
                    if t then out[#out + 1] = { id = tid, type = unq(world.field(t, "type")), tier = num(world.field(t, "tier")), entry = e } end
                end
            end
        end
        return out
    end
    local function country_tenets(c)
        local id = adopted(c)
        return id and tenets_of(ideo(id)) or {}
    end

    -- the scope's ideology (an ideology scope only)
    local function this_ideology(ctx)
        local sc = ctx.this
        if sc and sc.kind == "ideology" and ideo(sc.id) then return sc.id, ideo(sc.id) end
        return nil
    end
    -- the ideology a text names: an ideology scope, or a scope that has one (its `ideology` link)
    local ideology_of_scope
    local function ideology_named(text, ctx, e)
        local sc = H.scope_of(text, ctx, e)
        if not sc then return nil end
        if sc.kind == "ideology" then return ideo(sc.id) and sc.id or nil end
        return ideology_of_scope(sc)
    end
    local function param_ideology(block, ctx)
        local x = H.param(block, "ideology")
        return x and x.value.text and ideology_named(x.value.text, ctx, x) or nil, x
    end

    -- ------------------------------------------------------------------------------------------
    -- the scope links

    -- the colony a planet or colony scope is, and its system
    local R = require("engine.script.runtime")
    local function system_of(sc)
        local ok, s = pcall(R.system_of, sc.kind, sc.id)
        return ok and s or nil
    end
    local function faction(fid) return fid and world.object("pop_factions", fid) or nil end

    -- ideology: a country's adopted one, a system's prevailing one (a planet's and a colony's: their
    -- system's), a faction's, a federation's (its leader's [I])
    ideology_of_scope = function(sc)
        if not sc or sc == NONE then return nil end
        if sc.kind == "ideology" then return ideo(sc.id) and sc.id or nil end
        if sc.kind == "country" then return adopted(sc.id) end
        if sc.kind == "pop_faction" then
            local id = ref(field(faction(sc.id), "ideology"))
            return (id and ideo(id)) and id or nil
        end
        if sc.kind == "federation" then
            local f = world.object("federation", sc.id)
            local leader = f and ref(world.field(f, "leader"))
            return leader and adopted(leader) or nil
        end
        if sc.kind == "system" or sc.kind == "planet" or sc.kind == "colony" then
            return system_ideology(system_of(sc))
        end
        return nil
    end
    LINKS["ideology"] = function(cur)
        local id = ideology_of_scope(cur)
        return id and S("ideology", id) or nil
    end
    -- advocate: the country's leader that advocates its adopted ideology (the ideology's
    -- `advocates`, the leader's location `type = ideology`)
    local function advocate_of(c)
        local id = adopted(c)
        local i = ideo(id)
        for _, l in ipairs(world.list(field(i, "advocates"))) do
            local lid = tonumber(l)
            local lo = lid and world.object("leader", lid)
            if lo and tonumber(world.field(lo, "country")) == c then return lid end
        end
        return nil
    end
    LINKS["advocate"] = function(cur)
        if cur.kind ~= "country" then return nil end
        local l = advocate_of(cur.id)
        return l and S("leader", l) or nil
    end

    -- ------------------------------------------------------------------------------------------
    -- the iterators

    local function scopes(kind, ids)
        local out = {}
        for i, id in ipairs(ids) do out[i] = S(kind, id) end
        return out
    end
    LISTS["ideology"] = function() sync() return scopes("ideology", all_ideologies()) end
    LISTS["adopting_country"] = function(sc)
        if sc.kind ~= "ideology" then return {} end
        sync()
        return scopes("country", adopters(sc.id))
    end
    LISTS["affected_country"] = function(sc)
        if sc.kind ~= "ideology" or not ideo(sc.id) then return {} end
        sync()
        return scopes("country", affected(ideo(sc.id)))
    end
    -- the systems an ideology's emitters reach (systems_within_reach, each once), and those where
    -- it prevails (their `ideology`) [I: "within reach" is the prevailing set]
    local function reach_systems(id, prevailing)
        local out, seen = {}, {}
        for _, r in ipairs(reached(ideo(id))) do
            local s = r.system
            if s and not seen[s] and (not prevailing or system_ideology(s) == id) then
                seen[s] = true
                out[#out + 1] = s
            end
        end
        return out
    end
    LISTS["system_within_emitter_reach"] = function(sc)
        if sc.kind ~= "ideology" or not ideo(sc.id) then return {} end
        sync()
        return scopes("system", reach_systems(sc.id, false))
    end
    LISTS["system_within_reach"] = function(sc)
        if sc.kind ~= "ideology" or not ideo(sc.id) then return {} end
        sync()
        return scopes("system", reach_systems(sc.id, true))
    end
    -- the countries whose emitters reach a system, any ideology's
    LISTS["ideology_emitter_country"] = function(sc)
        if sc.kind ~= "system" then return {} end
        sync()
        local out, seen = {}, {}
        for _, id in ipairs(all_ideologies()) do
            for _, r in ipairs(reached(ideo(id))) do
                if r.system == sc.id and r.owner and not seen[r.owner] and D.alive(r.owner) then
                    seen[r.owner] = true
                    out[#out + 1] = r.owner
                end
            end
        end
        return scopes("country", out)
    end
    -- a country's revealed ideologies: its module's detected_ideologies, and its own adopted one
    -- [I: the adopted one counts as revealed]
    local function revealed(c)
        local out, seen = {}, {}
        local a = adopted(c)
        if a then out[1], seen[a] = a, true end
        local m = module_of(c)
        for _, v in ipairs(world.list(field(m, "detected_ideologies"))) do
            local id = tonumber(v)
            if id and not seen[id] and ideo(id) then
                seen[id] = true
                out[#out + 1] = id
            end
        end
        return out
    end
    LISTS["revealed_ideology"] = function(sc)
        if sc.kind ~= "country" then return {} end
        sync()
        return scopes("ideology", revealed(sc.id))
    end
    -- a country's ideological rivals (standard_diplomacy_module.ideological_rivals)
    local function rivals(c)
        local o = country_obj(c)
        local out = {}
        for _, v in ipairs(world.list(o and world.path(o, "modules", "standard_diplomacy_module", "ideological_rivals"))) do
            local r = tonumber(v)
            if r and D.alive(r) then out[#out + 1] = r end
        end
        return out
    end
    LISTS["ideological_rival_country"] = function(sc)
        if sc.kind ~= "country" then return {} end
        sync()
        return scopes("country", rivals(sc.id))
    end

    -- the factions every pop group is a member of: group -> { faction ids }; a faction's members
    local function memberships()
        local of = {}
        for _, fid in ipairs(world.all("pop_factions")) do
            local f = faction(fid)
            for _, v in ipairs(world.list(f and world.field(f, "members"))) do
                local g = tonumber(v)
                if g then
                    local l = of[g]
                    if not l then l = {} of[g] = l end
                    l[#l + 1] = fid
                end
            end
        end
        return of
    end
    -- the ideologies a pop group follows: those of the factions it is a member of [I]
    local function followed(gid, of)
        of = of or memberships()
        local out, seen = {}, {}
        for _, fid in ipairs(of[gid] or {}) do
            local id = ref(field(faction(fid), "ideology"))
            if id and ideo(id) and not seen[id] then
                seen[id] = true
                out[#out + 1] = id
            end
        end
        return out
    end
    LISTS["followed_ideology"] = function(sc)
        if sc.kind ~= "pop_group" then return {} end
        sync()
        return scopes("ideology", followed(sc.id))
    end

    -- ------------------------------------------------------------------------------------------
    -- pops and followers

    local function group_size(gid)
        local g = world.object("pop_groups", gid)
        return g and num(world.field(g, "size")) or 0
    end
    -- the pop groups of a scope: a country's, a colony's or planet's, a faction's members, a pop
    -- group itself
    local function groups_of(sc)
        if sc.kind == "pop_group" then return { sc.id } end
        if sc.kind == "pop_faction" then
            local out = {}
            for _, v in ipairs(world.list(field(faction(sc.id), "members"))) do out[#out + 1] = tonumber(v) end
            return out
        end
        if sc.kind == "country" then
            local out = {}
            for _, s in ipairs(LISTS.owned_pop_group(sc) or {}) do out[#out + 1] = s.id end
            return out
        end
        if sc.kind == "planet" or sc.kind == "colony" then
            local pid = sc.kind == "planet" and sc.id or (world.colony_planet and world.colony_planet[sc.id])
            local out = {}
            for _, g in ipairs(pid and world.pop_groups_of and world.pop_groups_of[pid] or {}) do out[#out + 1] = g end
            return out
        end
        return {}
    end
    -- (pops following `want` (an id, or "any"), all pops) in a scope
    local function following(sc, want)
        local of = memberships()
        local total, with = 0, 0
        for _, gid in ipairs(groups_of(sc)) do
            local n = group_size(gid)
            total = total + n
            local f = followed(gid, of)
            local hit = false
            if want == "any" then
                hit = #f > 0
            else
                for _, id in ipairs(f) do if id == want then hit = true break end end
            end
            if hit then with = with + n end
        end
        return with, total
    end
    -- an ideology's followers: the members of the factions that carry it
    local function followers(id, country)
        local n = 0
        for _, fid in ipairs(world.all("pop_factions")) do
            local f = faction(fid)
            if f and ref(world.field(f, "ideology")) == id
                and (country == nil or tonumber(world.field(f, "country")) == country) then
                for _, v in ipairs(world.list(world.field(f, "members"))) do n = n + group_size(tonumber(v)) end
            end
        end
        return n
    end

    -- ------------------------------------------------------------------------------------------
    -- ethics

    local function ethic_def(name) return name and H.def("common/ethics", name) or nil end
    local function ethic_regular(name)
        local d = ethic_def(name)
        return d and unq(H.def_field(d, "regular_variant")) or name
    end
    -- an ethic's level: regular 1, fanatic 2, absolute 3 (the variant it names) [I]
    local function ethic_level(name)
        local d = ethic_def(name)
        if not d then return 0 end
        if H.def_field(d, "regular_variant") == nil then return 1 end
        if H.def_field(d, "fanatic_variant") ~= nil then return 3 end
        return 2
    end
    local function ethic_category(name)
        local d = ethic_def(name)
        if not d then return nil end
        return unq(H.def_field(d, "category")), H.def_field(d, "category_opposite") == "yes"
    end
    -- the ethics a scope holds: a country's and a pop group's ethos, a leader's ethic, a faction's
    -- guiding ethic, an ideology's ethic
    local function ethics_of(sc)
        local out = {}
        if sc.kind == "country" or sc.kind == "pop_group" then
            local o = world.object(sc.kind == "country" and "country" or "pop_groups", sc.id)
            for _, v in ipairs(world.list(o and world.path(o, "ethos", "ethics"))) do out[#out + 1] = unq(v) end
            for _, v in ipairs(o and type(world.field(o, "ethos")) == "table" and world.fields(world.field(o, "ethos"), "ethic") or {}) do
                if type(v) == "string" then out[#out + 1] = unq(v) end
            end
        elseif sc.kind == "leader" then
            local l = world.object("leader", sc.id)
            local e = l and unq(world.field(l, "ethic"))
            if e then out[1] = e end
        elseif sc.kind == "pop_faction" then
            local f = faction(sc.id)
            local d = f and H.def("common/pop_faction_types", unq(world.field(f, "type")))
            local e = d and unq(H.def_field(d, "guiding_ethic"))
            if e then out[1] = e end
        elseif sc.kind == "ideology" then
            local e = ethic_of(ideo(sc.id))
            if e then out[1] = e end
        end
        return out
    end
    -- same: one of the scope's ethics is the ideology's ethic in any variant; opposite: one is in its
    -- category on the other side
    local function ethic_relation(sc, id, opposite, fanatic_only)
        local e = ethic_of(ideo(id))
        if not e then return false end
        local reg = ethic_regular(e)
        local cat, side = ethic_category(e)
        for _, x in ipairs(ethics_of(sc)) do
            if opposite then
                local c2, s2 = ethic_category(x)
                if cat and c2 == cat and s2 ~= side then return true end
            elseif ethic_regular(x) == reg and (not fanatic_only or ethic_level(x) >= 2) then
                return true
            end
        end
        return false
    end

    -- ------------------------------------------------------------------------------------------
    -- triggers and values

    -- a numeric trigger that is also a value, with its parameter block: value(ctx, block)
    local function ptrig(k, value)
        TRIG[k] = function(e, ctx)
            sync()
            return H.compare_value(value(ctx, e.value.text == nil and e.value or {}, e), e, ctx)
        end
        if eval.TRIGGER_VALUES then
            eval.TRIGGER_VALUES[k] = function(ctx, se)
                sync()
                return value(ctx, se and se.value or {}, se) or 0
            end
        end
    end
    -- a `<k> = <ideology>` trigger
    local function itrig(k, test)
        TRIG[k] = function(e, ctx)
            sync()
            local id = e.value.text and ideology_named(e.value.text, ctx, e)
            if not id then return false end
            return test(ctx, id) == true
        end
    end
    local function this_country(ctx) return H.this_country(ctx) end
    local function country_module(ctx)
        local c = this_country(ctx)
        return c and module_of(c), c
    end

    -- ideologies_enabled: the galaxy's game rule (galaxy.ideologies_enabled)
    TRIG["ideologies_enabled"] = function(e, ctx)
        local g = H.top("galaxy")
        local on = g and world.field(g, "ideologies_enabled") == "yes" or false
        return on == yes(e)
    end

    -- adopted_ideology_level: the module's strength level (`index`), -1 without an ideology [I]
    ptrig("adopted_ideology_level", function(ctx)
        local m, c = country_module(ctx)
        if not c then return nil end
        if not adopted(c) then return -1 end
        return num(field(m, "index"))
    end)
    -- ideological_strength: the module's `value`
    ptrig("ideological_strength", function(ctx)
        local m, c = country_module(ctx)
        if not c then return nil end
        return adopted(c) and num(field(m, "value")) or 0
    end)
    -- ideological_strength_percent: the value over the last stage's end
    ptrig("ideological_strength_percent", function(ctx)
        local m, c = country_module(ctx)
        if not c or not adopted(c) then return c and 0 or nil end
        local top = 0
        local st = field(m, "stage_durations")
        if type(st) == "table" then
            for _, b in ipairs(st) do
                if not b.op and type(b) == "table" and b.text == nil then top = math.max(top, num(world.field(b, "end"))) end
            end
        end
        return top > 0 and num(field(m, "value")) / top or 0
    end)
    local function last_of(m, key)
        local l = world.list(field(m, key))
        return tonumber(l[#l]), tonumber(l[#l - 1])
    end
    -- ideological_momentum: the last month's momentum (past_monthly_strength_momenta) [I]
    ptrig("ideological_momentum", function(ctx)
        local m, c = country_module(ctx)
        if not c then return nil end
        return adopted(c) and (last_of(m, "past_monthly_strength_momenta") or 0) or 0
    end)
    -- last_ideology_increase: the last monthly change of past_monthly_strength_values [I]
    ptrig("last_ideology_increase", function(ctx)
        local m, c = country_module(ctx)
        if not c then return nil end
        local a, b = last_of(m, "past_monthly_strength_values")
        return (adopted(c) and a and b) and (a - b) or 0
    end)
    -- is_momentum_pending: levels gained and not yet applied (pending_levels) [I]
    TRIG["is_momentum_pending"] = function(e, ctx)
        sync()
        local m, c = country_module(ctx)
        local r = c ~= nil and adopted(c) ~= nil and num(field(m, "pending_levels")) ~= 0
        return r == yes(e)
    end
    -- is_ideology_stagnating: an adopted ideology whose strength did not grow last month [I]
    TRIG["is_ideology_stagnating"] = function(e, ctx)
        sync()
        local m, c = country_module(ctx)
        local r = false
        if c and adopted(c) then
            local a, b = last_of(m, "past_monthly_strength_values")
            r = a ~= nil and b ~= nil and a <= b
        end
        return r == yes(e)
    end
    -- ideology_intel = { ideology value }: the module's intel towards the ideology
    local function intel_of(c, id)
        local m = module_of(c)
        local b = field(m, "intel")
        local x = type(b) == "table" and world.field(b, tostring(id))
        return type(x) == "table" and num(world.field(x, "intel")) or 0
    end
    ptrig("ideology_intel", function(ctx, block)
        local c = this_country(ctx)
        local id = param_ideology(block, ctx)
        if not c or not id then return nil end
        return intel_of(c, id)
    end)
    -- total_intel_towards_adopting_countries = { who value }: who's intel towards the ideology,
    -- once per adopting country other than who [I]
    ptrig("total_intel_towards_adopting_countries", function(ctx, block)
        local id = this_ideology(ctx)
        local who = H.param_country(block, "who", ctx)
        if not id or not who then return nil end
        local n = 0
        for _, c in ipairs(adopters(id)) do
            if c ~= who then n = n + intel_of(who, id) end
        end
        return n
    end)

    -- tenets: the adopted ideology's (tenet_info)
    local function tenet_param(block, ctx)
        local t = H.param_text(block, "tenet")
        return unq(t)
    end
    TRIG["has_active_tenet"] = function(e, ctx)
        sync()
        local c = this_country(ctx)
        local want = unq(e.value.text)
        if not c or not want then return false end
        for _, t in ipairs(country_tenets(c)) do
            if t.type == want and t.tier > 0 then return true end
        end
        return false
    end
    ptrig("get_tenet_tier", function(ctx, block)
        local c = this_country(ctx)
        if not c then return nil end
        local want = tenet_param(block, ctx)
        for _, t in ipairs(country_tenets(c)) do
            if t.type == want then return t.tier end
        end
        return 0
    end)
    ptrig("num_tenets", function(ctx)
        local c = this_country(ctx)
        return c and #country_tenets(c) or nil
    end)
    -- num_active_tenets: those with a tier [I: a tier 0 tenet is held but locked]
    ptrig("num_active_tenets", function(ctx)
        local c = this_country(ctx)
        if not c then return nil end
        local n = 0
        for _, t in ipairs(country_tenets(c)) do if t.tier > 0 then n = n + 1 end end
        return n
    end)

    -- followers_amount (ideology): its factions' members; galactic_strength: that over the galaxy's
    -- potential followers (the save's num_potential_followers) [I]
    ptrig("followers_amount", function(ctx)
        local id = this_ideology(ctx)
        return id and followers(id) or nil
    end)
    ptrig("galactic_strength", function(ctx)
        local id = this_ideology(ctx)
        if not id then return nil end
        local all = num(world.meta and world.meta.num_potential_followers)
        return all > 0 and math.min(1, followers(id) / all) or 0
    end)
    -- ideology_followers_amount = { ideology value } (country): the country's followers of it
    ptrig("ideology_followers_amount", function(ctx, block)
        local c = this_country(ctx)
        local id = param_ideology(block, ctx)
        if not c or not id then return nil end
        return followers(id, c)
    end)
    -- pop_ideology_amount / pop_ideology_percentage = { amount|percentage <op> n ideology =|!= x|any }
    local function pop_ideology(ctx, block)
        local sc = ctx.this
        if not sc or sc == NONE then return nil end
        local x = H.param(block, "ideology")
        local want
        if x and x.value.text then
            want = x.value.text:lower() == "any" and "any" or ideology_named(x.value.text, ctx, x)
        end
        if want == nil then want = "any" end
        local with, total = following(sc, want)
        if x and x.op == "!=" then with = total - with end
        return with, total
    end
    local function pop_ideology_trigger(k, as_percent)
        TRIG[k] = function(e, ctx)
            sync()
            if e.value.text then return false end
            local with, total = pop_ideology(ctx, e.value)
            if not with then return false end
            local a = H.param(e.value, "amount")
            if a then return compare(with, a.op, eval.value(a.value, ctx, a)) end
            local p = H.param(e.value, "percentage")
            if p then return compare(total > 0 and with / total or 0, p.op, eval.value(p.value, ctx, p)) end
            return with > 0
        end
        if eval.TRIGGER_VALUES then
            eval.TRIGGER_VALUES[k] = function(ctx, se)
                sync()
                local with, total = pop_ideology(ctx, se and se.value or {})
                if not with then return 0 end
                if as_percent then return total > 0 and with / total or 0 end
                return with
            end
        end
    end
    pop_ideology_trigger("pop_ideology_amount", false)
    pop_ideology_trigger("pop_ideology_percentage", true)

    -- is_ideology_custodian = <country> (ideology): its custodian
    TRIG["is_ideology_custodian"] = function(e, ctx)
        sync()
        local id, i = this_ideology(ctx)
        local c = H.target_country(e, ctx)
        return i ~= nil and c ~= nil and ref(field(i, "custodian")) == c
    end
    -- is_affected_by_ideology = <ideology> (country): in its affected_empires
    itrig("is_affected_by_ideology", function(ctx, id)
        local c = this_country(ctx)
        return c ~= nil and affected_entry(ideo(id), c) ~= nil
    end)
    -- is_ideology_revealed = <ideology> (country)
    itrig("is_ideology_revealed", function(ctx, id)
        local c = this_country(ctx)
        if not c then return false end
        for _, r in ipairs(revealed(c)) do if r == id then return true end end
        return false
    end)
    -- is_ideology_rival = <country>: an ideological rivalry either way (the relation's
    -- is_ideological_rival, the module's ideological_rivals)
    TRIG["is_ideology_rival"] = function(e, ctx)
        sync()
        local a, b = this_country(ctx), H.target_country(e, ctx)
        if not a or not b then return false end
        for _, r in ipairs(rivals(a)) do if r == b then return true end end
        for _, r in ipairs(rivals(b)) do if r == a then return true end end
        local rel = H.relation(a, b, false)
        return rel ~= nil and world.field(rel, "is_ideological_rival") == "yes"
    end
    -- is_within_ideology_reach = <ideology> (system): an emitter of it reaches the system
    itrig("is_within_ideology_reach", function(ctx, id)
        local sc = ctx.this
        if not sc or sc.kind ~= "system" then return false end
        for _, r in ipairs(reached(ideo(id))) do if r.system == sc.id then return true end end
        return false
    end)
    -- ideology_reach_left = { ideology value } (system): the reach left there when the ideology
    -- prevails (its systems_within_reach entry), else 0
    ptrig("ideology_reach_left", function(ctx, block)
        local sc = ctx.this
        local id = param_ideology(block, ctx)
        if not sc or sc.kind ~= "system" or not id then return nil end
        if system_ideology(sc.id) ~= id then return 0 end
        local best = 0
        for _, r in ipairs(reached(ideo(id))) do
            if r.system == sc.id and r.reach > best then best = r.reach end
        end
        return best
    end)
    -- combined_emitter_reach(_score) = { ideology limit value } (starbase): the reach of the
    -- ideology's emitters passing limit, summed; the score is the same sum [I]
    local function combined(ctx, block)
        local id = param_ideology(block, ctx)
        if not id then return nil end
        local limit = H.param(block, "limit")
        local n = 0
        for _, em in ipairs(emitters(ideo(id), false)) do
            local sc = em.scope and em.id and S(em.scope == "colony" and "planet" or em.scope,
                em.scope == "colony" and world.colony_planet and world.colony_planet[em.id] or em.id)
            if not limit or (sc and sc ~= NONE and H.holds(limit.value, sc, ctx.this)) then n = n + em.reach end
        end
        return n
    end
    ptrig("combined_emitter_reach", combined)
    ptrig("combined_emitter_reach_score", combined)

    -- count_colonies_in_ideology (country: its adopted ideology; ideology): the colonies of its
    -- adopters in systems where it prevails [I]
    ptrig("count_colonies_in_ideology", function(ctx)
        local sc = ctx.this
        if not sc then return nil end
        local id = sc.kind == "ideology" and sc.id or (sc.kind == "country" and adopted(sc.id))
        if not id or not ideo(id) then return sc.kind == "country" and 0 or nil end
        local countries = sc.kind == "country" and { sc.id } or adopters(id)
        local n = 0
        for _, c in ipairs(countries) do
            for _, p in ipairs(LISTS.owned_planet(S("country", c)) or {}) do
                if system_ideology(system_of(p)) == id then n = n + 1 end
            end
        end
        return n
    end)
    -- count_ideology_rivalries (ideology): the rivalries its adopters declared [I]
    ptrig("count_ideology_rivalries", function(ctx)
        local id = this_ideology(ctx)
        if not id then return nil end
        local n = 0
        for _, c in ipairs(adopters(id)) do n = n + #rivals(c) end
        return n
    end)
    -- count_clashing_ideologies = { is_ideology_rival = yes|no|any value } (ideology): the other
    -- ideologies whose emitters reach a system its own reach [I: clashing is sharing a system]
    ptrig("count_clashing_ideologies", function(ctx, block)
        local id, i = this_ideology(ctx)
        if not id then return nil end
        local filter = unq(H.param_text(block, "is_ideology_rival")) or "any"
        local mine = {}
        for _, r in ipairs(reached(i)) do if r.system then mine[r.system] = true end end
        local custodian = ref(field(i, "custodian"))
        local n = 0
        for _, other in ipairs(all_ideologies()) do
            if other ~= id then
                local hit = false
                for _, r in ipairs(reached(ideo(other))) do
                    if r.system and mine[r.system] then hit = true break end
                end
                if hit and filter ~= "any" then
                    local oc = ref(field(ideo(other), "custodian"))
                    local rival = false
                    if custodian and oc then
                        for _, r in ipairs(rivals(custodian)) do if r == oc then rival = true end end
                    end
                    hit = rival == (filter == "yes")
                end
                if hit then n = n + 1 end
            end
        end
        return n
    end)

    -- ethics against an ideology's
    itrig("has_same_ethic_as_ideology", function(ctx, id) return ethic_relation(ctx.this, id, false, false) end)
    itrig("has_same_fanatic_ethic_as_ideology", function(ctx, id) return ethic_relation(ctx.this, id, false, true) end)
    itrig("has_opposite_ethic_as_ideology", function(ctx, id) return ethic_relation(ctx.this, id, true, false) end)
    -- ideology_ethic_fanatic_level = { ideology level }: the level of the scope's ethic in the
    -- ideology's ethic category (same or opposite side), 0 without one
    local function fanatic_level(ctx, block)
        local id = param_ideology(block, ctx)
        if not id or not ctx.this or ctx.this == NONE then return nil end
        local cat = ethic_category(ethic_of(ideo(id)))
        local best = 0
        for _, x in ipairs(ethics_of(ctx.this)) do
            if cat and ethic_category(x) == cat then best = math.max(best, ethic_level(x)) end
        end
        return best
    end
    TRIG["ideology_ethic_fanatic_level"] = function(e, ctx)
        sync()
        if e.value.text then return false end
        local v = fanatic_level(ctx, e.value)
        local l = H.param(e.value, "level")
        if v == nil or not l then return false end
        return compare(v, l.op, eval.value(l.value, ctx, l))
    end
    if eval.TRIGGER_VALUES then
        eval.TRIGGER_VALUES["ideology_ethic_fanatic_level"] = function(ctx, se) sync() return fanatic_level(ctx, se and se.value or {}) or 0 end
    end

    -- AI affinities (documented "Used for AI"): the save keeps none of their inputs but the
    -- ethics, the intel and the wars [I]. foreign_ideology_affinity = { ideology value }: 1 for the
    -- country's own, +1 for a shared ethic, -1 for an opposite one, plus intel/100;
    -- foreign_empire_ideology_affinity = { who value }: that for who's adopted ideology;
    -- ideology_war_penalty = { ideology value }: minus the wars against its custodian
    local function affinity(c, id)
        if adopted(c) == id then return 1 end
        local sc = S("country", c)
        local v = 0
        if ethic_relation(sc, id, false, false) then v = v + 1 end
        if ethic_relation(sc, id, true, false) then v = v - 1 end
        return v + intel_of(c, id) / 100
    end
    ptrig("foreign_ideology_affinity", function(ctx, block)
        local c, id = this_country(ctx), param_ideology(block, ctx)
        if not c or not id then return nil end
        return affinity(c, id)
    end)
    ptrig("foreign_empire_ideology_affinity", function(ctx, block)
        local c, who = this_country(ctx), H.param_country(block, "who", ctx)
        if not c or not who then return nil end
        local id = adopted(who)
        return id and affinity(c, id) or 0
    end)
    ptrig("ideology_war_penalty", function(ctx, block)
        local c, id = this_country(ctx), param_ideology(block, ctx)
        if not c or not id then return nil end
        local custodian = ref(field(ideo(id), "custodian"))
        if not custodian or custodian == c then return 0 end
        local at_war = D.at_war_with(c, custodian)
        return at_war and -1 or 0
    end)
    -- is_most_attracted_ethic = <ethic> (country): the ethic with the highest country attraction
    TRIG["is_most_attracted_ethic"] = function(e, ctx)
        sync()
        local c = this_country(ctx)
        local want = unq(e.value.text)
        if not c or not want then return false end
        local ok, ethics = pcall(require, "engine.ethics")
        if not ok or not ethics.country_attraction then return false end
        local att = ethics.country_attraction(c)
        local best, bestv = nil, -math.huge
        for i, n in ipairs(ethics.db()) do
            local v = tonumber(att[i]) or 0
            if v > bestv then best, bestv = n.name, v end
        end
        return best == want
    end

    -- ------------------------------------------------------------------------------------------
    -- effects

    local function write(o) if o then world.reindex(o) end end

    -- adopt_ideology = <ideology> (country, federation: its members [I]): the module's
    -- adopted_ideology, the country added to the ideology's affected_empires
    local function adopt(c, id)
        local m = module_of(c, true)
        if not m then return end
        world.set(m, "adopted_ideology", id)
        local i = ideo(id)
        if i and not affected_entry(i, c) then
            local b = world.child(i, "affected_empires")
            local entry = {}
            world.append(entry, "faction", NO_ID)
            world.append(b, tostring(c), entry)
        end
        H.list_remove(m, "detected_ideologies", id)
        H.script_write()
    end
    local function abandon(c)
        local m = module_of(c)
        if not m or not adopted(c) then return end
        world.set(m, "adopted_ideology", NO_ID)
        H.script_write()
    end
    local function countries_of_scope(sc)
        if sc.kind == "country" then return { sc.id } end
        if sc.kind == "federation" and LISTS.member then
            local out = {}
            for _, s in ipairs(LISTS.member(sc) or {}) do out[#out + 1] = s.id end
            return out
        end
        return {}
    end
    EFF["adopt_ideology"] = function(e, ctx)
        sync()
        local id = e.value.text and ideology_named(e.value.text, ctx, e)
        if not id or not ctx.this then return end
        for _, c in ipairs(countries_of_scope(ctx.this)) do adopt(c, id) end
    end
    EFF["abandon_adopted_ideology"] = function(e, ctx)
        sync()
        if not ctx.this or not yes(e) then return end
        for _, c in ipairs(countries_of_scope(ctx.this)) do abandon(c) end
    end
    -- add_ideological_strength = n: the module's value, at least 0
    EFF["add_ideological_strength"] = function(e, ctx)
        sync()
        local m, c = country_module(ctx)
        if not c or not adopted(c) then return end
        world.set(m, "value", H.fixed(math.max(0, num(field(m, "value")) + H.value(e, ctx))))
        H.script_write()
    end
    -- declare_ideological_rival = <country>: added to the module's ideological_rivals, the
    -- relation's is_ideological_rival
    EFF["declare_ideological_rival"] = function(e, ctx)
        sync()
        local a, b = this_country(ctx), H.target_country(e, ctx)
        if not a or not b or a == b then return end
        local o = country_obj(a)
        local dm = world.child(world.child(o, "modules"), "standard_diplomacy_module")
        if not H.list_has(world.field(dm, "ideological_rivals"), b) then H.list_add(dm, "ideological_rivals", b) end
        local rel = H.relation(a, b, true)
        if rel then world.set(rel, "is_ideological_rival", "yes") end
        H.script_write()
    end

    -- the emitter a scope is: { scope id } as the save names it (a planet: its colony)
    local function emitter_key(sc)
        if sc.kind == "planet" then
            local c = world.planet_colony and world.planet_colony[sc.id]
            return "colony", c or sc.id
        end
        return sc.kind, sc.id
    end
    local function remove_emitter(i, sc)
        local kind, id = emitter_key(sc)
        local n = 0
        for _, em in ipairs(emitters(i)) do
            if em.scope == kind and em.id == id then
                for k = #em.list, 1, -1 do
                    if em.list[k] == em.block then table.remove(em.list, k) end
                end
                write(em.list)
                n = n + 1
            end
        end
        return n
    end
    -- add_emitter_to_ideology = { target owner low_priority }: an entry in (low_priority_)emitters
    -- with reach 0 (the game computes the reach in its reach update [I])
    EFF["add_emitter_to_ideology"] = function(e, ctx)
        sync()
        if e.value.text or not ctx.this or ctx.this == NONE then return end
        local x = H.param(e.value, "target")
        local id = x and x.value.text and ideology_named(x.value.text, ctx, x)
        local i = ideo(id)
        if not i then return end
        remove_emitter(i, ctx.this)
        local owner = H.param_country(e.value, "owner", ctx)
        if not owner then
            local k, oid = ctx.this.kind, ctx.this.id
            local f = (k == "planet" and R.planet_owner) or (k == "system" and R.system_owner)
                or (k == "starbase" and R.starbase_owner) or (k == "fleet" and R.fleet_owner)
            if f then
                local ok, o = pcall(f, oid)
                owner = ok and tonumber(o) or nil
            elseif k == "country" then
                owner = oid
            end
        end
        local low = H.param_text(e.value, "low_priority") == "yes"
        local list = world.child(i, low and "low_priority_emitters" or "emitters")
        local kind, oid = emitter_key(ctx.this)
        local em = {}
        world.append(em, "scope", kind)
        world.append(em, "id", oid)
        world.append(em, "owner", owner or NO_ID)
        local entry = {}
        world.append(entry, "emitter", em)
        world.append(entry, "reach", 0)
        list[#list + 1] = entry
        write(list)
        H.script_write()
    end
    EFF["remove_emitter_from_ideology"] = function(e, ctx)
        sync()
        if e.value.text or not ctx.this or ctx.this == NONE then return end
        local x = H.param(e.value, "target")
        local id = x and x.value.text and ideology_named(x.value.text, ctx, x)
        if ideo(id) and remove_emitter(ideo(id), ctx.this) > 0 then H.script_write() end
    end
    EFF["delete_ideology_emitter"] = function(e, ctx)
        sync()
        if not ctx.this or ctx.this == NONE or not yes(e) then return end
        local n = 0
        for _, id in ipairs(all_ideologies()) do n = n + remove_emitter(ideo(id), ctx.this) end
        if n > 0 then H.script_write() end
    end
    -- set_reach_update_batch = begin|end: batches the reach recalculation, which the simulation
    -- does not run (nothing to batch)
    EFF["set_reach_update_batch"] = function(e, ctx) end

    -- destroy_ideology = yes: its type's on_destroy (scope the ideology), its adopters' module
    -- cleared, its systems', factions' and leaders' references dropped, the object removed
    EFF["destroy_ideology"] = function(e, ctx)
        sync()
        local id, i = this_ideology(ctx)
        if not id or not yes(e) then return end
        local d = def_of(i)
        local od = d and H.def_field(d, "on_destroy")
        if type(od) == "table" then H.run(od, S("ideology", id), nil) end
        for _, c in ipairs(adopters(id)) do abandon(c) end
        for _, s in ipairs(world.all("galactic_object")) do
            local so = world.object("galactic_object", s)
            if so and ref(world.field(so, "ideology")) == id then world.set(so, "ideology", NO_ID) end
        end
        for _, fid in ipairs(world.all("pop_factions")) do
            local f = faction(fid)
            if f and ref(world.field(f, "ideology")) == id then H.remove_key(f, "ideology") end
        end
        world.remove("ideology", id)
        H.script_write()
    end

    -- set_faction_ideology = <ideology>|none (pop_faction)
    EFF["set_faction_ideology"] = function(e, ctx)
        sync()
        local sc = ctx.this
        local f = sc and sc.kind == "pop_faction" and faction(sc.id)
        if not f or not e.value.text then return end
        if e.value.text:lower() == "none" then
            H.remove_key(f, "ideology")
        else
            local id = ideology_named(e.value.text, ctx, e)
            if not id then return end
            world.set(f, "ideology", id)
        end
        H.script_write()
    end
    -- try_create_ideological_faction = <country> (ideology): the ideology's faction in the country
    -- when it has none: its affected_empires entry's faction set to a new faction of the type's
    -- `faction` [I: the game picks a faction by faction_weight first]
    EFF["try_create_ideological_faction"] = function(e, ctx)
        sync()
        local id, i = this_ideology(ctx)
        local c = H.target_country(e, ctx)
        if not id or not c then return end
        for _, fid in ipairs(world.all("pop_factions")) do
            local f = faction(fid)
            if f and tonumber(world.field(f, "country")) == c and ref(world.field(f, "ideology")) == id then return end
        end
        local d = def_of(i)
        local ftype = d and unq(H.def_field(d, "faction"))
        if not ftype then return end
        local fid = world.next_index("pop_factions")
        local f = {}
        world.append(f, "country", c)
        world.append(f, "type", ftype, true)
        world.append(f, "ideology", id)
        world.append(f, "support_percent", 0)
        world.append(f, "faction_approval", 0.5)
        world.child(f, "members")
        world.create("pop_factions", fid, f)
        local entry = affected_entry(i, c)
        if entry then world.set(entry.value, "faction", fid) end
        H.script_write()
    end
    -- convert_to_ideology = { ideology amount } (pop_group): the group made a member of the
    -- ideology's faction in its owner's country [I: the game splits off `amount` pops]
    EFF["convert_to_ideology"] = function(e, ctx)
        sync()
        local sc = ctx.this
        if not sc or sc.kind ~= "pop_group" or e.value.text then return end
        local id = param_ideology(e.value, ctx)
        if not id then return end
        local g = world.object("pop_groups", sc.id)
        local col = g and tonumber(world.field(g, "planet"))
        local planet = col and world.colony_planet and world.colony_planet[col]
        local po = planet and world.object("planet", planet)
        local owner = po and tonumber(world.field(po, "owner"))
        if not owner then return end
        for _, fid in ipairs(world.all("pop_factions")) do
            local f = faction(fid)
            if f and tonumber(world.field(f, "country")) == owner and ref(world.field(f, "ideology")) == id then
                local members = world.child(f, "members")
                if not H.list_has(members, sc.id) then H.list_add(f, "members", sc.id) end
                H.script_write()
                return
            end
        end
    end

    -- reroll_tenets = { tier = n|random ... } (ideology): the tenets of those tiers taken off
    -- (tenet_info), to be picked again by the game's tenet selection (pending_tenets) [I: the
    -- selection is not modelled]
    EFF["reroll_tenets"] = function(e, ctx)
        sync()
        local id, i = this_ideology(ctx)
        if not id or e.value.text then return end
        local tiers, any = {}, false
        for _, x in ipairs(e.value) do
            if x.op and x.key and x.key.text:lower() == "tier" and x.value.text then
                if x.value.text:lower() == "random" then any = true else tiers[tonumber(x.value.text) or -1] = true end
            end
        end
        local b = field(i, "tenet_info")
        if type(b) ~= "table" then return end
        local removed = 0
        for _, t in ipairs(tenets_of(i)) do
            if any or tiers[t.tier] then
                for k = #b, 1, -1 do if b[k] == t.entry then table.remove(b, k) end end
                removed = removed + 1
                if any then break end
            end
        end
        if removed > 0 then
            write(b)
            world.set(i, "last_reroll_date", '"' .. H.date_text() .. '"')
            H.script_write()
        end
    end

    -- create_ideology = { ethic faction type tenets auto_adopt effect } (country): a new ideology of
    -- the type (given, else the types of the ethic, the country's fanatic one by default, the one
    -- whose `weight` is highest [I: the game rolls]), origin and custodian the country, adopted
    -- unless auto_adopt = no, then effect in its scope. Tenets are not rolled [I].
    EFF["create_ideology"] = function(e, ctx)
        sync()
        local c = this_country(ctx)
        if not c then return end
        local block = e.value.text == nil and e.value or {}
        local itype = unq(H.param_text(block, "type"))
        if not itype or not H.def("common/ideologies", itype) then
            local ethic = unq(H.param_text(block, "ethic"))
            if not ethic then
                for _, x in ipairs(ethics_of(S("country", c))) do
                    if ethic_level(x) >= 2 then ethic = x break end
                end
            end
            local want = ethic and ethic_regular(ethic)
            local best, bestw = nil, -math.huge
            local names = {}
            for name in pairs(defs.folder("common/ideologies") or {}) do names[#names + 1] = name end
            table.sort(names)
            for _, name in ipairs(names) do
                local d = H.def("common/ideologies", name)
                local de = d and unq(H.def_field(d, "ethic"))
                if de and want and ethic_regular(de) == want then
                    local w = 1
                    local wb = H.def_field(d, "weight")
                    if type(wb) == "table" and eval.weight then
                        local ok, v = pcall(eval.weight, wb, eval.new_ctx(S("country", c), nil))
                        if ok and tonumber(v) then w = tonumber(v) end
                    end
                    if w > bestw then best, bestw = name, w end
                end
            end
            itype = best
        end
        if not itype then return end
        local id = world.next_index("ideologies")
        local i = {}
        world.append(i, "type", itype, true)
        world.append(i, "origin", c)
        world.append(i, "custodian", c)
        world.child(i, "affected_empires")
        world.create("ideology", id, i)
        if H.param_text(block, "auto_adopt") ~= "no" then adopt(c, id) end
        local fx = H.param(block, "effect")
        if fx and fx.value.text == nil then H.run(fx.value, S("ideology", id), S("country", c)) end
        H.script_write()
    end

    -- execute_ideology_action = <key> (country): the action's effect for the adopted ideology when
    -- its potential holds (allow bypassed): scope the country, from the ideology [I]
    EFF["execute_ideology_action"] = function(e, ctx)
        sync()
        local c = this_country(ctx)
        local key = unq(e.value.text)
        local id = c and adopted(c)
        local d = key and H.def("common/ideologies/actions", key)
        if not id or not d then return end
        local pot = H.def_field(d, "potential")
        if type(pot) == "table" and not H.holds(pot, S("country", c), S("ideology", id)) then return end
        local fx = H.def_field(d, "effect")
        if type(fx) == "table" then H.run(fx, S("country", c), S("ideology", id)) end
    end
end

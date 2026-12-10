-- simscript/handlers/runtime_hot.lua : the ten most-called keywords of the `runtime` area, still in
-- Lua. The area is Rust (sim/src/script/handlers/runtime.rs, which loads this); these stay here
-- while what they read (engine/script/runtime.lua, E.get, E.has) is Lua: a Rust handler calling
-- into it costs 1-3 us a call against 0.1-1 us, about 4% of a 180-day run for these ten
-- (docs/rust_port.md section 6). Port them with those readers.
--
-- STELLAR_RUNTIME_OFF=<name,name,...> (or `all`) leaves them out, as it does the Rust ones.

return function(eval)
    local I = eval._internal
    local sync, yes = I.sync, I.yes
    local off = {}
    for n in (os.getenv("STELLAR_RUNTIME_OFF") or ""):gmatch("[^,%s]+") do off[n:lower()] = true end
    local TRIG = setmetatable({}, {
        __index = eval.TRIG,
        __newindex = function(_, name, f)
            if not (off.all or off[name]) then eval.TRIG[name] = f end
        end,
    })

    -- the world's readers (nil without a world: every handler is then false)
    local R
    local function rt()
        if R == nil then
            local ok, mod = pcall(require, "engine.script.runtime")
            R = ok and mod or false
        end
        return R or nil
    end
    local function wfield(o, key) return require("engine.world").field(o, key) end
    -- the scope's country: a country itself, else nil
    local function country_id(sc)
        return sc.kind == "country" and sc.id or nil
    end

    -- is_inside_storm = yes / no / <storm type> (CIsInsideStormTrigger 0x19ba4d0, a system; any
    -- other scope fails CTrigger::Evaluate's scope check): the system's `storm` names a storm that
    -- exists; with a type, the storm's `type` is it
    TRIG["is_inside_storm"] = function(e, ctx)
        local r, sc = rt(), ctx.this
        local v = e.value.text
        if not r or not v or sc.kind ~= "system" then return false end
        sync()
        local storm = r.storm_of_system(sc.id)
        if v == "yes" then return storm ~= nil end
        if v == "no" then return storm == nil end
        return storm ~= nil and r.storm_type(storm) == v
    end

    -- is_nomadic = yes/no (CIsNomadicTrigger 0x19b7410): the country's IsNomadic setting (bit 11 of
    -- CCountry +0x2a70), saved as `is_nomadic = yes`
    TRIG["is_nomadic"] = function(e, ctx)
        local r, c = rt(), country_id(ctx.this)
        if not r or not c then return false end
        sync()
        return r.country_setting(c, "is_nomadic") == yes(e)
    end

    -- has_covenant = <patron> (CHasCovenantTrigger 0x1a23960): the country's shroud module has a
    -- covenant with the patron
    TRIG["has_covenant"] = function(e, ctx)
        local r, c = rt(), country_id(ctx.this)
        if not r or not c or not e.value.text then return false end
        sync()
        local p = r.covenant_patron(c)
        return p ~= nil and p == e.value.text
    end

    -- has_ethic = <ethic> on a pop group (its `ethos = { ethics }`, CPopGroup::HasEthic 0x51a480) or
    -- a leader (its background `ethic`, CLeader +0x6d8); a country's stays the property trigger's
    local has_ethic_prop = eval.property("has_ethic")
    TRIG["has_ethic"] = function(e, ctx, lk)
        local r, sc = rt(), ctx.this
        local v = e.value.text
        if sc.kind == "pop_group" or sc.kind == "leader" then
            if not r or not v then return false end
            sync()
            return r.has_ethic(sc.kind, sc.id, v)
        end
        if has_ethic_prop then return has_ethic_prop(e, ctx, lk or "has_ethic") end
        return false
    end

    -- triggers whose scope check fails on a scope the property trigger answered for its owner or as
    -- `= no`: is_country_type, is_ai (a country only), is_planet_class (a planet, ship or colony
    -- carrier's class)
    local function scoped_property(name, kinds)
        local ok = {}
        for _, k in ipairs(kinds) do ok[k] = true end
        local prev = TRIG[name] or eval.property(name)
        TRIG[name] = function(e, ctx, lk)
            if not ok[ctx.this.kind] then return false end
            return prev(e, ctx, lk or name)
        end
    end
    scoped_property("is_country_type", { "country" })
    scoped_property("is_ai", { "country" })
    do
        local prev = TRIG["is_planet_class"] or eval.property("is_planet_class")
        TRIG["is_planet_class"] = function(e, ctx, lk)
            local sc = ctx.this
            if sc.kind == "ship" then
                local r = rt()
                if not r or not e.value.text then return false end
                sync()
                return r.ship_field(sc.id, "planet_class") == e.value.text
            end
            if sc.kind ~= "planet" and sc.kind ~= "colony" then return false end
            return prev(e, ctx, lk or "is_planet_class")
        end
    end

    -- has_active_building = <building> (CHasActiveBuildingTrigger 0x196d160): one of the colony's
    -- (owner's) buildings of the type that is neither ruined nor disabled
    TRIG["has_active_building"] = function(e, ctx)
        local r, sc = rt(), ctx.this
        local v = e.value.text
        if not r or not v then return false end
        sync()
        local col = r.colony_of(sc.kind, sc.id)
        if not col then return false end
        for _, b in ipairs(r.colony_buildings(col)) do
            if r.building_field(b, "type") == v and r.building_field(b, "ruined") ~= "yes"
                and r.building_field(b, "disabled") ~= "yes" then return true end
        end
        return false
    end

    -- has_component = <component> (CHasComponentTrigger 0x19ab850, a ship): a component (or a
    -- required component) of its design's current growth stage
    TRIG["has_component"] = function(e, ctx)
        local r, sc = rt(), ctx.this
        local v = e.value.text
        if not r or not v or sc.kind ~= "ship" then return false end
        sync()
        local impl = r.ship_field(sc.id, "ship_design_implementation")
        if type(impl) ~= "table" then return false end
        local g = r.design_stage(tonumber(wfield(impl, "design")), wfield(impl, "growth_stage"))
        if not g then return false end
        local w = require("engine.world")
        for _, sec in ipairs(w.fields(g, "section")) do
            for _, comp in ipairs(type(sec) == "table" and w.fields(sec, "component") or {}) do
                if type(comp) == "table" and wfield(comp, "template") == v then return true end
            end
        end
        for _, k in ipairs(w.fields(g, "required_component")) do
            if k == v then return true end
        end
        return false
    end

    -- has_trait = <trait> (CHasTrait 0x194b8c0; GetTraitsFromScope 0x194b920): a leader's `traits`;
    -- a species' own, a pop group's species', a country's founder species' traits; any other scope
    -- (a planet) fails the scope check
    TRIG["has_trait"] = function(e, ctx)
        local r, sc = rt(), ctx.this
        local v = e.value.text
        if not r or not v then return false end
        sync()
        local list
        if sc.kind == "leader" then
            list = r.leader_traits(sc.id)
        elseif sc.kind == "species" or sc.kind == "pop_group" or sc.kind == "country" then
            local sid = E.species_of and E.species_of(sc.kind, sc.id)
            list = sid and r.species_traits(sid) or {}
        else
            return false
        end
        for _, t in ipairs(list) do
            if t == v then return true end
        end
        return false
    end
end

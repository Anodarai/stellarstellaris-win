-- engine/zones.lua : a district's zones in 4.6's layout, for the writers.
--
-- 4.5 keeps a district's zones as a list in the district, `zones = { <zone id or 4294967295> ... }`.
-- 4.6 keeps `zone_slots = { <id> ... }`: one top-level `zone_slots` object per slot of the
-- district's type, `{ zone_slot = "<slot name>" zone = <zone id> }`, with no `zone` while the slot
-- is empty [V: the 4.6.0 humanorder4 autosaves]. Readers use world.district_zones (both layouts);
-- the writers keep their 4.5 code and call these for a district in 4.6's.

local world = require("engine.world")

local NO_ID = 4294967295
local Z = {}

-- Z.uses_slots(d) -> whether district d keeps its zones in slot objects (4.6)
function Z.uses_slots(d)
    return d ~= nil and world.field(d, "zones") == nil and world.field(d, "zone_slots") ~= nil
end

-- Z.new_districts_use_slots() -> whether a district made now gets slot objects: the world already
-- has some, or the save is 4.6 or later
function Z.new_districts_use_slots()
    if world.all("zone_slots")[1] ~= nil then return true end
    local v = world.meta and world.meta.version
    local major, minor = tostring(v or ""):match("v(%d+)%.(%d+)")
    major, minor = tonumber(major), tonumber(minor)
    return major ~= nil and (major > 4 or (major == 4 and minor >= 6))
end

local function slot_ids(d)
    local out = {}
    for i, s in ipairs(world.list(world.field(d, "zone_slots"))) do out[i] = tonumber(s) end
    return out
end

-- Z.set(d, slot, zid) -> whether district d has that slot (0-based): its zone set (zid nil or
-- 4294967295: emptied)
function Z.set(d, slot, zid)
    local sid = slot_ids(d)[slot + 1]
    local so = sid and world.object("zone_slots", sid)
    if not so then return false end
    if zid and zid ~= NO_ID then
        world.set(so, "zone", zid)
    else
        local e = world.entry(so, "zone")
        if e then world.remove_entry(so, e) end
    end
    return true
end

-- Z.make_slots(d, names[, zones]): district d's slot objects made, one per slot name in order,
-- with zones[i] (a zone id) in slot i where given
function Z.make_slots(d, names, zones)
    local objects = require("engine.script.objects")
    local list = world.field(d, "zone_slots")
    if list == nil then list = world.child(d, "zone_slots") end
    for i, name in ipairs(names) do
        local so = {}
        world.append(so, "zone_slot", name, true)
        local z = zones and zones[i]
        if z and z ~= NO_ID then world.append(so, "zone", z) end
        world.append_value(list, objects.create("zone_slots", so))
    end
end

-- Z.remove_slots(d): district d's slot objects removed, and its list emptied (the zones are the
-- caller's)
function Z.remove_slots(d)
    local list = world.field(d, "zone_slots")
    for _, sid in ipairs(slot_ids(d)) do
        if world.object("zone_slots", sid) then world.remove("zone_slots", sid) end
    end
    if list ~= nil then world.replace(list, {}) end
end

return Z

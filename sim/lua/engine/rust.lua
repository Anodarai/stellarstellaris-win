-- engine/rust.lua : the switch between a part's Lua and Rust implementations (docs/rust_port.md
-- section 5; the Rust side is sim/src/port).
--
-- A part is anything the Lua reaches through one seam: an engine phase ("phase:daily.galaxy"), an
-- engine function ("systems.count_down"), a script handler. Rust registers its parts by name
-- (RUST.port); a Lua module asks for one where it would define or call its own:
--
--   local rust = require("engine.rust")
--   local f = rust.part("module.name", lua_f)          -- a part with its Lua twin
--   local count_down = rust.part("systems.count_down") -- a part whose Lua is gone
--
-- and gets the Rust one when STELLAR_RUST selects it, else its own. STELLAR_RUST, read once at
-- load: unset every Rust part but those in OPT_IN (below); "all" every one; "none" none; else a comma list of names, where a name
-- ending in "*" is a prefix ("phase:daily.*"). A part whose Lua is gone (lua_fn nil) is always the
-- Rust one. rust.report() says which ran.
--
-- A stepped Rust part (a phase or a long loop: RUST.port[name].kind == "stepped") runs in steps:
-- it stops itself past the slice's deadline (it cannot be stopped by the VM's hooks), and this
-- module yields the phase's coroutine (slice.pause) and runs its next step when the platform
-- resumes it.
--
-- R.world: what the Rust world (sim/src/world) asks of the Lua side while the Lua keeps its own
-- tables of the world's objects: creating and removing objects, the write marks.

local slice = require("engine.slice")

local R = { chosen = {}, world = {} }

local spec = os.getenv("STELLAR_RUST")
if spec == nil or spec == "" then spec = "default" end
local names, prefixes = {}, {}
for item in spec:gmatch("[^,%s]+") do
    if item:sub(-1) == "*" then prefixes[#prefixes + 1] = item:sub(1, -2) else names[item] = true end
end

-- parts that are identical to their Lua but slower for now, left out when STELLAR_RUST is unset
-- (the speed rule, docs/rust_port.md section 3); "all" or their name takes them
-- script.core: 112.1 s against 97.6 s over 180 days (2026-12-09) while the handlers are Lua
-- scriptstate.*: 13.3-14.4 s against 12.6-13.2 s over 30 days (2026-12-09): 522k has_flag calls a
-- month from Lua, each a boundary crossing and an object found by its id's text; fast once the
-- script core calls them from Rust
local OPT_IN = { ["script.core"] = true, ["scriptstate.has_flag"] = true, ["scriptstate.set_flag"] = true,
    ["scriptstate.remove_flag"] = true, ["scriptstate.getvar"] = true, ["scriptstate.setvar"] = true }

-- R.selected(name) -> whether STELLAR_RUST selects the part
function R.selected(name)
    if spec == "default" then return not OPT_IN[name] end
    if spec == "all" then return true end
    if spec == "none" then return false end
    if names[name] then return true end
    for _, p in ipairs(prefixes) do
        if name:sub(1, #p) == p then return true end
    end
    return false
end

-- the Rust parts work on the world in the store (sim/src/world): with the table world they are not
-- taken while a Lua twin is there
local store_world = os.getenv("STELLAR_WORLD") ~= "table"
local ports = (RUST and RUST.port) or {}

-- a stepped part's Rust function, driven to its end
local function stepped(name, call)
    local site = "rust " .. name
    return function(...)
        local k = call(slice.sliced(), ...)
        if k ~= true then
            repeat
                slice.pause(site)
            until k(slice.sliced())
        end
    end
end

-- R.part(name[, lua_fn]) -> the function to call for the part: the Rust one when it is selected
-- (or when there is no Lua one), else lua_fn
function R.part(name, lua_fn)
    local p = ports[name]
    if p and (lua_fn == nil or (store_world and R.selected(name))) then
        R.chosen[name] = "rust"
        if p.kind == "stepped" then return stepped(name, p.call) end
        return p.call
    end
    if lua_fn == nil then
        error("engine.rust: no implementation of " .. name .. " (neither Rust nor Lua)")
    end
    R.chosen[name] = "lua"
    return lua_fn
end

-- R.has(name) -> whether Rust has the part and it is selected (a phase's switch: engine.systems)
function R.has(name)
    return ports[name] ~= nil and store_world and R.selected(name)
end

-- R.report() -> text: the parts, which implementation each runs, and the Rust calls
function R.report()
    local list = {}
    for name, which in pairs(R.chosen) do list[#list + 1] = name .. " " .. which end
    table.sort(list)
    local calls = {}
    if RUST and RUST.port_calls then
        for name, n in pairs(RUST.port_calls()) do calls[#calls + 1] = name .. " " .. n end
        table.sort(calls)
    end
    return string.format("rust: STELLAR_RUST=%s; parts: %s; Rust calls: %s", spec,
        #list > 0 and table.concat(list, ", ") or "none", #calls > 0 and table.concat(calls, ", ") or "none")
end

-- ---------------------------------------------------------------------------------------------
-- the Lua side's part of the Rust world (sim/src/world/objects.rs): block ids in, block ids out

local function W() return require("engine.world") end

function R.world.create(kind, id, bid)
    local w = W()
    local h = w.create(kind, id, w.handle(bid))
    return h and w.bid(h)
end

function R.world.remove(kind, id)
    W().remove(kind, id)
end

function R.world.ensure_store(kind)
    local w = W()
    local h = w.ensure_store(kind)
    return h and w.bid(h)
end

function R.world.touch(kind, id)
    require("engine.store.live").touch(kind, id)
end

return R

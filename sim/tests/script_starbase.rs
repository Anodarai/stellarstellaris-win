//! The starbase script handlers (`sim/src/script/handlers/starbase.rs`), which have no Lua twin
//! any more: installed where `handlers/starbase.lua` was, and answering what the save says.
//! Skipped when the Stellaris install or the save is not there (`STELLARIS_DIR`, `STELLAR_SAVE`).

use stellar_sim::{save, Runtime};

const SCRIPT: &str = r#"
local eval, world, pdx = require("simscript.eval"), require("engine.world"), require("pdxscript")
local S = eval._internal.S
local out = {}
local function check(what, ok) if not ok then out[#out + 1] = what end end
local function stmt(text) return pdx.parse(text, "test")[1] end

-- one of each registry
for registry, name in pairs({ TRIG = "has_presence", EFF = "create_starbase", LINKS = "sector",
        LISTS = "bypass", TVAL = "num_galaxy_systems" }) do
    check(registry .. "." .. name .. " is not installed", eval[registry][name] ~= nil)
end

local systems = world.all("system")
local sys, lanes
for _, id in ipairs(systems) do
    lanes = world.blocks(world.field(world.object("system", id), "hyperlane"))
    if lanes and #lanes > 0 then sys = id break end
end
local c = eval.new_ctx(S("system", sys))
check("num_galaxy_systems, the value", eval.TVAL.num_galaxy_systems(c) == #systems)
check("num_galaxy_systems, the trigger", eval.TRIG.num_galaxy_systems(stmt("num_galaxy_systems = " .. #systems), c))
local radius = world.field(world.object("system", sys), "inner_radius")
check("inner_radius =", eval.TRIG.inner_radius(stmt("inner_radius = " .. radius), c))
check("inner_radius >", not eval.TRIG.inner_radius(stmt("inner_radius > " .. radius), c))
local n = eval.TVAL.num_neighbor_systems(c, stmt("num_neighbor_systems = { }"))
check("num_neighbor_systems: " .. tostring(n) .. " of " .. #lanes .. " hyperlanes", n == #lanes)

-- an effect through the engine, read back by its trigger
local bypass = world.all("bypasses")[1]
if bypass then
    local cc = eval.new_ctx(S("country", 0), nil, { b = S("bypass", bypass) })
    eval.EFF.add_seen_bypass(stmt("add_seen_bypass = event_target:b"), cc)
    check("add_seen_bypass", eval.TRIG.has_seen_specific_bypass(stmt("has_seen_specific_bypass = event_target:b"), cc))
end
return table.concat(out, "; ")
"#;

#[test]
fn the_starbase_handlers_answer_from_the_save() {
    let (Some(game_dir), Some(path)) = (save::game_dir(), save::default_save()) else {
        eprintln!("skipped: no Stellaris install or no save");
        return;
    };
    // (the table world runs without them)
    if std::env::var("STELLAR_WORLD").as_deref() == Ok("table") {
        return;
    }
    let gamestate = save::read_gamestate(&path).expect("read the save");
    let date = save::date_of(&gamestate).expect("the save's date");
    let runtime = Runtime::new(date, 7).expect("the Lua runtime");
    runtime.load(&game_dir, Some(&gamestate), None).expect("load");
    let failures: String = runtime.eval(SCRIPT).expect("the checks");
    assert_eq!(failures, "");
}

//! The events script handlers (`sim/src/script/handlers/events.rs`, `events/`), which have no Lua
//! twin any more: installed where `handlers/events.lua` was, and answering what the save says.
//! Skipped when the Stellaris install or the save is not there (`STELLARIS_DIR`, `STELLAR_SAVE`).

use stellar_sim::{save, Runtime};

const SCRIPT: &str = r#"
local eval, world, pdx = require("simscript.eval"), require("engine.world"), require("pdxscript")
local S = eval._internal.S
local out = {}
local function check(what, ok) if not ok then out[#out + 1] = what end end
local function stmt(text) return pdx.parse(text, "test")[1] end
local function count(store)
    local ok, l = pcall(world.all, store)
    return ok and l and #l or 0
end

-- one of each registry
for registry, name in pairs({ TRIG = "has_specimen", EFF = "create_archaeological_site", LINKS = "astral_rift",
        LISTS = "cosmic_storm", TVAL = "num_cosmic_storms" }) do
    check(registry .. "." .. name .. " is not installed", eval[registry][name] ~= nil)
end

local me = eval.new_ctx(S("country", 0))
check("num_cosmic_storms", eval.TVAL.num_cosmic_storms(me) == count("storms"))
local n = eval.TVAL.acquired_specimen_count(me)
check("acquired_specimen_count, the value", type(n) == "number" and n >= 0)
check("acquired_specimen_count, the trigger", eval.TRIG.acquired_specimen_count(stmt("acquired_specimen_count = " .. n), me))
check("acquired_specimen_count, another", not eval.TRIG.acquired_specimen_count(stmt("acquired_specimen_count > " .. n), me))

-- an effect that makes an object (the exhibits' store is created when the save has none)
local before = count("exhibits")
eval.effect(pdx.parse("unlock_exhibit = xeno_geology", "test"), me)
check("unlock_exhibit made one exhibit", count("exhibits") == before + 1)
check("an unknown category makes none", (function()
    eval.effect(pdx.parse("unlock_exhibit = no_such_category", "test"), me)
    return count("exhibits") == before + 1
end)())
return table.concat(out, "; ")
"#;

#[test]
fn the_events_handlers_answer_from_the_save() {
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

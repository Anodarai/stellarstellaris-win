//! The runtime script handlers (`sim/src/script/handlers/runtime.rs`), which have no Lua twin
//! any more: installed where `handlers/runtime.lua` was, and answering what the save says.
//! Skipped when the Stellaris install or the save is not there (`STELLARIS_DIR`, `STELLAR_SAVE`).

use stellar_sim::{save, Runtime};

const SCRIPT: &str = r#"
local eval, world, pdx = require("simscript.eval"), require("engine.world"), require("pdxscript")
local S = eval._internal.S
local out = {}
local function check(what, ok) if not ok then out[#out + 1] = what end end
local function stmt(text) return pdx.parse(text, "test")[1] end

-- one of each registry
for registry, name in pairs({ TRIG = "is_pop_category", LINKS = "sector_capital", LISTS = "moon",
        TVAL = "days_passed" }) do
    check(registry .. "." .. name .. " is not installed", eval[registry][name] ~= nil)
end

local me = eval.new_ctx(S("country", 0))
check("days_passed", eval.TVAL.days_passed(me) == eval.today() - 2200 * 360)

-- fields in the store's blocks (not Lua tables, though `type` says so): a pop group's key, a
-- country's government
local group, category
for _, id in ipairs(world.all("pop_groups")) do
    local o = world.object("pop_groups", id)
    local key = o and world.field(o, "key")
    category = key and world.field(key, "category")
    if category then group = id break end
end
local g = eval.new_ctx(S("pop_group", group))
check("is_pop_category", eval.TRIG.is_pop_category(stmt("is_pop_category = " .. category), g))
check("is_pop_category, another", not eval.TRIG.is_pop_category(stmt("is_pop_category = nope"), g))
local size = tonumber(world.field(world.object("pop_groups", group), "size"))
check("pop_group_size, the value", eval.TVAL.pop_group_size(g) == size)
check("pop_group_size, the trigger", eval.TRIG.pop_group_size(stmt("pop_group_size = " .. size), g))
local types = 0
for _, v in ipairs({ "democratic", "oligarchic", "none" }) do
    if eval.TRIG.has_election_type(stmt("has_election_type = " .. v), me) then types = types + 1 end
end
check("has_election_type holds for " .. types .. " of the three", types == 1)

-- a list
for _, id in ipairs(world.all("planet")) do
    local o = world.object("planet", id)
    local moons = o and world.list(world.field(o, "moons"))
    if moons and #moons > 0 then
        check("moon", #eval.LISTS.moon(S("planet", id)) == #moons)
        break
    end
end

-- the value operations
check("round_to", eval.VALUE_OP.round_to(7, 5) == 5)
check("pow 0 0", eval.pow(0, 0) == 1)
check("pow of a negative base, an even raw exponent", eval.pow(-2, 3) == 8)
return table.concat(out, "; ")
"#;

#[test]
fn the_runtime_handlers_answer_from_the_save() {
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

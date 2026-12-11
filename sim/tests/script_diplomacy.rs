//! The diplomacy script handlers (`sim/src/script/handlers/diplomacy.rs`), which have no Lua
//! twin any more: installed where `handlers/diplomacy.lua` was, and answering what the save says.
//! Skipped when the Stellaris install or the save is not there (`STELLARIS_DIR`, `STELLAR_SAVE`).

use stellar_sim::{save, Runtime};

const SCRIPT: &str = r#"
local eval, world, pdx = require("simscript.eval"), require("engine.world"), require("pdxscript")
local S = eval._internal.S
local out = {}
local function check(what, ok) if not ok then out[#out + 1] = what end end
local function stmt(text) return pdx.parse(text, "test")[1] end

-- one of each registry
for registry, name in pairs({ TRIG = "is_at_war_with", EFF = "set_subject_of", LINKS = "alliance",
        LISTS = "war", TVAL = "opinion", TRIGGER_VALUES = "num_rivals" }) do
    check(registry .. "." .. name .. " is not installed", eval[registry][name] ~= nil)
end

local playable = {}
for _, id in ipairs(world.all("country")) do
    local o = world.object("country", id)
    if o and tostring(world.field(o, "type")):gsub('"', "") == "default" then playable[#playable + 1] = id end
end
local c = eval.new_ctx(S("country", playable[1]), S("country", playable[2]))
local function trig(text)
    local s = stmt(text)
    return eval.TRIG[s.key.text](s, c)
end
local function eff(text)
    local s = stmt(text)
    eval.EFF[s.key.text](s, c)
end

eff("establish_communications_no_message = from")
check("has_established_contact", trig("has_established_contact = from"))
eff("set_relation_flag = { who = from flag = test_flag }")
check("has_relation_flag", trig("has_relation_flag = { who = from flag = test_flag }"))
-- the preset's specialist_none term runs `convert_to_specialist = none`, which activates the
-- term again: it must stop there (it recursed until the stack overflowed)
eff("set_subject_of = { who = from preset = preset_vassal }")
check("set_subject_of", trig("has_overlord = from"))
return table.concat(out, "; ")
"#;

#[test]
fn the_diplomacy_handlers_answer_from_the_save() {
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

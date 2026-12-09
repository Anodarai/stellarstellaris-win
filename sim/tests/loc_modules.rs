// engine.localisation, render.loctext and render.names as the Lua side sees them (sim/src/loc.rs
// over crates/stellar-loc), on a made-up game folder: the module's fields before and after a load,
// the scripted localisations written from Lua, the formats, and the errors.

use std::path::PathBuf;

fn game_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stellar-loc-modules-{}", std::process::id()));
    let english = dir.join("localisation/english");
    std::fs::create_dir_all(english.join("replace")).unwrap();
    std::fs::write(
        english.join("test_l_english.yml"),
        "\u{feff}l_english:\n FEE:0 \"Market Fee: $VALUE|Y%$ of $THING$\"\n THING:0 \"§Hgoods§!\"\n \
         GREETING:0 \"Hello [Ruler] £energy£ $THING$\"\n RULER_A:0 \"Queen\"\n RULER_B:0 \"King\"\n \
         PREFIX_NAME_FORMAT:0 \"$PREFIX$ $NAME$\"\n OLD:0 \"old\"\n",
    )
    .unwrap();
    std::fs::write(english.join("replace/test_l_english.yml"), "\u{feff}l_english:\n OLD:0 \"new\"\n").unwrap();
    dir
}

const SCRIPT: &str = r#"
local loc = require("engine.localisation")
local text, names = require("render.loctext"), require("render.names")
local out = {}
local function check(what, got, want)
    if got ~= want then out[#out + 1] = what .. ": got " .. tostring(got) .. ", want " .. tostring(want) end
end
check("keys before", loc.keys, 0)
check("files before", loc.files, 0)
check("language before", loc.language, nil)
check("has before", loc.has("FEE"), false)
check("texts before", loc.texts.FEE, nil)
check("load", loc.load(GAME, "english"), 7)
check("keys", loc.keys, 7)
check("files", loc.files, 2)
check("language", loc.language, "english")
check("game_dir", loc.game_dir, GAME)
check("seconds", type(loc.seconds), "number")
check("has", loc.has("FEE"), true)
check("has missing", loc.has("NOPE"), false)
check("has number", loc.has(5), false)
check("raw", loc.raw("THING"), "§Hgoods§!")
check("raw missing", loc.raw("NOPE"), nil)
check("texts", loc.texts.THING, "§Hgoods§!")
check("replace", loc.raw("OLD"), "new")
local t, found = loc.get("NOPE")
check("get missing", t, "NOPE"); check("get missing found", found, false)
t, found = loc.get(nil)
check("get nil", t, nil); check("get nil found", found, false)
check("get unscripted", (loc.get("GREETING")), "Hello [Ruler] £energy£ §Hgoods§!")
loc.scripted_default.Ruler = "RULER_A"
check("default read", loc.scripted_default.Ruler, "RULER_A")
check("get default", (loc.get("GREETING")), "Hello Queen £energy£ §Hgoods§!")
loc.scripted = { Ruler = "RULER_B" }
check("scripted read", loc.scripted.Ruler, "RULER_B")
check("get scripted", (loc.get("GREETING")), "Hello King £energy£ §Hgoods§!")
loc.scripted = {}
check("get default again", (loc.get("GREETING")), "Hello Queen £energy£ §Hgoods§!")
loc.scripted_default.Ruler = nil
check("default removed", loc.scripted_default.Ruler, nil)
local sp = loc.spans("a§Gb£pop£§!c")
check("spans", #sp, 4)
check("span 1", sp[1].text .. tostring(sp[1].colour), "anil")
check("span 2", sp[2].text .. sp[2].colour, "bG")
check("span 3", sp[3].icon .. sp[3].colour, "popG")
check("span 4", sp[4].text .. tostring(sp[4].colour), "cnil")
check("plain", loc.plain("a§Gb£pop£§!c"), "abc")
check("resolve", loc.resolve("$THING$!"), "§Hgoods§!!")
check("format", text.format(loc, "FEE", { VALUE = 0.3 }), "Market Fee: §Y30%§! of §Hgoods§!")
check("format no loc", text.format(nil, "$VALUE|Y$ x", { VALUE = 2 }), "§Y2§! x")
check("format unknown", text.format(loc, "$UNKNOWN$ text", {}), "$UNKNOWN$ text")
check("number", text.number(1234.5, "Y1"), "§Y1234.5§!")
check("number short", text.number(1234567, "*"), "1.2M")
check("number text", text.number("x", "Y"), "§Yx§!")
check("number bool", text.number(true), "true")
check("name", names.format(loc, { key = "PREFIX_NAME_FORMAT", vars = {
    { key = "PREFIX", value = { key = "UNS", literal = true } }, { key = "NAME", value = { key = "THING" } } } }), "UNS goods")
check("name literal", names.format(loc, { key = "Plain", literal = "yes" }), "Plain")
check("name number key", names.format(nil, { key = 42 }), "42")
check("name seq", names.format(loc, { key = "%SEQ%", vars = { { key = "fmt", value = { key = "$ORD$ Fleet" } }, { key = "num", value = { key = 11 } } } }), "11th Fleet")
check("name not a table", names.format(loc, "x"), "")
check("foreign loc", pcall(text.format, {}, "FEE", {}), false)
check("foreign loc names", pcall(names.format, { has = function() return true end }, { key = "FEE" }), false)
-- the same module after package.loaded is cleared (a reload)
package.loaded["engine.localisation"] = nil
check("same module", require("engine.localisation"), loc)
check("still loaded", require("engine.localisation").keys, 7)
return table.concat(out, "\n")
"#;

#[test]
fn localisation_modules() {
    let dir = game_dir();
    let lua = stellar_sim::runtime::new_lua().unwrap();
    lua.globals().set("GAME", dir.to_string_lossy().replace('\\', "/")).unwrap();
    let failures: String = lua.load(SCRIPT).eval().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(failures.is_empty(), "\n{failures}");
}

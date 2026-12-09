// `pdxscript` and `stellar.script.source` as the Lua side sees them (sim/src/script_source over
// crates/pdxscript and crates/stellar-script-source), on a made-up game folder with a mod over it:
// the tree's tables, warnings and errors, the writer, the file system's listings, paths and parse
// cache, definitions, scripted-trigger instances, inline scripts expanded, and the launcher's mods.
// (The Lua modules these replaced were compared with them on every vanilla script file: see
// docs/rust_port.md.)

use std::path::PathBuf;

fn make_folders() -> (PathBuf, PathBuf) {
    let root = std::env::temp_dir().join(format!("stellar-script-modules-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let game = root.join("game");
    let docs = root.join("docs");
    let write = |base: &PathBuf, rel: &str, text: &str| {
        let p = base.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    write(&game, "common/scripted_triggers/a.txt",
        "@limit = 3\n# a comment\nmy_trigger = {\n\t[[COUNT] count = $COUNT$ ]\n\t[[!COUNT] count = 0 ]\n\tname = \"x $WHO|world$\"\n}\nother = { a = b }\n\"quoted\" = { z = 1 }\n");
    write(&game, "common/scripted_triggers/b.txt", "other = { replaced = yes }\nlast_one = { x = 1 }\n");
    write(&game, "common/scripted_triggers/broken.txt", "x = {\n");
    write(&game, "common/scripted_triggers/bad.txt", "x = \n");
    write(&game, "common/inline_scripts/jobs/add.txt", "add_modifier = { modifier = $MOD$ }\nvalue = 2\n");
    write(&game, "common/inline_scripts/jobs/twice.txt", "inline_script = \"jobs/add\"\nafter = yes\n");
    write(&game, "events/e.txt",
        "namespace = t\ncountry_event = {\n\tid = t.1\n\timmediate = {\n\t\tinline_script = \"jobs/add\"\n\t\tx = 1\n\t}\n\toption = {\n\t\tinline_script = { script = jobs/twice MOD = my }\n\t\ty = { z = 1 }\n\t}\n\tmissing = { inline_script = \"jobs/none\" }\n}\nplain = { a = { b = 1 } }\n");
    write(&game, "common/other/mod_only.txt", "game = yes\n");
    write(&docs, "dlc_load.json", "{\"disabled_dlcs\":[],\"enabled_mods\":[\"mod/a.mod\"]}");
    write(&docs, "mod/a.mod", "name=\"A mod\"\npath=\"mods/a\"\nreplace_path=\"common/other\"\n");
    write(&docs, "mods/a/common/scripted_triggers/c.txt", "from_mod = { yes = yes }\nother = { modded = yes }\n");
    write(&docs, "mods/a/common/other/new.txt", "mod = yes\n");
    (game, docs)
}

const SCRIPT: &str = r##"
local pdx = require("pdxscript")
local src = require("stellar.script.source")
local out = {}
local function check(what, got, want)
    if got ~= want then out[#out + 1] = what .. ": got " .. tostring(got) .. ", want " .. tostring(want) end
end

-- the tree's tables
local t, message = pdx.parse('a = 1\nb = { c = "x y" d { 1 2 } }\n[[P] e = $P$ ]\nrgb { 1 2 3 }\nh = hsv { 1 }\n', "n.txt")
check("message", message, nil)
check("name", t.name, "n.txt"); check("line", t.line, 1); check("no last", t.last, nil); check("type", t.type, nil)
check("entries", #t, 5)
local s = t[1]
check("statement op", s.op, "="); check("statement line", s.line, 1)
check("key", s.key.text, "a"); check("key line", s.key.line, 1); check("key quoted", s.key.quoted, nil)
check("value", s.value.text, "1"); check("value is text", type(s.value.text), "string")
local b = t[2].value
check("block line", b.line, 2); check("block last", b.last, 2); check("block entries", #b, 2)
check("quoted value", b[1].value.quoted, true); check("quoted text", b[1].value.text, "x y")
check("missing operator", b[2].op, "="); check("missing operator key", b[2].key.text, "d")
check("list values", b[2].value[2].text, "2"); check("list token line", b[2].value[1].line, 2)
check("condition param", t[3].param, "P"); check("condition negated", t[3].negated, nil)
check("condition last", t[3].last, 3); check("condition entry", t[3][1].key.text, "e")
check("colour block", t[4].type, "rgb"); check("colour entries", #t[4], 3); check("colour op", t[4].op, nil)
check("typed value", t[5].value.type, "hsv")
check("warnings", #t.warnings, 1)
check("warning kind", t.warnings[1].kind, "missing_operator")
check("warning line", t.warnings[1].line, 2); check("warning col", t.warnings[1].col, 17)
local x, m = pdx.parse("a = ", "bad.txt")
check("error tree", x, nil); check("error message", m, "bad.txt:1:5: the file ends after '=' (no value)")
check("no name", pdx.parse("a = 1").name, "<text>")
check("math", pdx.parse("a = @[ 1 + 2 ]")[1].value.text, "@[ 1 + 2 ]")
check("BOM", pdx.parse("\239\187\191a = 1")[1].key.text, "a")
-- writing
local text = pdx.write(t)
check("write", text, 'a = 1\nb = {\n\tc = "x y"\n\td = { 1 2 }\n}\n[[P]\n\te = $P$\n]\nrgb { 1 2 3 }\nh = hsv { 1 }\n')
check("round trip", pdx.write(pdx.parse(text, "x")), text)
check("write a block", pdx.write(b), 'c = "x y"\nd = { 1 2 }\n')
-- a tree the Lua changed or built by hand
t[1].value.text = 7
table.insert(t, { key = { text = "k", quoted = true }, op = "<=", value = { type = "rgb", { text = 1.5 }, { text = "y", quoted = true } }, line = 9 })
local changed = pdx.write(t)
check("write changed start", changed:sub(1, 6), "a = 7\n"); check("write changed end", changed:sub(-23), '"k" <= rgb { 1.5 "y" }\n')
-- many `key = { }` children (a save's planets): each closed block gives its stack slots back
local many, want = {}, {}
for i = 1, 20000 do
    many[i] = { key = { text = tostring(i) }, op = "=", value = { { key = { text = "a" }, op = "=", value = { { text = "1" } } } } }
    want[i] = i .. " = {\n\ta = { 1 }\n}\n"
end
local ok, wide = pcall(pdx.write, many)
check("write many blocks", ok and wide == table.concat(want), true)
if not ok then check("write many blocks error", wide, nil) end
check("write not a table", pcall(pdx.write, 5), false)
check("write a bad entry", pcall(pdx.write, { 5 }), false)
check("unescape", pdx.unescape('say \\"hi\\" \\\\ \\x'), 'say "hi" \\ \\x')
check("unescape plain", pdx.unescape("plain"), "plain")
check("module again", require("pdxscript"), pdx)

-- the file system
local fs = src.filesystem(GAME)
check("fs game_dir", fs.game_dir, GAME); check("fs vfs", type(fs.vfs), "string"); check("fs rust", fs.rust, RUST)
check("fs roots", #fs.roots, 1); check("fs root name", fs.roots[1].name, "vanilla")
check("filesystem_of string", src.filesystem_of(GAME) == src.filesystem_of(GAME), true)
check("filesystem_of table", src.filesystem_of(fs), fs)
check("filesystems", #src.filesystems(), 1)
local files = fs:files("common/scripted_triggers", "txt")
check("files", table.concat(files, " "), "common/scripted_triggers/a.txt common/scripted_triggers/b.txt common/scripted_triggers/bad.txt common/scripted_triggers/broken.txt")
check("source.files", #src.files(GAME, "common/scripted_triggers", "txt"), 4)
check("files deep", #fs:files("common/inline_scripts", "txt"), 2)
check("path", fs:path("common/other/mod_only.txt"):sub(-25), "common/other/mod_only.txt")
check("path missing", fs:path("common/other/none.txt"), nil)
check("read", fs:read("common/scripted_triggers/b.txt"), "other = { replaced = yes }\nlast_one = { x = 1 }\n")
local no, why = fs:read("nope.txt")
check("read missing", no, nil); check("read message type", type(why), "string")

-- the parse cache
local before = src.stats.parses
local tree = src.parse(fs, "common/scripted_triggers/a.txt")
check("parse count", src.stats.parses, before + 1)
check("parse cached", src.parse(GAME, "common/scripted_triggers/a.txt") ~= tree, true) -- another file system, its own cache
check("parse cached same", src.parse(fs, "common/scripted_triggers/a.txt"), tree)
check("cache hit counted", src.stats.cached >= 1, true)
check("tree name", tree.name, "common/scripted_triggers/a.txt")
local bad, bad_message = src.parse(fs, "common/scripted_triggers/bad.txt")
check("parse error", bad, nil); check("parse error message", bad_message, "common/scripted_triggers/bad.txt:2:1: the file ends after '=' (no value)")
check("parse error cached", select(2, src.parse(fs, "common/scripted_triggers/bad.txt")), bad_message)
local nothing, nomsg = src.parse(fs, "common/none.txt")
check("parse missing", nothing, nil); check("parse missing message type", type(nomsg), "string")
-- a changed file is read again
local p = fs:path("common/other/mod_only.txt")
local first = src.parse(fs, "common/other/mod_only.txt")
local f = io.open(p, "wb"); f:write("game = no\n"); f:close()
check("unchanged until told", src.parse(fs, "common/other/mod_only.txt"), first)
RUST.vfs_changed(fs.vfs, { "common/other/mod_only.txt" })
check("changed file", src.parse(fs, "common/other/mod_only.txt")[1].value.text, "no")

-- definitions
local defs, errors, vars = src.definitions(fs, "common/scripted_triggers")
-- broken.txt (a block left open at the end of the file) still defines x, as in the game
check("definitions", (function() local n = 0 for _ in pairs(defs) do n = n + 1 end return n end)(), 4)
check("later replaces", defs.other.file, "common/scripted_triggers/b.txt")
check("later block", defs.other.block[1].key.text, "replaced")
check("definition line", defs.my_trigger.line, 3); check("definition last", defs.my_trigger.last, 7)
check("definition end", defs.last_one.last, math.huge)
check("block is the tree's", defs.my_trigger.block, tree[2].value)
check("quoted key is not a definition", defs.quoted, nil)
check("definition path", defs.last_one.path:sub(-30), "common/scripted_triggers/b.txt")
check("errors", #errors, 1)
check("vars a", vars["common/scripted_triggers/a.txt"].limit, "3")
check("vars bad", vars["common/scripted_triggers/bad.txt"], false)
-- an instance of a scripted trigger
local with, e1 = src.instantiate(fs, defs.my_trigger, { { "COUNT", "5" } })
check("instance", e1, nil)
check("instance param", with[1].value.text, "5")
check("instance entries", #with, 2)
check("instance name", with[2].value.text, "x world")
local without = src.instantiate(fs, defs.my_trigger, {})
check("instance default", without[1].value.text, "0")
check("instance line", without[1].line, 5)
check("instance given", src.instantiate(fs, defs.my_trigger, { { "WHO", "you" } })[2].value.text, "x you")
check("instance, later argument wins", src.instantiate(fs, defs.my_trigger, { { "COUNT", "1" }, { "COUNT", "2" } })[1].value.text, "2")

-- inline scripts
local ev = src.parse(fs, "events/e.txt")
local errs, used = {}, {}
local ex = src.expand(fs, ev, errs, 0, "file: events/e.txt", nil, used)
check("expand makes a new tree", ex ~= ev, true)
check("expand leaves the tree", ev[2].value[2].value[1].key.text, "inline_script")
check("expand keeps a plain statement", ex[3], ev[3])
local imm = ex[2].value[2].value
check("expand entries", #imm, 3)
check("expand entry", imm[1].key.text, "add_modifier"); check("expand origin", imm[1].inline, "file: events/e.txt:5(inline_script) common/inline_scripts/jobs/add.txt")
check("expand second origin", imm[2].inline, imm[1].inline); check("expand own entry", imm[3].inline, nil)
local opt = ex[2].value[3].value
check("expand nested", opt[1].key.text, "add_modifier")
check("expand nested param", opt[1].value[1].value.text, "$MOD$") -- arguments are not passed on to a nested inline script
check("expand nested origin", opt[1].inline, "file: events/e.txt:9(inline_script) common/inline_scripts/jobs/twice.txt:1(inline_script) common/inline_scripts/jobs/add.txt")
check("expand after", opt[3].key.text, "after")
check("expand errors", #errs, 1); check("expand error", errs[1]:sub(1, 36), "line 12: inline_script jobs/none: no")
check("expand used", used["common/inline_scripts/jobs/add.txt"] and used["common/inline_scripts/jobs/twice.txt"] and used["common/inline_scripts/jobs/none.txt"], true)
local plain = ev[3].value
check("nothing to expand", src.expand(fs, plain), plain)
check("expand a block of a game directory", src.expand(GAME, ev[2].value) ~= ev[2].value, true)
check("expand an entry", #src.expand(fs, { ev[2].value[1] }), 1)
check("expand with errors table", select("#", src.expand(fs, ev, {})), 1)
check("expand not a table", pcall(src.expand, fs, 5), false)
local inst = src.instantiate(fs, defs.my_trigger, {}, nil, "file: x")
check("instance of a script with nothing to expand", inst[1].key.text, "count")

-- the launcher's mods
local mods, mods_message = src.enabled_mods(DOCS)
check("mods", mods_message, nil); check("mod count", #mods, 1)
check("mod descriptor", mods[1].descriptor, "mod/a.mod"); check("mod name", mods[1].name, "A mod")
check("mod path", mods[1].path, DOCS .. "/mods/a"); check("mod replace", mods[1].replace["common/other"], true)
check("mod archive", mods[1].archive, nil)
local none, none_message = src.enabled_mods(DOCS .. "/missing")
check("no mods", none, nil); check("no mods message", none_message:find("dlc_load.json", 1, true) ~= nil, true)
local mfs, mlist, mmessage = src.game_filesystem(GAME, DOCS)
check("game_filesystem mods", #mlist, 1); check("game_filesystem message", mmessage, nil)
check("mod roots", #mfs.roots, 2)
check("mod listing", table.concat(mfs:files("common/scripted_triggers", "txt"), " "):find("c.txt", 1, true) ~= nil, true)
check("replace_path hides", table.concat(mfs:files("common/other", "txt"), " "), "common/other/new.txt")
check("mod path", mfs:path("common/scripted_triggers/c.txt"):sub(-37), "mods/a/common/scripted_triggers/c.txt")
local mdefs = src.definitions(mfs, "common/scripted_triggers")
check("mod definition wins", mdefs.other.block[1].key.text, "modded")
check("mod definition", mdefs.from_mod.file, "common/scripted_triggers/c.txt")
local nofs, nolist, nomessage = src.game_filesystem(GAME, DOCS .. "/missing")
check("game_filesystem without mods", #nolist, 0); check("game_filesystem without mods message", type(nomessage), "string")
check("game_filesystem without mods roots", #nofs.roots, 1)
-- the same module after package.loaded is cleared (a reload)
package.loaded["stellar.script.source"] = nil
check("same module", require("stellar.script.source"), src)
return table.concat(out, "\n")
"##;

#[test]
fn script_modules() {
    let (game, docs) = make_folders();
    let lua = stellar_sim::runtime::new_lua().unwrap();
    lua.globals().set("GAME", game.to_string_lossy().replace('\\', "/")).unwrap();
    lua.globals().set("DOCS", docs.to_string_lossy().replace('\\', "/")).unwrap();
    let result: mlua::Result<String> = lua.load(SCRIPT).set_name("=script").eval();
    let _ = std::fs::remove_dir_all(game.parent().unwrap());
    let failures = result.unwrap();
    assert!(failures.is_empty(), "\n{failures}");
}

//! The oracle: the readers served to Lua (`stellar_render_data::lua`, built on the Rust ports)
//! against the Lua modules they replace (`sim/render/lua/render/{gfx,models,particles,portraits,
//! newgame_dlc,texture_set}.lua`), in the simulation's Lua state, on the game's files.
//!
//!   cargo_msvc.cmd stellar-render-data test --release --features lua --test oracle -- --nocapture --test-threads=1
//!
//! * `STELLARIS_DIR`: the game's folder (default `H:\SteamLibrary\steamapps\common\Stellaris`)
//! * `STELLAR_MODS_DIR`: the documents folder of the launcher: the mods mounted over the game (the
//!   readers that parse through the file system read the mods' files, those that list the game
//!   folder with `RUST.list_files` do not)
//!
//! Every comparison is a deep equality of Lua values (numbers bit for bit, strings byte for byte),
//! except where a test says what it ignores (timings, the order of a table `pairs` gives).
//! Removed with the Lua modules.

use std::path::{Path, PathBuf};
use std::time::Instant;

use mlua::{Function, Lua, MultiValue, Table, Value};

fn game_dir() -> String {
    std::env::var("STELLARIS_DIR").unwrap_or_else(|_| r"H:\SteamLibrary\steamapps\common\Stellaris".to_string()).replace('\\', "/")
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

struct Env {
    lua: Lua,
    gd: String,
}

fn env() -> Env {
    let gd = game_dir();
    let root = std::fs::canonicalize(repo()).unwrap().to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    std::env::set_var("STELLAR_HOME", &root);
    let lua = stellar_sim::runtime::new_lua().unwrap();
    lua.load(format!("package.path = [[{root}/sim/render/lua/?.lua;]] .. package.path")).exec().unwrap();
    let gd2 = gd.clone();
    let subdirs = lua.create_function(move |_, rel: String| Ok(stellar_render_data::util::subdirs(&gd2, &rel))).unwrap();
    lua.globals().set("RENDER_SUBDIRS", subdirs).unwrap();
    lua.globals().set("RENDER_GAME_DIR", gd.as_str()).unwrap();
    // the Rust modules as `require("render.x")` finds them, the Lua originals by `orig`
    stellar_render_data::lua::register(&lua).unwrap();
    Env { lua, gd }
}

impl Env {
    /// The Lua module of `sim/render/lua/render/<name>.lua`, run from its file.
    fn orig(&self, name: &str) -> Table {
        let path = repo().join(format!("sim/render/lua/render/{name}.lua"));
        let code = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        self.lua.load(code).set_name(format!("@{}", path.display())).eval().unwrap_or_else(|e| panic!("{name}.lua: {e}"))
    }

    /// The Rust module as the renderer requires it.
    fn rust(&self, name: &str) -> Table {
        self.lua.globals().get::<Function>("require").unwrap().call(format!("render.{name}")).unwrap()
    }
}

// the comparison --------------------------------------------------------------------------------

#[derive(Default)]
struct Diffs {
    total: usize,
    shown: Vec<String>,
}

impl Diffs {
    fn add(&mut self, what: String) {
        self.total += 1;
        if self.shown.len() < 25 {
            self.shown.push(what);
        }
    }
}

fn show(v: &Value) -> String {
    match v {
        Value::Nil => "nil".into(),
        Value::Boolean(b) => b.to_string(),
        Value::Number(n) => format!("{n:?}"),
        Value::Integer(n) => n.to_string(),
        Value::String(s) => format!("{:?}", s.to_string_lossy()),
        Value::Table(_) => "{table}".into(),
        other => format!("{other:?}"),
    }
}

fn key_text(k: &Value) -> String {
    match k {
        Value::String(s) => s.to_string_lossy().to_string(),
        other => show(other),
    }
}

enum OKey {
    S(String),
    N(f64),
    V(Value),
}

/// Deep equality of two Lua values; `ignore` names keys (at any depth) that are not compared.
fn diff(a: &Value, b: &Value, path: &str, ignore: &[&str], out: &mut Diffs) {
    match (a, b) {
        (Value::Table(x), Value::Table(y)) => {
            // owned keys: a Lua reference per key would run out of mlua's auxiliary stack on big tables
            let mut keys: std::collections::BTreeMap<String, OKey> = std::collections::BTreeMap::new();
            for t in [x, y] {
                for p in t.pairs::<Value, Value>() {
                    let k = p.unwrap().0;
                    let name = key_text(&k);
                    let tag = match &k {
                        Value::String(_) => 's',
                        Value::Integer(_) | Value::Number(_) => 'n',
                        _ => 'o',
                    };
                    keys.entry(format!("{tag}{name}")).or_insert(match k {
                        Value::String(s) => match s.to_str() {
                            Ok(t) => OKey::S(t.to_string()),
                            Err(_) => OKey::V(Value::String(s)),
                        },
                        Value::Integer(i) => OKey::N(i as f64),
                        Value::Number(n) => OKey::N(n),
                        other => OKey::V(other),
                    });
                }
            }
            for (tagged, k) in keys {
                let name = tagged[1..].to_string();
                if ignore.contains(&name.as_str()) {
                    continue;
                }
                let (va, vb): (Value, Value) = match &k {
                    OKey::S(s) => (x.raw_get(s.as_str()).unwrap(), y.raw_get(s.as_str()).unwrap()),
                    OKey::N(n) => (x.raw_get(*n).unwrap(), y.raw_get(*n).unwrap()),
                    OKey::V(v) => (x.raw_get(v.clone()).unwrap(), y.raw_get(v.clone()).unwrap()),
                };
                diff(&va, &vb, &format!("{path}.{name}"), ignore, out);
            }
        }
        (Value::Number(x), Value::Number(y)) => {
            let same = x.to_bits() == y.to_bits() || (*x == 0.0 && *y == 0.0) || (x.is_nan() && y.is_nan());
            if !same {
                out.add(format!("{path}: {x:?} against {y:?}"));
            }
        }
        (Value::Integer(x), Value::Integer(y)) => {
            if x != y {
                out.add(format!("{path}: {x} against {y}"));
            }
        }
        (Value::Integer(x), Value::Number(y)) | (Value::Number(y), Value::Integer(x)) => {
            if *x as f64 != *y {
                out.add(format!("{path}: {x} against {y:?}"));
            }
        }
        (Value::String(x), Value::String(y)) => {
            if x.as_bytes() != y.as_bytes() {
                out.add(format!("{path}: {} against {}", show(a), show(b)));
            }
        }
        (Value::Boolean(x), Value::Boolean(y)) => {
            if x != y {
                out.add(format!("{path}: {x} against {y}"));
            }
        }
        (Value::Nil, Value::Nil) => {}
        _ => out.add(format!("{path}: {} against {}", show(a), show(b))),
    }
}

fn report(what: &str, compared: usize, d: &Diffs) {
    println!("{what}: {compared} compared, {} differences", d.total);
    for s in &d.shown {
        println!("    {s}");
    }
}

fn expect_none(d: &Diffs) {
    assert_eq!(d.total, 0, "differences (the first ones above)");
}

fn sorted_keys(t: &Table) -> Vec<String> {
    let mut v: Vec<String> = t.pairs::<String, Value>().map(|p| p.unwrap().0).collect();
    v.sort();
    v
}

fn timed<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let t = Instant::now();
    let r = f();
    (r, t.elapsed().as_secs_f64())
}

// gfx -------------------------------------------------------------------------------------------

#[test]
fn gfx() {
    let e = env();
    let (lua_db, lua_s) = timed(|| e.orig("gfx").get::<Function>("load").unwrap().call::<Table>(e.gd.as_str()).unwrap());
    let (rs_db, rs_s) = timed(|| e.rust("gfx").get::<Function>("load").unwrap().call::<Table>(e.gd.as_str()).unwrap());
    let mut d = Diffs::default();
    diff(&Value::Table(lua_db.clone()), &Value::Table(rs_db.clone()), "db", &["seconds"], &mut d);
    let n = lua_db.get::<Table>("sprites").unwrap().pairs::<Value, Value>().count();
    println!(
        "gfx: {n} sprites, {} fonts, {} files; Lua {lua_s:.3} s, Rust (with the tables) {rs_s:.3} s",
        lua_db.get::<Table>("fonts").unwrap().pairs::<Value, Value>().count(),
        lua_db.get::<f64>("files").unwrap()
    );
    report("gfx db", n, &d);
    expect_none(&d);
    // get: every block of every sprite's file (the Lua trees the windows read), every key in any case
    let get_lua = e.orig("gfx").get::<Function>("get").unwrap();
    let get_rs = e.rust("gfx").get::<Function>("get").unwrap();
    let sources: Table = e.lua.load(format!(r#"
        local source = require("stellar.script.source")
        local blocks = {{}}
        for _, f in ipairs(source.files("{gd}", "interface", "gui")) do
            local tree = source.parse("{gd}", f)
            local function walk(b, depth)
                for _, x in ipairs(b) do
                    if x.op and x.key and type(x.value) == "table" and x.value.text == nil then
                        blocks[#blocks + 1] = x.value
                        if depth < 6 then walk(x.value, depth + 1) end
                    end
                end
            end
            if tree then walk(tree, 0) end
            if #blocks > 60000 then break end
        end
        return blocks
    "#, gd = e.gd)).eval().unwrap();
    let keys = ["name", "spriteType", "quadTextureSprite", "position", "size", "orientation", "buttonText", "text", "x", "y", "NAME", "SpRiTeTyPe", "nothing", "font", "tooltip"];
    let mut d = Diffs::default();
    let mut n = 0;
    let (mut get_t_lua, mut get_t_rs) = (0.0, 0.0);
    for block in sources.sequence_values::<Table>() {
        let block = block.unwrap();
        for k in keys {
            let (a, ta): (Value, f64) = timed(|| get_lua.call((block.clone(), k)).unwrap());
            let (b, tb): (Value, f64) = timed(|| get_rs.call((block.clone(), k)).unwrap());
            (get_t_lua, get_t_rs) = (get_t_lua + ta, get_t_rs + tb);
            // the same table (a block) or the same text
            let same = match (&a, &b) {
                (Value::Table(x), Value::Table(y)) => x.equals(y).unwrap(),
                _ => a == b,
            };
            n += 1;
            if !same {
                d.add(format!("get({k}): {} against {}", show(&a), show(&b)));
            }
        }
    }
    println!("gfx.get: Lua {get_t_lua:.3} s, Rust {get_t_rs:.3} s over {n} calls (with the call overhead of the harness)");
    report("gfx.get", n, &d);
    expect_none(&d);
}

// particles -------------------------------------------------------------------------------------

#[test]
fn particles() {
    let e = env();
    let (lua_db, lua_s) = timed(|| e.orig("particles").get::<Function>("load").unwrap().call::<Table>(e.gd.as_str()).unwrap());
    let (rs_db, rs_s) = timed(|| e.rust("particles").get::<Function>("load").unwrap().call::<Table>(e.gd.as_str()).unwrap());
    let mut d = Diffs::default();
    diff(&Value::Table(lua_db.clone()), &Value::Table(rs_db.clone()), "db", &[], &mut d);
    let effects = lua_db.get::<Table>("effects").unwrap();
    let n = effects.pairs::<Value, Value>().count();
    println!(
        "particles: {n} effects, {} types, {} files; Lua {lua_s:.3} s, Rust (with the tables) {rs_s:.3} s",
        lua_db.get::<Table>("types").unwrap().pairs::<Value, Value>().count(),
        lua_db.get::<f64>("files").unwrap()
    );
    report("particles db", n, &d);
    expect_none(&d);
    let desc_lua = e.orig("particles").get::<Function>("describe").unwrap();
    let desc_rs = e.rust("particles").get::<Function>("describe").unwrap();
    let mut names = sorted_keys(&effects);
    names.push("no_such_effect".into());
    let mut d = Diffs::default();
    for name in &names {
        let a: MultiValue = desc_lua.call((lua_db.clone(), name.as_str())).unwrap();
        let b: MultiValue = desc_rs.call((rs_db.clone(), name.as_str())).unwrap();
        let (a, b): (Vec<Value>, Vec<Value>) = (a.into_iter().collect(), b.into_iter().collect());
        for i in 0..a.len().max(b.len()) {
            diff(a.get(i).unwrap_or(&Value::Nil), b.get(i).unwrap_or(&Value::Nil), &format!("describe({name})[{i}]"), &[], &mut d);
        }
    }
    report("particles.describe", names.len(), &d);
    expect_none(&d);
}

// models ----------------------------------------------------------------------------------------

/// describe's `settings` are in the order `pairs` gave in Lua: sorted by shape on both sides.
fn sort_settings(t: &Table) {
    if let Ok(Value::Table(s)) = t.get::<Value>("settings") {
        let mut items: Vec<Table> = s.sequence_values::<Table>().map(|x| x.unwrap()).collect();
        items.sort_by_key(|x| x.get::<String>("shape").unwrap_or_default());
        for (i, it) in items.into_iter().enumerate() {
            s.raw_set(i + 1, it).unwrap();
        }
    }
}

#[test]
fn models() {
    let e = env();
    let lua_m = e.orig("models");
    let rs_m = e.rust("models");
    let (lua_db, lua_s) = timed(|| lua_m.get::<Function>("load").unwrap().call::<Table>(e.gd.as_str()).unwrap());
    let (rs_db, rs_s) = timed(|| rs_m.get::<Function>("load").unwrap().call::<Table>(e.gd.as_str()).unwrap());
    let entities = lua_db.get::<Table>("entities").unwrap();
    let meshes = lua_db.get::<Table>("meshes").unwrap();
    println!(
        "models: {} entities, {} meshes, {} animations, {} files ({} errors); Lua {lua_s:.3} s, Rust (with the tables) {rs_s:.3} s",
        entities.pairs::<Value, Value>().count(),
        meshes.pairs::<Value, Value>().count(),
        lua_db.get::<Table>("anims").unwrap().pairs::<Value, Value>().count(),
        lua_db.get::<f64>("files").unwrap(),
        lua_db.get::<f64>("errors").unwrap()
    );
    let mut d = Diffs::default();
    diff(&Value::Table(lua_db.clone()), &Value::Table(rs_db.clone()), "db", &["seconds"], &mut d);
    report("models db", entities.pairs::<Value, Value>().count() + meshes.pairs::<Value, Value>().count(), &d);
    expect_none(&d);
    // describe every name: the non-portraits first, then the portraits' (which read their files)
    let mut names = sorted_keys(&entities);
    names.extend(sorted_keys(&meshes));
    names.push("no_such_model".into());
    names.sort();
    names.dedup();
    let (portrait, plain): (Vec<String>, Vec<String>) = names.into_iter().partition(|n| n.contains("portrait"));
    let desc_lua = lua_m.get::<Function>("describe").unwrap();
    let desc_rs = rs_m.get::<Function>("describe").unwrap();
    let mut d = Diffs::default();
    let mut n = 0;
    let mut run = |names: &[String], d: &mut Diffs| {
        for name in names {
            let a: MultiValue = desc_lua.call((lua_db.clone(), name.as_str())).unwrap();
            let b: MultiValue = desc_rs.call((rs_db.clone(), name.as_str())).unwrap();
            let (a, b): (Vec<Value>, Vec<Value>) = (a.into_iter().collect(), b.into_iter().collect());
            for v in a.iter().chain(b.iter()) {
                if let Value::Table(t) = v {
                    sort_settings(t);
                }
            }
            for i in 0..a.len().max(b.len()) {
                diff(a.get(i).unwrap_or(&Value::Nil), b.get(i).unwrap_or(&Value::Nil), &format!("describe({name})[{i}]"), &[], d);
            }
            n += 1;
        }
    };
    run(&plain, &mut d);
    run(&portrait, &mut d);
    report("models.describe", n, &d);
    expect_none(&d);
    // the db after the portraits were read: the same
    let mut d = Diffs::default();
    diff(&Value::Table(lua_db.clone()), &Value::Table(rs_db.clone()), "db", &["seconds"], &mut d);
    report("models db with the portraits", lua_db.get::<Table>("entities").unwrap().pairs::<Value, Value>().count(), &d);
    expect_none(&d);
    println!(
        "models with the portraits: {} entities, {} files",
        lua_db.get::<Table>("entities").unwrap().pairs::<Value, Value>().count(),
        lua_db.get::<f64>("files").unwrap()
    );
}

// newgame_dlc -----------------------------------------------------------------------------------

#[test]
fn newgame_dlc() {
    let e = env();
    let lua_m = e.orig("newgame_dlc");
    let rs_m = e.rust("newgame_dlc");
    let mut d = Diffs::default();
    diff(&lua_m.get::<Value>("DEFAULT").unwrap(), &rs_m.get::<Value>("DEFAULT").unwrap(), "DEFAULT", &[], &mut d);
    expect_none(&d);
    // the inputs: every scripted trigger's name and block, every prescripted design's `playable`
    // and every block of every game setup's `visible`: Lua trees from stellar.script.source
    let inputs: Table = e
        .lua
        .load(format!(
            r#"
        local source = require("stellar.script.source")
        local gd = "{gd}"
        local out = {{}}
        local names = {{}}
        local function walk(b, depth)
            for _, x in ipairs(b) do
                if x.op and x.key then
                    names[x.key.text] = true
                    if type(x.value) == "table" and x.value.text == nil then
                        out[#out + 1] = {{ block = x.value }}
                        if depth < 6 then walk(x.value, depth + 1) end
                    elseif x.value.text then
                        names[x.value.text] = true
                    end
                end
            end
        end
        for _, f in ipairs(source.files(gd, "common/scripted_triggers", "txt")) do
            local tree = source.parse(gd, f)
            if tree then walk(tree, 0) end
        end
        local function playable(dir)
            for _, f in ipairs(source.files(gd, dir, "txt")) do
                local tree = source.parse(gd, f)
                for _, x in ipairs(tree or {{}}) do
                    if x.op and x.key and type(x.value) == "table" and x.value.text == nil then
                        for _, y in ipairs(x.value) do
                            if y.op and y.key and y.key.text == "playable" then
                                out[#out + 1] = {{ block = y.value.text and y.value.text or y.value, label = f .. ":" .. x.key.text }}
                            end
                        end
                    end
                end
            end
        end
        playable("prescripted_countries")
        for _, f in ipairs(source.files(gd, "common/game_setup", "txt")) do
            local tree = source.parse(gd, f)
            if tree then walk(tree, 3) end
        end
        for n in pairs(names) do out[#out + 1] = {{ name = n }} end
        return out
    "#,
            gd = e.gd
        ))
        .eval()
        .unwrap();
    let count = inputs.sequence_values::<Value>().count();
    // the DLC sets: the default, none, each alone, and random subsets of every name seen
    let all: Vec<String> = [
        "Ancient Relics Story Pack", "Anniversary Portraits", "Apocalypse", "Aquatics Species Pack", "Distant Stars Story Pack",
        "Federations", "Horizon Signal", "Leviathans Story Pack", "Lithoids Species Pack", "Megacorp", "Necroids Species Pack",
        "Nemesis", "Overlord", "Plantoids Species Pack", "Utopia", "Humanoids Species Pack", "Synthetic Dawn Story Pack",
        "Galactic Paragons", "First Contact Story Pack", "Machine Age", "Cosmic Storms", "BioGenesis", "Astral Planes",
        "The Machine Age", "Grand Archive", "Season Pass",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let mut sets: Vec<Vec<String>> = vec![Vec::new(), all.clone()];
    sets.extend(all.iter().map(|n| vec![n.clone()]));
    let mut seed = 0x2545F4914F6CDD1Du64;
    for _ in 0..40 {
        let mut s = Vec::new();
        for n in &all {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            if seed & 1 == 1 {
                s.push(n.clone());
            }
        }
        sets.push(s);
    }
    let set_lua = lua_m.get::<Function>("set").unwrap();
    let set_rs = rs_m.get::<Function>("set").unwrap();
    let eval_lua = lua_m.get::<Function>("eval").unwrap();
    let eval_rs = rs_m.get::<Function>("eval").unwrap();
    let mut d = Diffs::default();
    let mut n = 0;
    let mut trues = 0;
    let (mut t_lua, mut t_rs) = (0.0, 0.0);
    for names in &sets {
        let list = e.lua.create_sequence_from(names.iter().map(String::as_str)).unwrap();
        let sl: Table = set_lua.call(list.clone()).unwrap();
        let sr: Table = set_rs.call(list).unwrap();
        for input in inputs.sequence_values::<Table>() {
            let input = input.unwrap();
            let arg: Value = match input.get::<Value>("block").unwrap() {
                Value::Nil => input.get::<Value>("name").unwrap(),
                b => b,
            };
            let (a, ta) = timed(|| eval_lua.call::<bool>((e.gd.as_str(), sl.clone(), arg.clone())).unwrap());
            let (b, tb) = timed(|| eval_rs.call::<bool>((e.gd.as_str(), sr.clone(), arg.clone())).unwrap());
            t_lua += ta;
            t_rs += tb;
            n += 1;
            trues += a as usize;
            if a != b {
                d.add(format!("set {:?}, input {:?}: {a} against {b}", names, input.get::<Value>("label").map(|l| show(&l)).unwrap_or_default()));
            }
        }
    }
    println!("newgame_dlc: {count} inputs x {} sets; {trues} true; Lua {t_lua:.3} s, Rust {t_rs:.3} s", sets.len());
    report("newgame_dlc.eval", n, &d);
    expect_none(&d);
}

// portraits -------------------------------------------------------------------------------------

/// The comparison of the two portraits modules, in Lua (the same state, the same game files):
/// the database, `leader`, `ruler` and `species` over combinations of keys, genders, classes and
/// indices, `inset`, `element` and `icon` over the .gui files that name a portrait, `put` and
/// `card` over fresh item lists.
const PORTRAITS_ORACLE: &str = r#"
local lua_m, rs_m, gd = ...
local source = require("stellar.script.source")
local total, shown, compared = 0, {}, 0

local function fmt(v)
    if type(v) == "number" then return string.format("%.17g", v) end
    return tostring(v)
end

local function same(a, b, path, ignore)
    if type(a) ~= type(b) then
        total = total + 1
        if #shown < 25 then shown[#shown + 1] = path .. ": " .. fmt(a) .. " against " .. fmt(b) end
        return
    end
    if type(a) == "table" then
        local seen = {}
        for k, v in pairs(a) do
            seen[k] = true
            if not (ignore and ignore[k]) then same(v, b[k], path .. "." .. tostring(k), ignore) end
        end
        for k, v in pairs(b) do
            if not seen[k] and not (ignore and ignore[k]) then same(nil, v, path .. "." .. tostring(k), ignore) end
        end
    elseif a ~= b and not (a ~= a and b ~= b) then
        total = total + 1
        if #shown < 25 then shown[#shown + 1] = path .. ": " .. fmt(a) .. " against " .. fmt(b) end
    end
end

local function cmp(path, a, b, ignore)
    compared = compared + 1
    same(a, b, path, ignore)
end

local out = {}
local function section(name, fn)
    local t0, c0, d0 = os.clock(), compared, total
    fn()
    out[#out + 1] = string.format("%s: %d compared, %d differences", name, compared - c0, total - d0)
end

local function sorted(t)
    local ks = {}
    for k in pairs(t) do ks[#ks + 1] = k end
    table.sort(ks)
    return ks
end

local t0 = os.clock()
local ldb = lua_m.db(gd)
local t_lua_db = os.clock() - t0
t0 = os.clock()
local rdb = rs_m.db(gd)
local t_rs_db = os.clock() - t0
out[#out + 1] = string.format("db load: Lua %.3f s, Rust %.3f s", t_lua_db, t_rs_db)

section("db", function()
    for _, part in ipairs({ "portraits", "groups", "selectors" }) do
        local a, b = {}, {}
        for k in pairs(ldb[part]) do a[k] = true end
        for k in pairs(rdb[part]) do b[k] = true end
        cmp("db." .. part, a, b)
        out[#out + 1] = string.format("  %s: %d keys", part, #sorted(a))
    end
    for _, part in ipairs({ "character", "character_large", "room", "character_without_room" }) do
        cmp("db." .. part, ldb[part], rdb[part])
    end
end)

local group_keys = sorted(ldb.groups)
local portrait_keys = sorted(ldb.portraits)
local seed = 12345
local function rnd(n)
    seed = (seed * 1103515245 + 12345) % 2147483648
    return seed % n + 1
end
local function pick(list) return list[rnd(#list)] end

local keys = {}
for _, k in ipairs(group_keys) do keys[#keys + 1] = k end
for _, k in ipairs(portrait_keys) do keys[#keys + 1] = k end
keys[#keys + 1] = "no_such_portrait"
keys[#keys + 1] = ""

local genders = { false, "male", "female", "indeterminable", "other", "" }
local classes = { false, "ruler", "official", "commander", "scientist" }
local ids = { false, 0, 1, 2, 3, 7, 13, 100, 12345, -3, 2.7 }

local nres = 0
local t_lua, t_rs = 0, 0
local function both(f_lua, f_rs, label, ignore)
    local c = os.clock()
    local a = f_lua()
    t_lua = t_lua + (os.clock() - c)
    c = os.clock()
    local b = f_rs()
    t_rs = t_rs + (os.clock() - c)
    nres = nres + 1
    cmp(label, a, b, ignore)
    return a
end
local IGN = { def = true }

section("leader", function()
    for _, key in ipairs(keys) do
        for _, g in ipairs(genders) do
            for _, c in ipairs(classes) do
                for _, r in ipairs({ false, true }) do
                    for _, i in ipairs(ids) do
                        local l = { portrait = key, gender = g or nil, class = c or nil, ruler = r or nil, id = i or nil }
                        both(function() return lua_m.leader(gd, l) end, function() return rs_m.leader(gd, l) end,
                            "leader " .. key .. "/" .. tostring(g) .. "/" .. tostring(c) .. "/" .. tostring(r) .. "/" .. tostring(i), IGN)
                    end
                end
            end
        end
    end
    -- no leader, no portrait
    both(function() return lua_m.leader(gd, nil) end, function() return rs_m.leader(gd, nil) end, "leader nil", IGN)
    both(function() return lua_m.leader(gd, {}) end, function() return rs_m.leader(gd, {}) end, "leader {}", IGN)
    both(function() return lua_m.leader(gd, { portrait = "" }) end, function() return rs_m.leader(gd, { portrait = "" }) end, "leader ''", IGN)
    both(function() return lua_m.leader(gd, { portrait = group_keys[1], id = "5" }) end, function() return rs_m.leader(gd, { portrait = group_keys[1], id = "5" }) end, "leader id string", IGN)
end)

local rgenders = { false, "male", "female", "other", "indeterminable" }
local rclasses = { false, "ruler", "commander" }
local idx = { false, 0, 1, 2, 3, 5, "0", "2", 2.5 }

section("ruler", function()
    for _, key in ipairs(keys) do
        for n = 1, 60 do
            local d = { ruler = { portrait = key, gender = pick(rgenders) or nil, texture = pick(idx) or nil, leader_class = pick(rclasses) or nil,
                phenotype = pick(idx) or nil, clothes = pick(idx) or nil, attachment = pick(idx) or nil } }
            if n % 5 == 0 then d.ruler.portrait = nil; d.species = { portrait = key } end
            both(function() return lua_m.ruler(gd, d) end, function() return rs_m.ruler(gd, d) end, "ruler " .. key .. " #" .. n, IGN)
        end
    end
    both(function() return lua_m.ruler(gd, nil) end, function() return rs_m.ruler(gd, nil) end, "ruler nil", IGN)
    both(function() return lua_m.ruler(gd, {}) end, function() return rs_m.ruler(gd, {}) end, "ruler {}", IGN)
end)

section("species", function()
    local sg = { false, "male", "female", "not_set", "other" }
    local looks = { false, { clothes = 0, attachment = 0 }, { clothes = 4, attachment = 1 }, { clothes = "2" }, { attachment = 3 }, { clothes = 99, attachment = 99 } }
    for _, key in ipairs(keys) do
        for _, g in ipairs(sg) do
            for _, look in ipairs(looks) do
                local d = { species = { portrait = key, gender = g or nil } }
                both(function() return lua_m.species(gd, d, look or nil) end, function() return rs_m.species(gd, d, look or nil) end,
                    "species " .. key .. "/" .. tostring(g), IGN)
            end
        end
    end
    both(function() return lua_m.species(gd, nil) end, function() return rs_m.species(gd, nil) end, "species nil", IGN)
end)

-- the portraits the rest runs on: a spread of the leaders' results
local samples = {}
do
    local every = math.max(1, math.floor(#keys / 80))
    for i = 1, #keys, every do
        local p = lua_m.leader(gd, { portrait = keys[i], gender = "female", class = "commander", id = i })
        if p then samples[#samples + 1] = p end
    end
    out[#out + 1] = "  inset samples: " .. #samples
end

section("inset", function()
    local types = { false, "character", "character_large", "room", "character_without_room", "bogus" }
    local scales = { false, 0.5, 1, 1.37, 2 }
    local clips = { false, { x = 0, y = 0, w = 10000, h = 10000 }, { x = 20, y = 30, w = 200, h = 150 }, { x = 400, y = 20, w = 100, h = 100 },
        { x = -50, y = -50, w = 80, h = 60 }, { x = 5, y = 5, w = 0, h = 100 } }
    local modes = { false, "close_up", "mid_close_up", "other" }
    for si, p in ipairs(samples) do
        for _, ty in ipairs(types) do
            for _, sc in ipairs(scales) do
                for _, cl in ipairs(clips) do
                    local mode = pick(modes) or nil
                    local icon = { x = pick({ 0, 10.5, 100, -20, 333 }), y = pick({ 0, 7.25, 50, 200 }), scale = sc or nil, type = ty or nil, prefix = rnd(3) == 1 and "m:" or nil }
                    both(function() return lua_m.inset(gd, p, icon, cl or nil, mode) end, function() return rs_m.inset(gd, p, icon, cl or nil, mode) end,
                        "inset " .. si .. "/" .. tostring(ty) .. "/" .. tostring(sc) .. "/" .. tostring(mode))
                end
            end
        end
        for _, mode in ipairs(modes) do
            both(function() return lua_m.inset(gd, p, { x = 3, y = 4.5 }, nil, mode or nil) end, function() return rs_m.inset(gd, p, { x = 3, y = 4.5 }, nil, mode or nil) end, "inset noclip")
        end
    end
    both(function() return lua_m.inset(gd, nil, { x = 1, y = 1 }) end, function() return rs_m.inset(gd, nil, { x = 1, y = 1 }) end, "inset nil p")
    both(function() return lua_m.inset(gd, samples[1], nil) end, function() return rs_m.inset(gd, samples[1], nil) end, "inset nil icon")
end)

-- the .gui files that name a portrait
local files = {}
do
    local listed = source.files(gd, "interface", "gui")
    for _, f in ipairs(listed) do
        local fh = io.open(gd .. "/" .. f, "rb")
        if fh then
            local text = fh:read("*a")
            fh:close()
            if text:find("portrait", 1, true) then files[#files + 1] = f end
        end
    end
    table.sort(files)
    out[#out + 1] = "  .gui files naming a portrait: " .. #files .. " of " .. #listed
end

local function unq(s) return type(s) == "string" and (s:gsub('^"(.*)"$', "%1")) or s end
local function nameof(b)
    for _, e in ipairs(b) do
        if e.op and e.key and e.key.text == "name" and e.value.text then return unq(e.value.text) end
    end
end

-- every (window, name path) of a file: the windows (containerWindowType / any named block), the paths
-- down from them of at most 3 names whose last contains "portrait"
local cases = {}
local windows_of = {}
for _, f in ipairs(files) do
    local tree = source.parse(gd, f) or {}
    local wins = {}
    local function walk(b, depth, chain)
        for _, e in ipairs(b) do
            if e.op and e.key and e.value.text == nil then
                local n = nameof(e.value)
                if n then
                    wins[#wins + 1] = n
                    local c2 = {}
                    for i, v in ipairs(chain) do c2[i] = v end
                    c2[#c2 + 1] = n
                    if n:find("portrait", 1, true) and #c2 >= 1 then
                        -- the path from each ancestor window: the names after it
                        for start = 1, #c2 - 1 do
                            local names = {}
                            for i = start + 1, #c2 do names[#names + 1] = c2[i] end
                            if #names <= 3 then cases[#cases + 1] = { f, c2[start], names } end
                        end
                    end
                    walk(e.value, depth + 1, c2)
                else
                    walk(e.value, depth + 1, chain)
                end
            end
        end
    end
    walk(tree, 0, {})
    windows_of[f] = wins
end
-- the callers' own
local callers = {
    { "interface/species_portrait_picker_view.gui", "species_portrait_picker_entry", { "portrait", "portrait" } },
    { "interface/new_game_setup.gui", "species_preview", { "portrait_window", "portrait" } },
    { "interface/new_game_setup.gui", "species_preview", { "species_window", "portrait", "portrait" } },
    { "interface/game_setup/setup.gui", "gamesetup_setupview", { "species_container", "portrait_window", "portrait" } },
    { "interface/select_empire_design.gui", "empire_design_entry", { "portrait_container", "portrait" } },
}
for _, c in ipairs(callers) do cases[#cases + 1] = c end
-- and misses
cases[#cases + 1] = { "interface/new_game_setup.gui", "no_such_window", { "portrait" } }
cases[#cases + 1] = { "interface/no_such_file.gui", "w", { "portrait" } }

local elements = {}
section("element", function()
    for _, c in ipairs(cases) do
        local a = both(function() return lua_m.element(gd, c[1], c[2], c[3]) end, function() return rs_m.element(gd, c[1], c[2], c[3]) end,
            "element " .. c[1] .. "|" .. c[2] .. "|" .. table.concat(c[3], "/"))
        if a then elements[#elements + 1] = a end
    end
    out[#out + 1] = string.format("  element cases: %d, found: %d", #cases, #elements)
end)

local icons = {}
section("icon", function()
    local n = 0
    for _, f in ipairs(files) do
        local seen = {}
        for _, w in ipairs(windows_of[f] or {}) do
            if not seen[w] then
                seen[w] = true
                local a = both(function() return lua_m.icon(gd, f, w) end, function() return rs_m.icon(gd, f, w) end, "icon " .. f .. "|" .. w)
                n = n + 1
                if a then icons[#icons + 1] = { f, w, a } end
            end
        end
    end
    for _, w in ipairs({ "technology_window", "paragon_leader_template", "no_such" }) do
        local a = both(function() return lua_m.icon(gd, "interface/paragon_ui_types.gui", w) end, function() return rs_m.icon(gd, "interface/paragon_ui_types.gui", w) end, "icon paragon " .. w)
        if a then icons[#icons + 1] = { "interface/paragon_ui_types.gui", w, a } end
    end
    out[#out + 1] = string.format("  icon cases: %d, found: %d", n, #icons)
end)

local function fresh_items()
    return { { path = "a/b" }, { path = "a/leader_container/x" }, { path = "" }, { path = "z" } }
end

section("put", function()
    local rects = { { x = 10, y = 20, w = 300, h = 200 }, { x = -5, y = 0, w = 50, h = 50 }, { x = 0, y = 0, w = 0, h = 0 } }
    local cuts = { false, { x = 0, y = 0, w = 100, h = 100 }, { x = 30, y = 40, w = 1000, h = 1000 } }
    local n = 0
    for _, el in ipairs(elements) do
        for _, pr in ipairs(rects) do
            n = n + 1
            local p = samples[(n % #samples) + 1]
            local at = ({ false, 1, 3, 4, 5 })[n % 5 + 1]
            local cut = cuts[n % 3 + 1]
            local prefix = n % 4 == 0 and "pre:" or nil
            local ia, ib = fresh_items(), fresh_items()
            local ra = lua_m.put(gd, ia, p, el, pr, at or nil, prefix, cut or nil)
            local rb = rs_m.put(gd, ib, p, el, pr, at or nil, prefix, cut or nil)
            cmp("put " .. n, { ra, ia }, { rb, ib })
        end
    end
    local ia, ib = fresh_items(), fresh_items()
    cmp("put nil el", { lua_m.put(gd, ia, samples[1], nil, rects[1]), ia }, { rs_m.put(gd, ib, samples[1], nil, rects[1]), ib })
    cmp("put nil p", { lua_m.put(gd, ia, nil, elements[1], rects[1]), ia }, { rs_m.put(gd, ib, nil, elements[1], rects[1]), ib })
    cmp("put nil rect", { lua_m.put(gd, ia, samples[1], elements[1], nil), ia }, { rs_m.put(gd, ib, samples[1], elements[1], nil), ib })
end)

section("card", function()
    local leaders = {
        { portrait = group_keys[1], id = 3, gender = "female", class = "commander" },
        { portrait = group_keys[#group_keys], id = 8, gender = "male", class = "ruler", ruler = true },
        { portrait = portrait_keys[1], id = 1 },
        { portrait = "no_such_portrait", id = 1 },
    }
    local n = 0
    for _, ic in ipairs(icons) do
        local f, w, i = ic[1], ic[2], ic[3]
        for li, leader in ipairs(leaders) do
            for variant = 1, 3 do
                n = n + 1
                local rects = {}
                if variant ~= 3 then rects["root/" .. w .. "/" .. i.clip] = { x = 12, y = 30, w = 200, h = 160 } end
                if variant == 1 then rects["root/" .. w] = { x = 0, y = 0, w = 220, h = 300 } end
                rects["root/other"] = { x = 1, y = 2, w = 3, h = 4 }
                local function items()
                    return { { path = "pre" }, { path = "root/" .. w .. "/" .. i.clip .. "/bg" }, { path = "root/" .. w .. "/leader_container/x" },
                        { path = "root/" .. w .. "/" .. i.clip .. "/back" }, { path = "tail" } }
                end
                local ia, ib = items(), items()
                local n0 = variant == 2 and 0 or 1
                local ra = lua_m.card(gd, ia, n0, rects, f, w, leader)
                local rb = rs_m.card(gd, ib, n0, rects, f, w, leader)
                cmp("card " .. f .. "|" .. w .. "/" .. li .. "/" .. variant, { ra, ia }, { rb, ib })
            end
        end
    end
    out[#out + 1] = string.format("  card cases: %d", n)
end)

out[#out + 1] = string.format("portraits: %d results; Lua %.3f s, Rust %.3f s", nres, t_lua, t_rs)
return { total = total, shown = shown, lines = out }
"#;

#[test]
fn portraits() {
    let e = env();
    let lua_m = e.orig("portraits");
    let rs_m = e.rust("portraits");
    let f: Function = e.lua.load(PORTRAITS_ORACLE).set_name("=portraits oracle").into_function().unwrap();
    let r: Table = f.call((lua_m, rs_m, e.gd.as_str())).unwrap();
    for l in r.get::<Table>("lines").unwrap().sequence_values::<String>() {
        println!("{}", l.unwrap());
    }
    let total: i64 = r.get("total").unwrap();
    for s in r.get::<Table>("shown").unwrap().sequence_values::<String>() {
        println!("    {}", s.unwrap());
    }
    assert_eq!(total, 0, "differences (the first ones above)");
}

// texture_set -----------------------------------------------------------------------------------

/// `gui()` over the real sprites; `world()` over a stand-in world (the simulation's `engine.world`
/// and `render.system` are Lua that stays): every planet class with its variants, every portrait
/// group and portrait as a species', some ship designs' models; the lines compared as sets.
const TEXTURE_SET_ORACLE: &str = r#"
local lua_m, rs_m, lua_portraits, rs_gfx_load, rs_models_load, gd = ...
local source = require("stellar.script.source")
local out = {}

local function lines(s)
    local t = {}
    for l in (s .. "\n"):gmatch("([^\n]*)\n") do if l ~= "" then t[#t + 1] = l end end
    table.sort(t)
    return t
end
local total = 0
local function same(name, a, b)
    local la, lb = lines(a), lines(b)
    local sa, sb = {}, {}
    for _, l in ipairs(la) do sa[l] = true end
    for _, l in ipairs(lb) do sb[l] = true end
    local diffs = 0
    for _, l in ipairs(la) do if not sb[l] then diffs = diffs + 1; if diffs < 10 then out[#out + 1] = "  only Lua: " .. l end end end
    for _, l in ipairs(lb) do if not sa[l] then diffs = diffs + 1; if diffs < 10 then out[#out + 1] = "  only Rust: " .. l end end end
    if #la ~= #lb then diffs = diffs + 1; out[#out + 1] = "  line counts " .. #la .. " against " .. #lb end
    total = total + diffs
    out[#out + 1] = string.format("%s: %d lines compared, %d differences", name, #la, diffs)
end

-- gui: RENDER_GFX with the sprites the Lua db has, one added at run time, one without a texture
RENDER_GFX = rs_gfx_load(gd)
RENDER_GFX.sprites["x_added"] = { texture = "gfx/added.dds", frames = 1 }
RENDER_GFX.sprites["x_none"] = { frames = 1 }
RENDER_GFX.sprites["x_empty"] = { texture = "" }
local c = os.clock(); local ga = lua_m.gui(); local t_lua = os.clock() - c
c = os.clock(); local gb = rs_m.gui(); local t_rs = os.clock() - c
-- (the text itself: both sort)
if ga ~= gb then total = total + 1; out[#out + 1] = "gui text differs" end
same("gui", ga, gb)
out[#out + 1] = string.format("gui: Lua %.4f s, Rust %.4f s", t_lua, t_rs)

-- the stand-in world
local portraits = lua_portraits.db(gd)
local keys = {}
for k in pairs(portraits.groups) do keys[#keys + 1] = k end
for k in pairs(portraits.portraits) do keys[#keys + 1] = k end
table.sort(keys)
keys[#keys + 1] = "no_such_portrait"
local classes = source.definitions(gd, "common/planet_classes")
local class_names = {}
for k in pairs(classes) do class_names[#class_names + 1] = k end
table.sort(class_names)
RENDER_MODELS = rs_models_load(gd)
local planets, species = {}, {}
for i, k in ipairs(class_names) do
    for v = 0, 3 do planets[#planets + 1] = { planet_class = (i % 2 == 0) and ('"' .. k .. '"') or k, entity = v } end
end
planets[#planets + 1] = { planet_class = "no_such_class", entity = 1 }
planets[#planets + 1] = { entity = 1 }
for i, k in ipairs(keys) do species[#species + 1] = { portrait = (i % 3 == 0) and ('"' .. k .. '"') or k } end
species[#species + 1] = {}
species[#species + 1] = { portrait = '""' }
local ents = {}
for e in pairs(RENDER_MODELS.entities) do ents[#ents + 1] = e end
table.sort(ents)
local designs = {
    { entity = ents[1], sections = { { entity = ents[2], turrets = { { frame = ents[3] }, { entity = "" } } } }, depth = { a = { b = { c = { d = { e = { f = { entity = ents[4] } } } } } } } },
    { frame = ents[5], entity = 7 },
}
local objects = { country = { [1] = { graphical_culture = '"mammalian_01"' } }, planet = planets, species = species }
package.loaded["engine.world"] = {
    all = function(kind)
        if kind == "ship_design" then return { "1", 2, 3 } end
        local n = #objects[kind]
        local t = {}
        for i = 1, n do t[i] = tostring(i) end
        return t
    end,
    object = function(kind, id) return objects[kind][tonumber(id)] end,
    field = function(o, k) return o[k] end,
}
package.loaded["render.system"] = {
    design_model = function(_, id)
        if id == 3 then error("no such design") end
        return designs[id]
    end,
}
package.loaded["render.portraits"] = lua_portraits
c = os.clock(); local wa = lua_m.world(gd, 1); t_lua = os.clock() - c
c = os.clock(); local wb = rs_m.world(gd, 1); t_rs = os.clock() - c
same("world", wa, wb)
local wa2, wb2 = lua_m.world(gd, nil), rs_m.world(gd, nil)
same("world (no player)", wa2, wb2)
out[#out + 1] = string.format("world: %d planets, %d species; Lua %.3f s, Rust %.3f s", #planets, #species, t_lua, t_rs)
return { total = total, lines = out }
"#;

#[test]
fn texture_set() {
    let e = env();
    let lua_m = e.orig("texture_set");
    let rs_m = e.rust("texture_set");
    let lua_portraits = e.orig("portraits");
    let gfx_load: Function = e.rust("gfx").get("load").unwrap();
    let models_load: Function = e.rust("models").get("load").unwrap();
    let f: Function = e.lua.load(TEXTURE_SET_ORACLE).set_name("=texture_set oracle").into_function().unwrap();
    let r: Table = f.call((lua_m, rs_m, lua_portraits, gfx_load, models_load, e.gd.as_str())).unwrap();
    for l in r.get::<Table>("lines").unwrap().sequence_values::<String>() {
        println!("{}", l.unwrap());
    }
    let total: i64 = r.get("total").unwrap();
    assert_eq!(total, 0, "differences (above)");
}

// cold loads ------------------------------------------------------------------------------------

/// One side's loads in a fresh process (`COLD=lua` or `COLD=rust`; run the test once per side):
/// gfx, models, particles and the portrait database, each timed, the game's files read for the
/// first time by this process.
#[test]
fn cold() {
    let Ok(side) = std::env::var("COLD") else { return };
    let e = env();
    let gd = e.gd.clone();
    let mut total = 0.0;
    let mut parts = Vec::new();
    for name in ["gfx", "models", "particles", "portraits"] {
        let m = if side == "lua" { e.orig(name) } else { e.rust(name) };
        let (_, t) = timed(|| match name {
            "portraits" => {
                m.get::<Function>("db").unwrap().call::<Table>(gd.as_str()).unwrap();
            }
            _ => {
                m.get::<Function>("load").unwrap().call::<Table>(gd.as_str()).unwrap();
            }
        });
        total += t;
        parts.push(format!("{name} {t:.3}"));
    }
    println!("cold {side}: {total:.3} s ({})", parts.join(", "));
}

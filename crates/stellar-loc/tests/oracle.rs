//! The oracle: the Lua modules this crate replaces (`sim/lua/engine/localisation.lua`,
//! `sim/render/lua/render/loctext.lua`, `sim/render/lua/render/names.lua`), run in LuaJIT next
//! to the crate on the game's English localisation and a save's names, every result compared.
//!
//!   crates\stellar-loc\cargo_msvc.cmd test --release --test oracle -- --nocapture
//!
//! Needs the game (`STELLARIS_DIR`, else the Steam folders below) and, for the names, a save
//! (`STELLARIS_SAVE`, else the newest under Documents) and the Lua pdxscript library
//! (`PDXSCRIPT_LUA_DIR`, else `lib/stellar-lua-pdxscript` of this checkout or of the main one).
//! A test whose inputs are missing says so and passes.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::time::Instant;

use mlua::{Lua, Table};
use stellar_loc::{loctext, names, spans, Localisation, NameBlock, NameVar, Span, Value};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().expect("the repository")
}

fn slashes(p: &Path) -> String {
    p.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/")
}

fn game_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::var("STELLARIS_DIR").ok(),
        Some(r"H:\SteamLibrary\steamapps\common\Stellaris".into()),
        Some(r"C:\Program Files (x86)\Steam\steamapps\common\Stellaris".into()),
    ];
    candidates.into_iter().flatten().map(PathBuf::from).find(|d| d.join("localisation/english").is_dir())
}

/// The Lua pdxscript library's folder: this checkout's submodule, else the main checkout's.
fn pdxscript_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("PDXSCRIPT_LUA_DIR") {
        return Some(PathBuf::from(d));
    }
    let here = repo().join("lib/stellar-lua-pdxscript");
    if here.join("pdxscript.lua").is_file() {
        return Some(here);
    }
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(repo())
        .output()
        .ok()?;
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let main = common.parent()?.join("lib/stellar-lua-pdxscript");
    main.join("pdxscript.lua").is_file().then_some(main)
}

fn newest_save() -> Option<PathBuf> {
    if let Ok(s) = std::env::var("STELLARIS_SAVE") {
        return Some(PathBuf::from(s));
    }
    let root = PathBuf::from(std::env::var("USERPROFILE").ok()?).join("Documents/Paradox Interactive/Stellaris/save games");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for dir in std::fs::read_dir(root).ok()?.flatten() {
        for f in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            let p = f.path();
            if p.extension().is_some_and(|e| e == "sav") {
                let t = f.metadata().and_then(|m| m.modified()).ok()?;
                if best.as_ref().is_none_or(|(bt, _)| t > *bt) {
                    best = Some((t, p));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// A LuaJIT state with the modules' folders on its path (and not `lua/`, so localisation.lua
/// reads the game folder itself, as `Localisation::load_dir` does).
fn lua_state(extra: Option<&Path>) -> Lua {
    let lua = Lua::new();
    let r = slashes(&repo());
    let mut path = format!("{r}/sim/lua/?.lua;{r}/sim/render/lua/?.lua");
    if let Some(e) = extra {
        path.push_str(&format!(";{}/?.lua", slashes(e)));
    }
    lua.load(format!("package.path = [[{path}]]")).exec().expect("package.path");
    lua
}

fn bytes(s: &mlua::String) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// The spans as one line, the same on both sides: T<colour>text and I<colour>icon, separated.
fn spans_key(parts: &[Span]) -> String {
    let c = |c: &Option<u8>| c.map(|c| lossy(&[c])).unwrap_or_else(|| "-".into());
    parts
        .iter()
        .map(|s| match s {
            Span::Text { text, colour } => format!("T{}{}", c(colour), text),
            Span::Icon { icon, colour } => format!("I{}{}", c(colour), icon),
        })
        .collect::<Vec<_>>()
        .join("\u{1}")
}

const LUA_SPANS: &str = r#"
return function(loc, text)
    local out = {}
    for _, s in ipairs(loc.spans(text)) do
        local c = s.colour or "-"
        out[#out + 1] = s.icon and ("I" .. c .. s.icon) or ("T" .. c .. s.text)
    end
    return table.concat(out, "\1")
end
"#;

struct Mismatches {
    what: &'static str,
    n: usize,
    checked: usize,
}

impl Mismatches {
    fn new(what: &'static str) -> Self {
        Mismatches { what, n: 0, checked: 0 }
    }

    fn check(&mut self, item: &str, lua: &str, rust: &str) {
        self.checked += 1;
        if lua != rust {
            self.n += 1;
            if self.n <= 10 {
                println!("MISMATCH {} {item}:\n  lua  {lua:?}\n  rust {rust:?}", self.what);
            }
        }
    }

    fn report(&self) {
        println!("{}: {} checked, {} differ", self.what, self.checked, self.n);
    }
}

/// Both sides loaded from the game: (the Lua state with engine.localisation loaded, the crate's).
fn load_both(game: &Path, extra: Option<&Path>) -> (Lua, Localisation, f64, f64) {
    let lua = lua_state(extra);
    let t0 = Instant::now();
    let lua_keys: usize = lua
        .load(format!("return require('engine.localisation').load([[{}]], 'english')", slashes(game)))
        .eval()
        .expect("lua load");
    let lua_s = t0.elapsed().as_secs_f64();
    let mut loc = Localisation::new();
    let t0 = Instant::now();
    let keys = loc.load_dir(game, "english");
    let rust_s = t0.elapsed().as_secs_f64();
    let lua_files: usize = lua.load("return require('engine.localisation').files").eval().unwrap();
    println!("load: lua {lua_keys} keys from {lua_files} files in {lua_s:.3} s, rust {keys} keys from {} files in {rust_s:.3} s", loc.files);
    assert_eq!(lua_keys, keys, "the number of keys");
    assert_eq!(lua_files, loc.files, "the number of files");
    (lua, loc, lua_s, rust_s)
}

#[test]
fn localisation_matches_lua() {
    let Some(game) = game_dir() else {
        println!("SKIPPED: no game folder (set STELLARIS_DIR)");
        return;
    };
    let (lua, mut loc, _, _) = load_both(&game, None);
    let l: Table = lua.load("return require('engine.localisation')").eval().unwrap();
    let lua_spans: mlua::Function = lua.load(LUA_SPANS).eval().unwrap();
    let texts: Table = l.get("texts").unwrap();
    let mut lua_keys = BTreeSet::new();
    for pair in texts.pairs::<mlua::String, mlua::String>() {
        let (k, _) = pair.unwrap();
        lua_keys.insert(lossy(&bytes(&k)));
    }
    let rust_keys: BTreeSet<String> = loc.keys().map(str::to_string).collect();
    assert_eq!(lua_keys, rust_keys, "the same keys");

    let get: mlua::Function = l.get("get").unwrap();
    let plain: mlua::Function = l.get("plain").unwrap();
    let mut raw_m = Mismatches::new("raw");
    let mut get_m = Mismatches::new("get");
    let mut spans_m = Mismatches::new("spans");
    let mut plain_m = Mismatches::new("plain");
    let compare = |loc: &Localisation, keys: &mut dyn Iterator<Item = &String>, get_m: &mut Mismatches, spans_m: &mut Mismatches, plain_m: &mut Mismatches, raw_m: Option<&mut Mismatches>| {
        let mut raw_m = raw_m;
        for k in keys {
            if let Some(m) = raw_m.as_deref_mut() {
                let lua_raw: mlua::String = texts.get(k.as_str()).unwrap();
                m.check(k, &lossy(&bytes(&lua_raw)), &lossy(loc.raw_bytes(k).unwrap()));
            }
            let (lua_text, lua_found): (mlua::String, bool) = get.call(k.as_str()).unwrap();
            let (text, found) = loc.get(k);
            get_m.check(k, &format!("{lua_found} {}", lossy(&bytes(&lua_text))), &format!("{found} {text}"));
            let lua_s: String = lua_spans.call((l.clone(), lua_text.clone())).unwrap();
            spans_m.check(k, &lua_s, &spans_key(&spans(&text)));
            let lua_p: mlua::String = plain.call(lua_text).unwrap();
            plain_m.check(k, &lossy(&bytes(&lua_p)), &loc.plain(&text));
        }
    };
    compare(&loc, &mut rust_keys.iter(), &mut get_m, &mut spans_m, &mut plain_m, Some(&mut raw_m));
    for m in [&raw_m, &get_m, &spans_m, &plain_m] {
        m.report();
    }

    // the scripted localisations: every [Name] of the texts given a default key on both sides
    let all: Vec<&String> = rust_keys.iter().collect();
    let mut names = BTreeSet::new();
    for k in &rust_keys {
        let t = loc.raw_bytes(k).unwrap();
        let mut i = 0;
        while let Some(p) = t[i..].iter().position(|&b| b == b'[') {
            let s = i + p + 1;
            let e = t[s..].iter().position(|&b| !(b.is_ascii_alphanumeric() || b == b'_')).map(|q| s + q);
            if let Some(e) = e {
                if e > s && t[e] == b']' {
                    names.insert(lossy(&t[s..e]));
                }
            }
            i = s;
        }
    }
    let defaults: Table = l.get("scripted_default").unwrap();
    for (i, name) in names.iter().enumerate() {
        let key = all[(i * 7919) % all.len()].clone();
        defaults.set(name.as_str(), key.as_str()).unwrap();
        loc.scripted_default.insert(name.clone(), key);
    }
    let with_brackets: Vec<&String> = rust_keys.iter().filter(|k| loc.raw_bytes(k).unwrap().contains(&b'[')).collect();
    let mut sget = Mismatches::new("get with scripted defaults");
    let mut sspans = Mismatches::new("spans with scripted defaults");
    let mut splain = Mismatches::new("plain with scripted defaults");
    compare(&loc, &mut with_brackets.into_iter(), &mut sget, &mut sspans, &mut splain, None);
    println!("({} scripted names)", names.len());
    for m in [&sget, &sspans, &splain] {
        m.report();
    }
    let total = raw_m.n + get_m.n + spans_m.n + plain_m.n + sget.n + sspans.n + splain.n;
    assert_eq!(total, 0, "differences from the Lua");
}

#[test]
fn loctext_matches_lua() {
    let Some(game) = game_dir() else {
        println!("SKIPPED: no game folder (set STELLARIS_DIR)");
        return;
    };
    let (lua, loc, _, _) = load_both(&game, None);
    let text: Table = lua.load("return require('render.loctext')").eval().unwrap();
    let l: Table = lua.load("return require('engine.localisation')").eval().unwrap();
    let number: mlua::Function = text.get("number").unwrap();
    let format: mlua::Function = text.get("format").unwrap();

    let mut m = Mismatches::new("loctext.number");
    let values = [
        0.0, -0.0, 1.0, -1.0, 0.5, 1.25, 1.005, 2.675, 12.345, 999.95, 1000.0, 1999.0, 123456.789, 1e6, -2.5e6, 1e20,
        1.0 / 3.0, 0.125, 0.375, 0.001, -0.004, 0.005, 7.5, 1e15, 4503599627370497.0, 0.3, -12.5, 1234567.0,
    ];
    let specs = ["", "Y", "%", "1", "2", "0", "*", "+", "+%", "Y1", "*1", "+*", "R2%", "=", "G+0", "%*", "3", "Y+%2", "B"];
    for v in values {
        for s in specs {
            let lua_r: mlua::String = number.call((v, s)).unwrap();
            m.check(&format!("{v} {s:?}"), &lossy(&bytes(&lua_r)), &loctext::number(&Value::Number(v), s));
        }
    }
    for s in specs {
        let lua_r: mlua::String = number.call(("abc", s)).unwrap();
        m.check(&format!("'abc' {s:?}"), &lossy(&bytes(&lua_r)), &loctext::number(&Value::Text("abc".into()), s));
        let lua_r: mlua::String = number.call((true, s)).unwrap();
        m.check(&format!("true {s:?}"), &lossy(&bytes(&lua_r)), &loctext::number(&Value::Bool(true), s));
    }
    m.report();

    let mut vars = HashMap::new();
    vars.insert("VALUE".to_string(), Value::Number(0.3));
    vars.insert("AMOUNT".to_string(), Value::Number(-12.5));
    vars.insert("NAME".to_string(), Value::Text("Name".into()));
    vars.insert("COUNT".to_string(), Value::Number(1234567.0));
    vars.insert("X".to_string(), Value::Bool(true));
    vars.insert("NUM".to_string(), Value::Number(7.0));
    vars.insert("PERCENT".to_string(), Value::Number(0.125));
    let lua_vars = lua.create_table().unwrap();
    for (k, v) in &vars {
        match v {
            Value::Number(n) => lua_vars.set(k.as_str(), *n).unwrap(),
            Value::Text(t) => lua_vars.set(k.as_str(), t.as_str()).unwrap(),
            Value::Bool(b) => lua_vars.set(k.as_str(), *b).unwrap(),
        }
    }
    let mut f = Mismatches::new("loctext.format");
    let mut keys: Vec<&str> = loc.keys().collect();
    keys.sort();
    for k in keys {
        let lua_r: mlua::String = format.call((l.clone(), k, lua_vars.clone())).unwrap();
        f.check(k, &lossy(&bytes(&lua_r)), &loctext::format(Some(&loc), k, &vars));
    }
    f.report();
    assert_eq!(m.n + f.n, 0, "differences from the Lua");
}

/// Every `name = { key = ... }` block of a save as the renderer builds it (galaxy.name_block over
/// the pdxscript tree), as Lua tables.
const LUA_NAMES: &str = r#"
local pdxscript = require("pdxscript")
return function(text)
    local tree = assert(pdxscript.parse(text, "gamestate"))
    local function field(b, k)
        for _, e in ipairs(b) do
            if e.op and e.key.text == k then
                local v = e.value
                if v.text then return tonumber(v.text) or v.text end
                return v
            end
        end
    end
    local function blocks(b)
        local out = {}
        if type(b) == "table" then
            for _, e in ipairs(b) do
                if not e.text and not e.op then out[#out + 1] = e end
            end
        end
        return out
    end
    local function name_block(block, depth)
        depth = depth or 0
        if type(block) ~= "table" or depth > 8 then return nil end
        local out = {
            key = tostring(field(block, "key") or ""):gsub('"', ""),
            literal = field(block, "literal") == "yes",
            vars = {},
        }
        for _, v in ipairs(blocks(field(block, "variables"))) do
            local value = name_block(field(v, "value"), depth + 1)
            if value then
                out.vars[#out.vars + 1] = { key = tostring(field(v, "key") or ""):gsub('"', ""), value = value }
            end
        end
        return out
    end
    local found = {}
    local function walk(b)
        for _, e in ipairs(b) do
            local v = e.op and e.value or (not e.text and e or nil)
            if v and not v.text then
                if e.op and e.key.text == "name" and field(v, "key") ~= nil then
                    found[#found + 1] = name_block(v)
                end
                walk(v)
            end
        end
    end
    walk(tree)
    return found
end
"#;

fn to_block(t: &Table) -> NameBlock {
    let vars: Table = t.get("vars").unwrap();
    NameBlock {
        key: lossy(&bytes(&t.get::<mlua::String>("key").unwrap())),
        literal: t.get("literal").unwrap(),
        vars: vars
            .sequence_values::<Table>()
            .map(|v| {
                let v = v.unwrap();
                NameVar { key: lossy(&bytes(&v.get::<mlua::String>("key").unwrap())), value: to_block(&v.get("value").unwrap()) }
            })
            .collect(),
    }
}

#[test]
fn names_match_lua() {
    let (Some(game), Some(pdx), Some(save)) = (game_dir(), pdxscript_dir(), newest_save()) else {
        println!("SKIPPED: needs the game, the Lua pdxscript library and a save");
        return;
    };
    let (lua, loc, _, _) = load_both(&game, Some(&pdx));
    let file = std::fs::File::open(&save).expect("the save");
    let mut zip = zip::ZipArchive::new(file).expect("a zip");
    let mut gamestate = Vec::new();
    std::io::Read::read_to_end(&mut zip.by_name("gamestate").expect("gamestate"), &mut gamestate).unwrap();
    println!("save {} ({} MB)", save.display(), gamestate.len() / 1_000_000);
    let extract: mlua::Function = lua.load(LUA_NAMES).eval().unwrap();
    let t0 = Instant::now();
    let found: Table = extract.call(lua.create_string(&gamestate).unwrap()).unwrap();
    println!("{} name blocks in {:.1} s", found.raw_len(), t0.elapsed().as_secs_f64());
    let names_mod: Table = lua.load("return require('render.names')").eval().unwrap();
    let format: mlua::Function = names_mod.get("format").unwrap();
    let l: Table = lua.load("return require('engine.localisation')").eval().unwrap();
    let mut m = Mismatches::new("names.format");
    let mut synthetic = Mismatches::new("names.format, synthetic");
    let mut kinds: HashMap<String, usize> = HashMap::new();
    for b in found.sequence_values::<Table>() {
        let b = b.unwrap();
        let block = to_block(&b);
        *kinds.entry(if block.key.starts_with('%') { block.key.clone() } else { "(key)".into() }).or_default() += 1;
        let lua_r: mlua::String = format.call((l.clone(), b)).unwrap();
        m.check(&format!("{block:?}"), &lossy(&bytes(&lua_r)), &names::format(Some(&loc), &block));
    }
    // made-up blocks for the engine's forms the save may not have
    let lit = NameBlock::literal;
    let blocks = vec![
        NameBlock::key("%SEQ%").var("fmt", NameBlock::key("$ORD$ Fleet")).var("num", NameBlock::key("11")),
        NameBlock::key("%SEQ%").var("fmt", NameBlock::key("$ORD$ $NUM$")).var("num", NameBlock::key("103")),
        NameBlock::key("%SEQ%").var("fmt", NameBlock::key("x")).var("num", NameBlock::key("abc")),
        NameBlock::key("%ACRONYM%").var("base", lit("Ab")),
        NameBlock::key("%ACRONYM%").var("base", lit("Uthabulan Order of Stars")),
        NameBlock::key("%ADJECTIVE%").var("adjective", lit("Mandasura")).var("1", lit("Order")),
        NameBlock::key("%ADJECTIVE%").var("adjective", lit("Human")),
        NameBlock::key("%ADJECTIVE%").var("1", lit("Noun")),
        NameBlock::key("%LEADER_3%").var("1", lit("A")).var("3", lit("C")),
        NameBlock::key("%ADJ%").var("1", lit("Sacred Order")),
        NameBlock::key("%OTHER%").var("x", lit("first")).var("base", lit("base")),
        NameBlock::key("Plain word").var("1", lit("Order")),
        NameBlock::key("STARBASE").var("PLANET", lit("Ithni")),
        NameBlock::key("$A$ [B] $A$").var("A", lit("a")).var("B", lit("b")).var("A", lit("c")),
        NameBlock::key("%%"),
        NameBlock::key("%X%"),
    ];
    for block in blocks {
        let t = lua.create_table().unwrap();
        fn fill(lua: &Lua, t: &Table, b: &NameBlock) {
            t.set("key", b.key.as_str()).unwrap();
            t.set("literal", b.literal).unwrap();
            let vars = lua.create_table().unwrap();
            for (i, v) in b.vars.iter().enumerate() {
                let e = lua.create_table().unwrap();
                e.set("key", v.key.as_str()).unwrap();
                let val = lua.create_table().unwrap();
                fill(lua, &val, &v.value);
                e.set("value", val).unwrap();
                vars.set(i + 1, e).unwrap();
            }
            t.set("vars", vars).unwrap();
        }
        fill(&lua, &t, &block);
        let lua_r: mlua::String = format.call((l.clone(), t)).unwrap();
        synthetic.check(&format!("{block:?}"), &lossy(&bytes(&lua_r)), &names::format(Some(&loc), &block));
    }
    let mut kinds: Vec<_> = kinds.into_iter().collect();
    kinds.sort();
    println!("kinds: {kinds:?}");
    m.report();
    synthetic.report();
    assert_eq!(m.n + synthetic.n, 0, "differences from the Lua");
}

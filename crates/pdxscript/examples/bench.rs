//! Timings of this crate against the Lua library, in one process.
//!
//!   cargo run --release --example bench -- <game folder> [a save.sav]
//!
//! The Lua library's folder: `PDXSCRIPT_LUA`, else `../../lib/stellar-lua-pdxscript`.
//! Reading the files is not timed. Both sides keep every tree until the writes are done.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use mlua::{Function, Lua, Table};
use pdxscript::{Block, Document, Entry, Value};

const LUA: &str = r#"
local pdxscript = require("pdxscript")
local M = {}
local texts, trees = {}, {}
function M.reset() texts, trees = {}, {} collectgarbage("collect") collectgarbage("collect") end
function M.add(name, text) texts[#texts + 1] = { name, text } end
function M.parse()
    trees = {}
    local errors = 0
    for i, t in ipairs(texts) do
        local tree = pdxscript.parse(t[2], t[1])
        if tree then trees[#trees + 1] = tree else errors = errors + 1 end
    end
    return errors
end
function M.write()
    local n = 0
    for _, tree in ipairs(trees) do n = n + #pdxscript.write(tree) end
    return n
end
local function walk(block)
    local n = 0
    for i = 1, #block do
        local e = block[i]
        if e.op then
            n = n + 1
            if not e.value.text then n = n + walk(e.value) end
        elseif e.text then
            n = n + 1
        else
            n = n + 1 + walk(e)
        end
    end
    return n
end
function M.walk()
    local n = 0
    for _, tree in ipairs(trees) do n = n + walk(tree) end
    return n
end
-- what the trees hold, in bytes
function M.memory()
    collectgarbage("collect") collectgarbage("collect")
    local with = collectgarbage("count")
    trees = {}
    collectgarbage("collect") collectgarbage("collect")
    return (with - collectgarbage("count")) * 1024
end
return M
"#;

fn walk(block: Block<'_>) -> usize {
    let mut n = 0;
    for e in block {
        n += 1;
        match e {
            Entry::Statement(s) => {
                if let Value::Block(b) = s.value {
                    n += walk(b);
                }
            }
            Entry::Block(b) => n += walk(b),
            Entry::Condition(c) => n += walk(c.body),
            Entry::Token(_) => {}
        }
    }
    n
}

fn best<T>(runs: usize, mut f: impl FnMut() -> T) -> (f64, T) {
    let mut time = f64::MAX;
    let mut out = None;
    for _ in 0..runs {
        // free the last run's result before the clock starts
        drop(out.take());
        let started = Instant::now();
        let r = f();
        time = time.min(started.elapsed().as_secs_f64());
        out = Some(r);
    }
    (time, out.expect("at least one run"))
}

struct Lib {
    module: Table,
    _lua: Lua,
}

impl Lib {
    fn call<R: mlua::FromLuaMulti>(&self, name: &str) -> R {
        self.module.get::<Function>(name).unwrap().call(()).unwrap()
    }
}

fn run(lib: &Lib, title: &str, texts: &[(String, Vec<u8>)], runs: usize) {
    let bytes: usize = texts.iter().map(|t| t.1.len()).sum();
    println!("\n{title}: {} texts, {:.1} MB (best of {runs})", texts.len(), bytes as f64 / 1e6);

    let (parse, docs) = best(runs, || {
        texts
            .iter()
            .filter_map(|(name, text)| pdxscript::parse(&text[..], name).ok())
            .collect::<Vec<Document>>()
    });
    let (write, written) = best(runs, || docs.iter().map(|d| d.write().len()).sum::<usize>());
    let (walked, entries) = best(runs, || docs.iter().map(|d| walk(d.root())).sum::<usize>());
    let held: usize = docs
        .iter()
        .zip(texts)
        .map(|(d, t)| t.1.len() + d.counts().0 * 28 + d.counts().1 * 20)
        .sum();
    let errors = texts.len() - docs.len();
    drop(docs);

    lib.call::<()>("reset");
    let add: Function = lib.module.get("add").unwrap();
    for (name, text) in texts {
        add.call::<()>((name.as_str(), lib._lua.create_string(text).unwrap())).unwrap();
    }
    let (lua_parse, lua_errors) = best(runs, || lib.call::<usize>("parse"));
    let (lua_write, lua_written) = best(runs, || lib.call::<usize>("write"));
    let (lua_walk, lua_entries) = best(runs, || lib.call::<usize>("walk"));
    let lua_held: f64 = lib.call("memory");
    lib.call::<()>("reset");

    assert_eq!((errors, written, entries), (lua_errors, lua_written, lua_entries));
    println!("  {errors} parse errors, {entries} entries, {:.1} MB written", written as f64 / 1e6);
    println!("             Lua      Rust   Lua/Rust");
    for (what, a, b) in [("parse", lua_parse, parse), ("write", lua_write, write), ("walk", lua_walk, walked)] {
        println!("  {what:6} {a:8.3} s {b:7.3} s {:8.1}x", a / b);
    }
    println!(
        "  memory {:6.0} MB {:6.0} MB {:8.1}x   (the trees; Rust's holds its text)",
        lua_held / 1e6,
        held as f64 / 1e6,
        lua_held / held as f64
    );
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        if path.is_dir() {
            files_under(&path, out);
        } else if path
            .extension()
            .is_some_and(|x| ["txt", "gui", "gfx", "asset"].iter().any(|y| x.eq_ignore_ascii_case(y)))
        {
            out.push(path);
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let game = PathBuf::from(args.next().expect("the game folder"));
    let save = args.next();
    let dir = std::env::var_os("PDXSCRIPT_LUA").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../lib/stellar-lua-pdxscript")
    });
    let lua = Lua::new();
    let dir = dir.to_string_lossy().replace('\\', "/");
    lua.load(format!("package.path = [[{dir}/?.lua;]] .. package.path")).exec().unwrap();
    let module: Table = lua.load(LUA).eval().unwrap();
    let lib = Lib { module, _lua: lua };

    let mut texts = Vec::new();
    for folder in ["common", "events", "map", "prescripted_countries", "flags", "interface", "gfx"] {
        let mut files = Vec::new();
        files_under(&game.join(folder), &mut files);
        files.sort();
        for path in files {
            let name = path.strip_prefix(&game).unwrap().to_string_lossy().replace('\\', "/");
            texts.push((name, std::fs::read(&path).unwrap()));
        }
    }
    for (name, text) in &texts {
        if let Err(e) = pdxscript::parse(&text[..], name) {
            println!("not parsed (nor by the Lua): {e}");
        }
    }
    run(&lib, "the game's script folders", &texts, 3);
    drop(texts);

    if let Some(save) = save {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&save).unwrap()).unwrap();
        let mut gamestate = Vec::new();
        zip.by_name("gamestate").unwrap().read_to_end(&mut gamestate).unwrap();
        run(&lib, "a save's gamestate", &[("gamestate".to_string(), gamestate)], 3);
    }
}

//! Timings: source.lua in LuaJIT (with the simulation's VFS) against this crate, on the same work.
//!
//!   cargo_msvc.cmd run --release --example bench -- <game folder> [documents folder]
//!
//! Each side starts cold (the VFS's caches and every parse cache emptied; the files are in the OS
//! cache after a first pass) and does: list every folder, parse every script file, `definitions` of
//! every `common/` folder, expand every file of `common/` and `events/`, instantiate every scripted
//! trigger, effect and value twice (no arguments, every parameter given).

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

use mlua::{Function, Lua, Table, Value as Lv};
use stellar_script_source as src;
use src::{Context, FileSystem};

const LUA: &str = r#"
local source = require("stellar.script.source")
local B = {}
local fs, defs = nil, {}
function B.open(game, docs)
    if docs then fs = source.game_filesystem(game, docs) else fs = source.filesystem(game) end
end
function B.list(folders)
    local n = 0
    for _, dir in ipairs(folders) do
        n = n + #source.files(fs, dir) + #source.files(fs, dir, "txt")
    end
    return n
end
function B.parse(files)
    local n = 0
    for _, f in ipairs(files) do
        if source.parse(fs, f) then n = n + 1 end
    end
    return n
end
function B.defs(folders)
    local n = 0
    for _, dir in ipairs(folders) do
        local d = source.definitions(fs, dir)
        defs[dir] = d
        for _ in pairs(d) do n = n + 1 end
    end
    return n
end
function B.expand(files)
    local n = 0
    for _, f in ipairs(files) do
        local tree = source.parse(fs, f)
        if tree and source.expand(fs, tree, {}, 0, "file: " .. f) ~= tree then n = n + 1 end
    end
    return n
end
-- items: { dir, name, "A", "B", ... } the parameters of each
function B.instantiate(items)
    local n = 0
    for _, item in ipairs(items) do
        local def = defs[item[1]][item[2]]
        for pass = 1, 2 do
            local args = {}
            if pass == 2 then
                for i = 3, #item do args[#args + 1] = { item[i], "yes" } end
            end
            if source.instantiate(fs, def, args, nil, "file: x") then n = n + 1 end
        end
    end
    return n
end
return B
"#;

fn time<T>(what: &str, f: impl FnOnce() -> T) -> (f64, T) {
    let start = Instant::now();
    let r = f();
    let s = start.elapsed().as_secs_f64();
    println!("    {what:<12} {s:8.3} s");
    (s, r)
}

fn parameters(t: &src::Template) -> BTreeSet<Vec<u8>> {
    let mut names: BTreeSet<Vec<u8>> = t.blocks.iter().map(|b| b.name.clone()).collect();
    let mut parts = t.text.split(|&c| c == b'$');
    parts.next();
    while let (Some(inside), Some(_)) = (parts.next(), parts.next()) {
        names.insert(inside.split(|&c| c == b'|').next().unwrap_or_default().to_vec());
    }
    names.retain(|n| !n.is_empty() && n.len() < 80);
    names
}

fn main() {
    let mut args = std::env::args().skip(1);
    let game = args.next().expect("the game folder").replace('\\', "/");
    let docs = args.next().map(|d| d.replace('\\', "/"));
    let (fs, mods, _) = match &docs {
        Some(d) => FileSystem::game(&game, Some(d)),
        None => (FileSystem::new(&game, &[]), Vec::new(), None),
    };
    println!("{game}, {} mods", mods.len());

    let mut folders = vec![String::new()];
    folders.extend(fs.vfs().dirs(""));
    let mut files = BTreeSet::new();
    for d in &folders {
        files.extend(fs.files(d, None).iter().cloned());
    }
    let is_script = |f: &str| [".txt", ".gui", ".gfx", ".asset"].iter().any(|e| f.to_ascii_lowercase().ends_with(e));
    let scripts: Vec<String> = files.iter().filter(|f| is_script(f)).cloned().collect();
    let sources: Vec<String> =
        scripts.iter().filter(|f| f.starts_with("common/") || f.starts_with("events/")).cloned().collect();
    let mut common = fs.vfs().dirs("common");
    common.retain(|d| !fs.files(d, Some("txt")).is_empty() && !d.starts_with("common/inline_scripts"));
    println!("{} folders, {} files, {} script files, {} in common and events", folders.len(), files.len(), scripts.len(), sources.len());

    // the parameters of every scripted definition (from the Rust side: the work is the same)
    let scripted = ["common/scripted_triggers", "common/scripted_effects", "common/script_values"];
    let mut items: Vec<(&str, Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
    for dir in scripted {
        let defs = src::definitions(&fs, dir);
        for d in &defs {
            let params = d.template(&fs).map(parameters).unwrap_or_default();
            items.push((dir, d.name.clone(), params.into_iter().collect()));
        }
    }
    println!("{} scripted definitions", items.len());

    // Lua
    let lua = unsafe { Lua::unsafe_new() };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").to_string_lossy().replace('\\', "/");
    lua.load(format!("package.path = [[{root}/lua/?.lua;{root}/lib/stellar-lua-pdxscript/?.lua;]] .. package.path"))
        .exec()
        .unwrap();
    let rust_table = lua.create_table().unwrap();
    src::stellar_vfs::register(&lua, &rust_table).unwrap();
    lua.globals().set("RUST", rust_table).unwrap();
    let b: Table = lua.load(LUA).eval().unwrap();
    let strings = |v: &[String]| Lv::Table(lua.create_sequence_from(v.iter().map(String::as_str)).unwrap());
    let call = |name: &str, arg: Lv| -> i64 {
        let f: Function = b.get(name).unwrap();
        f.call(arg).unwrap()
    };

    let run_lua = |label: &str| {
        // cold: the VFS's listings and lookups forgotten; the Lua state is new
        fs.vfs().invalidate(None);
        let docs_arg = match &docs {
            Some(d) => Lv::String(lua.create_string(d).unwrap()),
            None => Lv::Nil,
        };
        let open: Function = b.get("open").unwrap();
        open.call::<()>((game.as_str(), docs_arg)).unwrap();
        println!("  {label}");
        let mut total = 0.0;
        let mut counts = Vec::new();
        for (what, f, arg) in [
            ("list", "list", strings(&folders)),
            ("parse", "parse", strings(&scripts)),
            ("definitions", "defs", strings(&common)),
            ("expand", "expand", strings(&sources)),
            ("instantiate", "instantiate", Lv::Table({
                let t = lua.create_table().unwrap();
                for (dir, name, params) in &items {
                    let item = lua.create_table().unwrap();
                    item.push(*dir).unwrap();
                    item.push(lua.create_string(name).unwrap()).unwrap();
                    for p in params {
                        item.push(lua.create_string(p).unwrap()).unwrap();
                    }
                    t.push(item).unwrap();
                }
                t
            })),
        ] {
            let (s, n) = time(what, || call(f, arg));
            total += s;
            counts.push(n);
        }
        println!("    total        {total:8.3} s   {counts:?}");
        (total, counts)
    };

    let run_rust = |label: &str| {
        fs.vfs().invalidate(None);
        println!("  {label}");
        let mut total = 0.0;
        let mut counts: Vec<i64> = Vec::new();
        let (s, n) = time("list", || {
            folders.iter().map(|d| fs.files(d, None).len() + fs.files(d, Some("txt")).len()).sum::<usize>()
        });
        total += s;
        counts.push(n as i64);
        let (s, n) = time("parse", || scripts.iter().filter(|f| fs.parse(f).is_ok()).count());
        total += s;
        counts.push(n as i64);
        let mut all = Vec::new();
        let (s, n) = time("definitions", || {
            let mut n = 0;
            for d in common.iter() {
                let defs = src::definitions(&fs, d);
                n += defs.len();
                all.push((d.clone(), defs));
            }
            n
        });
        total += s;
        counts.push(n as i64);
        let (s, n) = time("expand", || {
            let mut n = 0;
            for f in &sources {
                if let Ok(doc) = fs.parse(f) {
                    let location = format!("file: {f}");
                    let mut cx = Context::at(location.as_bytes());
                    n += src::expand(&fs, doc.root(), &mut cx).is_some() as usize;
                }
            }
            n
        });
        total += s;
        counts.push(n as i64);
        let (s, n) = time("instantiate", || {
            let mut n = 0;
            for (dir, name, params) in &items {
                let defs = &all.iter().find(|(d, _)| d == dir).unwrap().1;
                let def = defs.get(name).unwrap();
                for pass in 0..2 {
                    let a: Vec<(Vec<u8>, Vec<u8>)> = if pass == 1 {
                        params.iter().map(|p| (p.clone(), b"yes".to_vec())).collect()
                    } else {
                        Vec::new()
                    };
                    let mut cx = Context::at(b"file: x");
                    n += src::instantiate(&fs, def, &a, &mut cx).is_ok() as i64;
                }
            }
            n
        });
        total += s;
        counts.push(n);
        println!("    total        {total:8.3} s   {counts:?}");
        (total, counts)
    };

    // a first pass of both warms the OS's file cache; then the runs that count
    run_lua("Lua (warm-up)");
    run_rust("Rust (warm-up)");
    let (lua_s, lua_n) = run_lua("Lua");
    let (rust_s, rust_n) = run_rust("Rust");
    println!("Lua {lua_s:.3} s, Rust {rust_s:.3} s: {:.1}x", lua_s / rust_s);
    println!("counts the same: {}", lua_n == rust_n);
}

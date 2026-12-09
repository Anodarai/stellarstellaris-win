//! The oracle of the modifier types on the game's files: the Lua reads the folders that
//! `stellar.graph.modifier_types` asks for with `stellar.script.source` (and pdxscript), the same
//! parsed trees are handed to the Rust generator, and both lists are compared: every name, in
//! order, with its category labels. Then a modifiers.log written from that list goes through
//! `make_static`, which must make the built-in static table again.
//!
//! Needs the game (STELLARIS_DIR) and the pdxscript Lua library (STELLAR_PDXSCRIPT_DIR, or the
//! submodule); skipped without them.
//!
//!   set STELLARIS_DIR=H:\SteamLibrary\steamapps\common\Stellaris
//!   cargo test --release --test oracle_modifier_types -- --nocapture

mod oracle;

use std::collections::HashMap;

use mlua::{Function, Table, Value as LuaValue};
use stellar_graph::modifier_types::{self, Definition, Folders, StaticTypes};
use stellar_graph::modifiers::category_bit;
use stellar_graph::script::{Item, Value};

const DRIVER: &str = r#"
local source = require("stellar.script.source")
local types = require("stellar.graph.modifier_types")
return function(dir)
    local fs = source.filesystem(dir)
    local cache, asked = {}, {}
    local function folder(name)
        if cache[name] == nil then
            cache[name] = source.definitions(fs, name)
            asked[#asked + 1] = name
        end
        return cache[name]
    end
    local t0 = os.clock()
    local list = types.generate(folder)
    local seconds = os.clock() - t0
    -- the folders as lists, { key, block, file, line }
    local folders = {}
    for _, name in ipairs(asked) do
        local defs = {}
        for key, d in pairs(cache[name]) do
            defs[#defs + 1] = { key = key, block = d.block, file = d.file or "", line = d.line or 0 }
        end
        folders[name] = defs
    end
    return list, folders, seconds
end
"#;

/// a pdxscript block (a Lua array of entries) as Items
fn block(t: &Table) -> Vec<Item> {
    let mut out = Vec::new();
    for e in t.sequence_values::<Table>() {
        let e = e.unwrap();
        if let Ok(op) = e.get::<String>("op") {
            let key: Table = e.get("key").unwrap();
            let key: String = key.get("text").unwrap();
            let v: Table = e.get("value").unwrap();
            let value = match v.get::<Option<String>>("text").unwrap() {
                Some(text) => Value::Text(text),
                None => Value::Block(block(&v)),
            };
            out.push(Item::Pair { key, op, value });
        } else if let Some(text) = e.get::<Option<String>>("text").unwrap() {
            out.push(Item::Word(text));
        } else {
            // a block in a list, or a parameter condition: its entries
            out.push(Item::Block(block(&e)));
        }
    }
    out
}

#[test]
fn generate_matches_the_lua_on_the_game_files() {
    let Ok(dir) = std::env::var("STELLARIS_DIR") else {
        println!("oracle_modifier_types: skipped (set STELLARIS_DIR)");
        return;
    };
    if oracle::pdxscript_dir().is_none() {
        println!("oracle_modifier_types: skipped (no pdxscript: set STELLAR_PDXSCRIPT_DIR)");
        return;
    }
    let lua = oracle::lua();
    let run: Function = lua.load(DRIVER).eval().unwrap();
    let (list, folders, lua_seconds): (Table, Table, f64) = run.call(dir.replace('\\', "/")).unwrap();

    let mut f = Folders::default();
    let mut ndefs = 0;
    for pair in folders.pairs::<String, Table>() {
        let (name, defs) = pair.unwrap();
        let mut v = Vec::new();
        for d in defs.sequence_values::<Table>() {
            let d = d.unwrap();
            let b: LuaValue = d.get("block").unwrap();
            let b = match b {
                LuaValue::Table(t) => block(&t),
                _ => Vec::new(),
            };
            v.push(Definition {
                key: d.get("key").unwrap(),
                block: b,
                file: d.get("file").unwrap(),
                line: d.get::<f64>("line").unwrap() as u32,
            });
        }
        ndefs += v.len();
        f.folders.insert(name, v);
    }
    let lua_list: Vec<(String, Vec<String>)> = list
        .sequence_values::<Table>()
        .map(|e| {
            let e = e.unwrap();
            let cats: Table = e.get(2).unwrap();
            (e.get(1).unwrap(), cats.sequence_values::<String>().map(|c| c.unwrap()).collect())
        })
        .collect();

    let t0 = std::time::Instant::now();
    let rust_list = modifier_types::generate(&f);
    let rust_seconds = t0.elapsed().as_secs_f64();
    for (i, (r, l)) in rust_list.iter().zip(lua_list.iter()).enumerate() {
        assert_eq!(r, l, "type {} of {}", i + 1, rust_list.len());
    }
    assert_eq!(rust_list.len(), lua_list.len(), "type counts");
    println!(
        "oracle_modifier_types: {} folders, {} definitions; {} types, identical names, order and categories (Lua {:.3} s, Rust {:.4} s)",
        f.folders.len(),
        ndefs,
        rust_list.len(),
        lua_seconds,
        rust_seconds
    );

    // a modifiers.log of that list -> make_static -> the built-in table again
    let mut log = String::new();
    for (name, cats) in &rust_list {
        log.push_str(&format!("- {}, Category: {}\n", name, cats.join(", ")));
    }
    let made = modifier_types::make_static(&log, &f).unwrap();
    let builtin = StaticTypes::builtin();
    // labels as masks: a type a database registers again gets that one's labels ("Ships", where the
    // built-in table lists the six kinds of ship), the same mask
    let resolve = |t: &StaticTypes, list: &[(String, usize)]| -> Vec<(String, i32)> {
        list.iter()
            .map(|(n, c)| (n.clone(), t.categories[*c - 1].iter().fold(0, |m, l| m | category_bit(l).unwrap())))
            .collect()
    };
    let (mt, bt) = (resolve(&made.table, &made.table.types), resolve(&builtin, &builtin.types));
    let (ms, bs) = (resolve(&made.table, &made.table.ship_size_stats), resolve(&builtin, &builtin.ship_size_stats));
    assert_eq!(ms, bs, "ship size stats");
    let names: HashMap<&str, usize> = bt.iter().enumerate().map(|(i, (n, _))| (n.as_str(), i)).collect();
    for (i, (m, b)) in mt.iter().zip(bt.iter()).enumerate() {
        assert_eq!(m, b, "static type {} (builtin has {} at {:?})", i + 1, m.0, names.get(m.0.as_str()));
    }
    assert_eq!(mt.len(), bt.len(), "static type counts");
    println!(
        "oracle_modifier_types: make_static of that log: {} ship sizes, {} ship size stats and {} static types, the built-in table's",
        made.sizes,
        ms.len(),
        mt.len()
    );
}

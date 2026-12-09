//! The gate for `sim/src/script_source`: the Rust `pdxscript` and `stellar.script.source` against
//! the Lua ones (`lib/stellar-lua-pdxscript/pdxscript.lua`, `lua/stellar/script/source.lua`, loaded
//! as copies in the same VM) on every script file of the game folder and of the enabled mods, by
//! `sim/tools/script_gate.lua`.
//!
//!   sim\cargo_msvc.cmd run --release --example script_gate -- [--quick N] [--vanilla] [--docs <dir>]
//!       [--lua-pdxscript <file>] [--lua-source <file>]
//!
//! `--vanilla` runs the game folder alone; otherwise the mods of `<docs>/dlc_load.json` are
//! mounted over it (`--docs`: the documents folder, default `%USERPROFILE%/Documents/Paradox
//! Interactive/Stellaris`). `--quick N` compares every Nth file of the expand and instantiate
//! parts. The Lua copies are what the repository had before they were deleted: this runs at the
//! commit that still has them, or with `--lua-pdxscript` and `--lua-source` naming copies.
//! The game folder is `STELLARIS_DIR`. Exit code 0: no difference.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use mlua::{Lua, Table};
use stellar_script_source::{default_documents_dir, enabled_mods};

const EXTENSIONS: [&str; 4] = ["txt", "gui", "gfx", "asset"];

/// The relative paths (with `/`) of the files with those extensions under `root`.
fn walk(root: &Path, rel: &str, out: &mut BTreeSet<String>) {
    let Ok(rd) = std::fs::read_dir(root.join(rel)) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let r = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let path = e.path();
        if path.is_dir() {
            walk(root, &r, out);
        } else if path.extension().and_then(|x| x.to_str()).is_some_and(|x| EXTENSIONS.contains(&x.to_ascii_lowercase().as_str())) {
            out.insert(r);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let quick: u32 = flag("--quick").and_then(|q| q.parse().ok()).unwrap_or(1);
    let vanilla = args.iter().any(|a| a == "--vanilla");
    let docs = flag("--docs").unwrap_or_else(default_documents_dir);
    let repo = stellar_sim::runtime::repo_dir();
    let lua_pdxscript = flag("--lua-pdxscript").map(PathBuf::from).unwrap_or_else(|| repo.join("lib/stellar-lua-pdxscript/pdxscript.lua"));
    let lua_source = flag("--lua-source").map(PathBuf::from).unwrap_or_else(|| repo.join("lua/stellar/script/source.lua"));
    let game_dir = stellar_sim::save::game_dir().expect("no Stellaris install: set STELLARIS_DIR").replace('\\', "/");

    let mut files = BTreeSet::new();
    walk(Path::new(&game_dir), "", &mut files);
    let mut mods = 0;
    if !vanilla {
        match enabled_mods(&docs) {
            Ok(list) => {
                mods = list.len();
                for m in &list {
                    walk(Path::new(&m.path), "", &mut files);
                }
            }
            Err(e) => println!("no mods: {e}"),
        }
    }
    println!("game folder {game_dir}: {} files with the extensions {EXTENSIONS:?}, {mods} mods", files.len());

    let lua: Lua = stellar_sim::runtime::new_lua().expect("the Lua runtime");
    let gate: Table = lua.create_table().unwrap();
    gate.set("game_dir", game_dir).unwrap();
    if !vanilla {
        gate.set("documents", docs).unwrap();
    }
    gate.set("files", lua.create_sequence_from(files.iter().map(|s| s.as_str())).unwrap()).unwrap();
    gate.set("lua_pdxscript", lua_pdxscript.to_string_lossy().replace('\\', "/")).unwrap();
    gate.set("lua_source", lua_source.to_string_lossy().replace('\\', "/")).unwrap();
    gate.set("quick", quick).unwrap();
    lua.globals().set("GATE", gate).unwrap();
    let tool = repo.join("sim/tools/script_gate.lua");
    let code = std::fs::read_to_string(&tool).expect("read script_gate.lua");
    let failures: i64 = lua.load(&code).set_name("@script_gate.lua").eval().expect("the gate");
    std::process::exit(if failures == 0 { 0 } else { 1 });
}

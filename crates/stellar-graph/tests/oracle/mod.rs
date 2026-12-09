//! The Lua graph (`lua/stellar/graph`) in LuaJIT, for the oracle tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

use mlua::Lua;

/// the repository root (two levels above the crate)
pub fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..").canonicalize().unwrap()
}

/// the pdxscript Lua library: STELLAR_PDXSCRIPT_DIR, the submodule, or the submodule of the main
/// checkout when this is a worktree without it
pub fn pdxscript_dir() -> Option<PathBuf> {
    if let Ok(d) = std::env::var("STELLAR_PDXSCRIPT_DIR") {
        return Some(PathBuf::from(d));
    }
    let local = repo().join("lib").join("stellar-lua-pdxscript");
    if local.join("pdxscript.lua").exists() {
        return Some(local);
    }
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(repo())
        .output()
        .ok()?;
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let main = common.parent()?.join("lib").join("stellar-lua-pdxscript");
    main.join("pdxscript.lua").exists().then_some(main)
}

fn lua_path(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    s.strip_prefix("//?/").map(String::from).unwrap_or(s)
}

/// a LuaJIT state with every library (ffi and bit included) and the graph on package.path
pub fn lua() -> Lua {
    let lua = unsafe { Lua::unsafe_new() };
    let mut path = format!("{}/lua/?.lua", lua_path(&repo()));
    if let Some(d) = pdxscript_dir() {
        path.push_str(&format!(";{}/?.lua", lua_path(&d)));
    }
    lua.load(format!("package.path = {:?} .. ';' .. package.path", path)).exec().unwrap();
    lua
}

/// the bits of a value list, for an exact comparison (all NaNs equal)
pub fn bits(v: f64) -> u64 {
    if v.is_nan() {
        u64::MAX
    } else {
        v.to_bits()
    }
}

/// panics at the first difference of two traces, with context
#[track_caller]
pub fn same(what: &str, rust: &[f64], luajit: &[f64], labels: &[String]) {
    let n = rust.len().min(luajit.len());
    for i in 0..n {
        if bits(rust[i]) != bits(luajit[i]) {
            let from = i.saturating_sub(3);
            let ctx: Vec<String> = (from..(i + 3).min(n))
                .map(|j| {
                    format!(
                        "  [{}] {} rust {:.17e} lua {:.17e}{}",
                        j,
                        labels.get(j).map(|s| s.as_str()).unwrap_or(""),
                        rust[j],
                        luajit[j],
                        if j == i { "   <--" } else { "" }
                    )
                })
                .collect();
            panic!("{}: first difference at {} of {}:\n{}", what, i, n, ctx.join("\n"));
        }
    }
    assert_eq!(rust.len(), luajit.len(), "{}: trace lengths", what);
}

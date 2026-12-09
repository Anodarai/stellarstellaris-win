//! The script text modules the Lua side requires, `pdxscript` and `stellar.script.source`, served by
//! `crates/pdxscript` and `crates/stellar-script-source` under the same names (`package.preload`
//! of every Lua state [`crate::runtime::new_lua`] makes, so a reload that clears `package.loaded`
//! finds them again), as `sim/src/loc.rs` serves the localisation modules. They replace
//! `lib/stellar-lua-pdxscript/pdxscript.lua` and `lua/stellar/script/source.lua` for the client.
//!
//! # Design
//!
//! **What the Lua side needs** (every `require` in `sim/lua`, `sim/render/lua`, `sim/tools`, the
//! Rust hosts and `tools/`; 36 modules use `pdxscript`, about 120 use `stellar.script.source`):
//!
//! - `pdxscript.parse(text [, name])`, `pdxscript.write(block)` and `pdxscript.unescape(text)`.
//!   Nothing in the client requires `pdxlexer`, `pdxreader`, `pdxmath`, `pdxast` or `pdxversions`
//!   (the game's own reader, math and keyword versions are used from Rust); they are not served.
//! - `source.filesystem(game_dir [, mods])`, `filesystem_of`, `filesystems`, `enabled_mods`,
//!   `game_filesystem`, `files`, `parse`, `definitions`, `expand`, `instantiate` and `stats`; a file
//!   system's `:files`, `:path`, `:read`, and its `vfs` key and `rust` table, which
//!   `engine.reload` and `engine.defs` use with `RUST.vfs_*`. `source.template` and
//!   `source.generate` were only used inside `source.lua`; `def.template` is now an opaque value.
//!
//! **Trees are Lua tables**, exactly the Lua parser's: a block is an array of entries with `line`,
//! `last` and `type`; a statement `{ key, op, value, line }`; a token `{ text, [quoted], line }`; a
//! condition `{ param, [negated], line, last, ... }`; the file's tree also has `name` and
//! `warnings`. The callers change them (`world.append`, the new game's trees, `inline` tags),
//! iterate them with `ipairs`, test them with `.op`/`.text`/`.param`, hand-build them and pass
//! sub-blocks around, so a Rust-side tree with proxies would break them; the tables are built from
//! the Rust [`pdxscript::Document`] with the raw C API (`tree.rs`), which is faster than LuaJIT's
//! parser building the same tables. The document is dropped after the build: the Lua tree is the
//! cache. `pdxscript.write` walks Lua tables (`tree.rs`), so it also writes trees the Lua changed.
//!
//! **The parse cache** is the Lua module's: `fs.parsed[relative] = { version, tree, message }` per
//! file-system table, valid while `RUST.vfs_version` of the file is the same (`source.stats`
//! counts parses and cache hits). A parsed tree is shared by every reader; readers do not change it.
//!
//! **`expand`, `definitions` and `instantiate` work on Lua tables**, not on documents: `expand`
//! takes any block (a tree, a definition's block, `{ e }`, a copy the caller made), returns the
//! same table when nothing is expanded and a new one (unchanged entries shared, changed statements
//! copied) otherwise, and tags the entries an inline script adds with `inline`, all as the Lua did
//! (`expand.rs`; its inline scripts are parsed by the crate and built as tables like any tree).
//! `definitions` gives the Lua tables `{ block, file, path, line, last }` whose `block` is the
//! tree's own table. The crate supplies what has no tables in it: the mounts' file system
//! (`stellar-vfs`, the `RUST.vfs_*` the Lua calls), the template rewriting (`Template`), the file
//! lines, `enabled_mods`, and `pdxscript::parse`.
//!
//! **What is not the Lua's:** only the shared file system (`RUST.vfs_open`) exists; the plain mode
//! that listed directories itself (for tools without a `RUST`) is gone. A tree nested deeper than
//! 7,000 blocks (`push_document`), or an `expand` deeper than 1,500, is an error where the Lua
//! recursed on its stack. The order a `pairs` visits the hash keys of a block in may differ.
//!
//! The Lua files are deleted; `sim/tests/script_modules.rs` is the permanent test, and the comparison
//! with them (one VM, every vanilla script file and the enabled mods) is in `docs/rust_port.md`.

mod expand;
mod source;
mod tree;

use mlua::{Lua, MultiValue, Table, Value};

pub use source::document_table;

/// The two modules in `package.preload` of `lua`.
pub fn register(lua: &Lua) -> mlua::Result<()> {
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    let pdx = pdxscript_module(lua)?;
    preload.set("pdxscript", lua.create_function(move |_, _: MultiValue| Ok(pdx.clone()))?)?;
    let source = source::Source::new(lua)?;
    let module = source.module(lua)?;
    preload.set("stellar.script.source", lua.create_function(move |_, _: MultiValue| Ok(module.clone()))?)?;
    Ok(())
}

pub static PARSE_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static BUILD_NS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `require("pdxscript")`.
fn pdxscript_module(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    // parse(text [, name]) -> tree | nil, message
    m.set(
        "parse",
        lua.create_function(|lua, (text, name): (mlua::String, Option<mlua::String>)| {
            let name = name.map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "<text>".to_string());
            let t0 = std::time::Instant::now();
            let parsed = pdxscript::parse(text.as_bytes().to_vec(), &name);
            let t1 = std::time::Instant::now();
            PARSE_NS.fetch_add((t1 - t0).as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
            match parsed {
                Ok(doc) => {
                    let t = document_table(lua, &doc, &name)?;
                    BUILD_NS.fetch_add(t1.elapsed().as_nanos() as u64, std::sync::atomic::Ordering::Relaxed);
                    Ok((Value::Table(t), Value::Nil))
                }
                Err(e) => Ok((Value::Nil, Value::String(lua.create_string(&e.message)?))),
            }
        })?,
    )?;
    // write(block) -> text
    m.set(
        "write",
        lua.create_function(|lua, block: Value| {
            let mut failure = None;
            let text: Value = unsafe {
                lua.exec_raw(block, |l| {
                    match tree::write_block(l, 1) {
                        Ok(bytes) => {
                            mlua::ffi::lua_settop(l, 0);
                            tree::push_bytes(l, &bytes);
                        }
                        Err(e) => {
                            failure = Some(e.0);
                            mlua::ffi::lua_settop(l, 0);
                        }
                    }
                })
            }?;
            match failure {
                Some(e) => Err(mlua::Error::runtime(e)),
                None => Ok(text),
            }
        })?,
    )?;
    // unescape(text) -> text
    m.set(
        "unescape",
        lua.create_function(|lua, text: mlua::String| lua.create_string(pdxscript::unescape(&text.as_bytes()).as_ref()))?,
    )?;
    Ok(m)
}

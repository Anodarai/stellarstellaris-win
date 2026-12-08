# stellar-loc

The game's localisation texts and how the game formats them, in Rust: stream L of the Rust port
(`docs/rust_port.md`). It ports three Lua modules exactly:

| Lua | Rust |
|---|---|
| `sim/lua/engine/localisation.lua` | `Localisation` (`load_dir`, `load_files` over a `FileSet`, `read_text`, `has`, `raw`, `raw_bytes`, `get`, `resolve`, `scripted`, `scripted_default`), `spans`, `plain` |
| `sim/render/lua/render/loctext.lua` | `loctext::number`, `loctext::format`, `Value` |
| `sim/render/lua/render/names.lua` | `names::format`, `NameBlock`, `NameVar` |

The crate has no dependencies. Text is processed as bytes, as the Lua does, and returned as `String`.
Invalid UTF-8 comes back with replacement characters; no vanilla file has any.

## The oracle

`tests/oracle.rs` runs the three Lua modules in LuaJIT (`mlua`, a dev-dependency) next to the crate
and compares every result. Run it with:

```
crates\stellar-loc\cargo_msvc.cmd test --release --test oracle -j 1 -- --nocapture --test-threads 1
```

Results on 2026-12-08: Steam 4.6.1, English, and the save `2450.03.19-slow.sav` (211 MB gamestate).

| Check | Compared | Differ |
|---|---|---|
| keys and files | 155,266 keys from 234 files | 0 |
| `raw`, `get` (text and found), `spans`, `plain` of every key | 155,266 each | 0 |
| the same with a default set for every `[Name]` in the texts (678 names) | 17,107 keys each | 0 |
| `loctext.number`: 28 numbers and 2 non-numbers × 19 formats | 570 | 0 |
| `loctext.format` of every key with 7 variables | 155,266 | 0 |
| `names.format` of every name block in the save (70,121 keys, 17,119 `%SEQ%`, 598 `%ADJ%`, 74 `%ADJECTIVE%`, 2 `%LEADER_2%`) | 87,914 | 0 |
| `names.format` of made-up blocks for the engine's other forms | 16 | 0 |

Load time for the English localisation: Rust 0.052-0.055 s. Lua takes 1.66 s cold and 0.30 s warm.

The test finds its inputs as follows:
- the game: `STELLARIS_DIR`, else the Steam folders;
- the save: `STELLARIS_SAVE`, else the newest `.sav` under Documents;
- the Lua pdxscript library: `PDXSCRIPT_LUA_DIR`, else `lib/stellar-lua-pdxscript` of this checkout or of the main one.

A test whose inputs are missing prints `SKIPPED` and passes.

## Differences from the Lua (by design)

- **The order of `names.format`'s variables.** The Lua substitutes them in `pairs` order, which Lua
  leaves unspecified; the port uses the block's order. They can differ only for a variable whose
  text holds another variable's `$NAME$`. No save has one.
- **`string.format("%d")` of a number beyond 64 bits.** LuaJIT's result there is
  platform-defined; the port writes the smallest `i64`, as x86-64's conversion does.

## Integrating it (when stream P's `STELLAR_RUST` switch exists)

- **`engine.localisation` users.** That is `engine/reload.lua` and `render/scripted_loc.lua`, plus
  25 renderer modules through `render.gui`, `render.galaxy`, `render.windows` and
  `render/windows/*.lua`. They need one `Localisation` that the renderer and the simulation share.
  - The VFS mode (`stellar.script.source.filesystem_of`, `RUST.vfs_list`) becomes
    `load_files(&dyn FileSet, ...)` over `sim/src/vfs.rs`.
  - A reload of changed `.yml` files calls `read_text(data, replace)` per file, in the same order as
    a full load.
  - `scripted` and `scripted_default` are the maps `render/scripted_loc.lua` sets.
- **`render.loctext` and `render.names`** take the `Localisation` and plain values. The name blocks
  come from the world through `galaxy.name_block`, which turns numeric keys into numbers and back
  (`tostring(tonumber("007"))` is `"7"`). The block builder must keep that conversion.
- **Removed with the Lua:** the `mlua` and `zip` dev-dependencies, `tests/oracle.rs`, and
  `cargo_msvc.cmd`, which exists only for the LuaJIT build.

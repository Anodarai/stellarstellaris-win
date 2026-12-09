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

The oracle ran the three Lua modules in LuaJIT next to the crate and compared every result. It was
removed with the Lua; to run it again, check out `rust-port` at `26632e4` (the last commit with the
Lua modules) and run `crates\stellar-loc\cargo_msvc.cmd test --release --test oracle -j 1 --
--nocapture --test-threads 1` there.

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

## Differences from the Lua (by design)

- **The order of `names.format`'s variables.** The Lua substitutes them in `pairs` order, which Lua
  leaves unspecified; the port uses the block's order. They can differ only for a variable whose
  text holds another variable's `$NAME$`. No save has one.
- **`string.format("%d")` of a number beyond 64 bits.** LuaJIT's result there is
  platform-defined; the port writes the smallest `i64`, as x86-64's conversion does.

## In the simulation and the renderer

`sim/src/loc.rs` puts `engine.localisation`, `render.loctext` and `render.names` in
`package.preload` of every Lua state `stellar_sim::runtime::new_lua` makes. The renderer gets them
that way too. They replace the Lua modules of those names, which are deleted. Its header documents
the modules as Lua sees them. `sim/tests/loc_modules.rs` tests them on a made-up game folder.

Before the deletion, the Rust modules were compared with the Lua ones in one simulation VM
(2026-12-09, 4.6.1 English): `has`, `raw`, `texts`, `get`, `resolve`, `spans`, `plain` and
`loctext.format` of all 155,266 keys, twice (the second time with 678 `[Name]`s given defaults
and a view's map through `scripted_default[...] =` and `scripted =`), plus `loctext.number` (12
values x 11 formats), `names.format` (10 blocks, with and without `loc`) and odd keys (nil, numbers,
booleans). 0 differences.

Time in that VM, per 155,266 keys:

| | Rust | Lua |
|---|---|---|
| `load` | 0.15 s | 0.54 s |
| `get` | 224 ms | 362 ms |
| `loctext.format` (looks up only the vars a text names: `format_with`) | 262 ms | 465 ms |
| `has` | 85 ms | 1-6 ms |

`has` (and `raw`) cost about 0.5 us a call. That is the call from Lua into Rust, which also stops
LuaJIT's trace. A Lua table lookup is a few ns. A window's build calls them at most a few thousand
times, under a millisecond. The cost goes when the windows that call them are Rust.

The texts' map hashes with FxHash (`src/fxhash.rs`); `std`'s SipHash was several times slower per
lookup.

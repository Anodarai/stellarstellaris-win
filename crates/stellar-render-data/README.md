# stellar-render-data

The renderer's data readers, ported from `sim/render/lua/render` (stream R, "leaves", of
`docs/rust_port.md`): what the renderer and the Lua windows read from the game's files.

| Module | Reads | Served to Lua as |
|---|---|---|
| `gfx` | `interface/*.gfx`, `gfx/*.gfx`: sprites, fonts, text colours | `render.gfx` (`load`, `get`) |
| `models` | `gfx/models/**`: pdxmesh, entities, animations, the portraits' entities | `render.models` (`load`, `describe`, `portraits`) |
| `particles` | `gfx/particles/**` | `render.particles` (`load`, `describe`) |
| `portraits` | `gfx/portraits/**`, the `.gui` files naming a portrait | `render.portraits` (`db`, `leader`, `ruler`, `species`, `inset`, `element`, `icon`, `put`, `card`) |
| `dlc` | the DLC triggers of the new game's screens | `render.newgame_dlc` (`DEFAULT`, `set`, `eval`) |
| `textureset` | the textures a game can show (pure parts) | `render.texture_set` (`gui`, `world`) |

There is no `fonts` module: the font table is part of `gfx`, and the bitmap loader is
`sim/render/src/font.rs`.

Files are read through `stellar-script-source` (mods over the game). The lists of files under
`gfx/models`, `gfx/particles` and `gfx/portraits` are the game folder's, vanilla only, as the Lua's
`RUST.list_files` gave them; `gfx` lists through the file system, mods included.

The `lua` feature (`src/lua.rs`) registers the modules in `package.preload` with the table shapes
the Lua modules had, so the windows still `require` them. The tables are real Lua tables (Lua writes
into `RENDER_GFX.sprites` and `RENDER_MODELS`). `gfx.get` is four lines of Lua on purpose: LuaJIT
runs it four times faster than a Rust function over mlua. The Rust side keeps what the last `load`
read in the Lua state's `app_data` (`lua::gfx_of`, `models_of`, `particles_of`, `portraits_of`).

Not ported (no callers): `models.scan`, `models.planet_entity`. `texture_set.world` calls
`engine.world` and `render.system` (Lua) through mlua.

## Tests

`cargo test --release --test golden` (needs the game folder: `STELLARIS_DIR`, default
`H:\SteamLibrary\steamapps\common\Stellaris`; skipped without it). Digests of every reader's result
on Stellaris 4.6.2: the results the Lua modules gave, when an oracle (a comparison of Lua tables,
value by value, in the simulation's Lua state) found 0 differences; the oracle's gate commit is
`d1c1f8b` (gfx 9,612 sprites + 484,665 `get`, models 8,226 entities, particles 1,742 effects,
portraits 449,607 results, newgame_dlc 883,524 evals, texture_set 2,401 + 7,228 lines), and it was
removed with the Lua in the commits after. A digest that changes with a new game version is
re-frozen after reading what changed.

The `lua` feature builds LuaJIT from the simulation's patched `luajit-src`; on Windows build with
the MSVC environment (`vcvars64`, `NoDefaultCurrentDirectoryInExePath` unset).

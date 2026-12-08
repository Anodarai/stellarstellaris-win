# The Rust port: no Lua left

The goal is the whole project in Rust: the simulation, the script layer, the renderer's
logic, the in-game DLL and the tools. At the end there is no LuaJIT, no `mlua`, no `.lua` file and
no Lua submodule. This file is the plan and the shared rules for every session that ports a part.
Keep it current: a session that finishes a part updates the status table and adds any rule it had to
make. The coordinating session re-surveys after each wave.

## 1. What there is (survey of 2026-12-08, master `2c4816b`)

The project's own code is about 205k lines, and 166k of them (80%) are Lua. Vendored LuaJIT is
not counted.

| Tree | Lua lines | What | Depends on |
|---|---|---|---|
| `sim/lua/engine` | 65k | the game's systems. The largest are `fleets` 10.7k, `ai` 10.4k, `script` 6.8k, `store` 6.3k, `newgame` 6.3k, `modifiers` 4.1k, `economy` 2.3k, `pops` 2.0k, `exploration` 1.5k, `interface` 1.3k (E, what script reads and sends), `ethics`, `research`, `jobs`, `world` (the world API), `diplomacy`, `colonies`, `construction`, `first_contact`, `market`, `traditions`, `species_mod`, `situations`, `systems` (the phase table), `slice` (a phase split into pieces), `savegame`, `diff`, `leaders`, `localisation`, `defs`, `draws` | pdxscript, `stellar.script`, `stellar.graph`, simscript |
| `sim/lua/simscript` | 36k | the script layer. `handlers/` 30.5k (39 files: triggers, effects, links, lists by area), `eval` 2.2k (the walker), `compile` 1.4k (closures), `events`, `db`, `host`, `modcheck`, `scriptcheck`, `coverage` | engine (heavily cyclic) |
| `sim/render/lua/render` | 44k | the renderer's logic: windows (planet 5k, designer, fleet, outliner, market, ...), front end, new game creator, gfx/gui/models/particles/portraits parsing, tooltips | engine, simscript, `stellar.script` |
| `lua/` (`lua/stellar`, `init.lua`) | 16.8k | the in-game DLL's logic: signatures (3.5k data), databases, the modifier graph `stellar/graph` (4.3k, also used by the sim), the game's lexer in Lua (`script/lexer`), shadows, the profiler, loading | `fnmatch`, `sigmatch`, FFI, the C++ `stellar` module |
| `lib/stellar-lua-pdxscript` (submodule) | 2.8k core (+14k oracle and tools) | Paradox script text to a tree, and back | none |
| `lib/lua_fnmatch`, `lib/lua_sigmatch`, `lib/luajit` (submodules) | bindings | Lua bindings to stellar-fnmatch (already a Rust crate: `lib/lua_fnmatch/lua_fnmatch/engine`) and to sigmatch; LuaJIT for the DLL | none |
| `tools/*.lua`, `sim/tools/*.lua`, `headless` (submodule, 4 files) | ~3k | probes, generators, benchmarks | the above |

These parts are already Rust: `sim/src` (6.5k: runtime, scheduler, store, workers, preemption,
VFS, saves, RNG, date) and `sim/render/src` (26k: the wgpu renderer, which reads Lua tables through
`mlua`). The DLL host is 6.1k lines of C++ (`src/dll`, `src/loader`, `src/proxy`, `src/hooking`).

The dependency graph is cyclic. `simscript.handlers` requires almost every engine module, and
almost every engine module requires `simscript.eval`. A module-by-module port with each module
standing alone is therefore impossible. The port goes **phase by phase over a shared world**.

## 2. Strategy: a strangler over the shared store

- **One world, shared by both languages.** `STELLAR_WORLD=store` already keeps the world in the
  shared store: plain memory allocated by `sim/src/store.rs`, with the layout in
  `sim/lua/engine/store/core.lua`; see `docs/data_layer.md` sections 2-4 and 13. Rust code reads and
  writes the same blocks the remaining Lua does, so nothing is copied. Every Rust port runs in
  this mode. The definitions go into the store as well (`STELLAR_STORE_DEFS=all`).
- **Rust replaces Lua behind the same seam.** A phase (`engine.systems.phase`), an engine
  function the script layer calls, or a trigger or effect handler is switched to its Rust version
  by a registry. While the port runs, `STELLAR_RUST=<names>|all|none` chooses which version runs.
  The Lua version stays until its Rust twin passes the gate, and is then deleted.
- **The gate: parity with the Lua.** The same save and the same number of days run once with the
  Lua and once with the Rust part. The written gamestate must be byte for byte the same, and so
  must the random draw count; the per-phase checks must match too. Floating point: use the same
  operation order as the Lua, `f64` throughout, and the same CRT math functions (LuaJIT calls the
  CRT's `pow`, `exp` and `log`). Number formatting must match `pdxscript.write`'s.
- **Bottom up.** Platform and world API first, then the script engine's core, then the engine
  modules (leaves first), the handlers, the renderer's logic, the DLL and the tools. `mlua` and
  LuaJIT go last.
- **The Lua is a moving target.** Script coverage for 4.6 is still being added in Lua (branch
  `script-coverage-46`: `handlers/ideology.lua`, `additions_46`). Add new script coverage in Rust
  once the handler API exists (wave 2). Until then, a port of a module ports what is on its base
  commit, and the re-survey picks up anything newer.

## 3. Shared rules for every session

- **Layout.** New standalone crates go under `crates/<name>/`, each with its own `Cargo.toml`.
  The simulation's ported code goes under `sim/src/engine/<module>.rs` (or a folder), the script
  layer under `sim/src/script/`. Register a new module with one line in its parent `mod.rs`. Edit
  no file another active session owns (see the status table); if you must, keep it to the one
  registration line.
- **One branch per session.** Commit to your own branch in your own worktree. Never push and never
  merge; the coordinating session merges with the user's approval.
- **Document as you go.** A ported module carries the header comment of the Lua file it replaces:
  what it does, plus the doc section. When a Lua file is deleted, move its notes into the Rust file.
- **Tests.** Every port comes with its parity test (section 2), plus unit tests where the Lua
  had probes. Report what ran, what was skipped and why (for example "no 4.5.2 game files on this
  machine").
- **Builds on Windows.** `sim\cargo_msvc.cmd` (MSVC environment; build `mlua-sys` with `-j 1`).
  Game files: `STELLARIS_DIR` (the Steam install here is 4.6.1 at
  `H:\SteamLibrary\steamapps\common\Stellaris`; the simulation was written against 4.5.2). Saves:
  `%USERPROFILE%\Documents\Paradox Interactive\Stellaris\save games`. Executables of every build,
  4.5.2 to 4.6.1, Steam, GOG and Linux, with the GOG 4.5.2 PDB:
  `H:\dev\stellaris\executables\`. Read-only.
- **Performance.** A port may not be slower than the Lua it replaces on the 180-day run, measured
  once it is on the default path. Report the timings.

## 4. Streams and waves

| Stream | What | Needs | Model |
|---|---|---|---|
| **P: platform and world** | The Rust world API over the store (`store/core.lua`, `store/world.lua`, `engine.world`'s writers), the `STELLAR_RUST` registry and dispatch, the parity harness, `engine.slice` in Rust, a first small port proving the pattern, the porting guide (section 5) | none | Opus |
| **X: pdxscript** | `crates/pdxscript`: lexer, tree, reader, writer, `pdxmath`, versions; oracle against the Lua library on every vanilla file (same tree, byte-identical write) | none | Sonnet high |
| **D: the in-game DLL** | `crates/stellar-injected` (cdylib) replacing `src/dll` + `lua/` + LuaJIT, using the stellar-fnmatch crate directly; proxy and loader in Rust; signatures resolved offline against `H:\dev\stellaris\executables` | none | Opus to design, Sonnet high for the pieces |
| **G: modifier graph** | `lua/stellar/graph` in Rust: used by the sim (`engine.modifiers`, `economy.world_source`) and the DLL | P, X | Opus |
| **S: script engine** | `simscript` eval, compile, scopes, events, db, the handler registry; then the handlers by area (one session per area) | P, X | Opus core, Sonnet high handlers |
| **E: engine modules** | per module, leaves first: defs, scriptstate, draws, leaders, traditions, situations, market, diplomacy, research, colonies, jobs, pops, economy, ethics, exploration, construction, first_contact, systems, fleets, ai, newgame, savegame, diff, interface | P, S core, G for the economy | Sonnet high; Opus for `fleets`, `ai`, `newgame` |
| **R: renderer logic** | `sim/render/lua`: leaves (gfx, gui, models, particles, portraits, texture_set, names, loctext, fonts) after X; windows after E | X; E | Sonnet high |
| **T: tools and teardown** | Port or drop `tools/*.lua` and `sim/tools/*.lua`; remove `mlua`, `sim/vendor/luajit-src`, the Lua submodules, `require.lua`, `table_sort.lua`; CI and packaging without the Lua trees | everything | Sonnet high |

| **L: localisation** | `crates/stellar-loc`: `engine/localisation.lua`, `render/loctext.lua` and `render/names.lua` (about 520 lines, no dependencies; used by the engine and about 25 renderer modules) | none | Sonnet high |
| **X2: script source** | `lua/stellar/script/source.lua` (693 lines; 85 `require`s in `sim/`): the game folder with the enabled mods over it, the override rules, inline scripts expanded, scripted triggers, effects and values instantiated. Built on `crates/pdxscript` and `sim/src/vfs.rs`. The in-game parts of `stellar.script` (`catalog`, `native`, `memory`, `shadow`, `loader`, `lexer`) belong to D | X | Sonnet high |

- **Wave 1:** P, X, D (design and core), and G (self-contained, so started early).
- **Wave 2:** X2, S core, R leaves, D pieces.
- **Wave 3+:** handlers and engine modules in parallel, then renderer windows, then T.

### Notes for wave 2 (from the survey)

- **S core** (`simscript/eval.lua` 2.2k, `compile.lua` 1.4k, `db`, `events`, `host`):
  - Scopes are `{kind, id, key}`, interned.
  - The script state (flags, variables, global targets, fired_once) is held in Lua tables in `eval.state`. It moves to Rust, ideally into the store, so that workers can read it.
  - The engine is reached through `E` (`engine/interface.lua`, 1.3k): reads, plus a queue of engine effects flushed before reads (`E.push`, `E.flush`).
  - Handlers are registries `TRIG`, `EFF`, `LINKS`, `LISTS`, `AMOUNTS`, `VALUE_OP`, filled by the `handlers/<area>.lua` modules through `eval._internal`. `compile.lua` guards its inlining on the registry entries still being its own.
  - The Rust core needs a fallback that calls a not-yet-ported Lua handler with the scope and ctx converted. Then the 15 areas (39 files) can be ported in parallel, one session per area, each with its `STELLAR_RUST` name.
  - The random draws must stay in the same order (`eval.rand`, `docs/random.md`).
- **The handler split for wave 3** (30.5k lines; one Sonnet-high session per row, after the S core lands):

  | Session | Files | Lines | Engine modules called |
  |---|---|---|---|
  | runtime | `runtime` | 2.7k | economy, world |
  | starbase | `starbase` | 1.9k | defs, diplomacy, script, world |
  | planet | `planet`, `planet_triggers`, `planet_effects` | 3.1k | ai, construction_planet, defs, pops, script, systems |
  | empire A | `empire`, `empire_triggers`, `empire_council` | 1.9k | defs, script, world |
  | empire B | `empire_effects`, `empire_species`, `empire_leaders`, `empire_pops` | 3.7k | defs, ethics, newgame, pops, script, species_mod |
  | diplomacy | `diplomacy*` (7 files) | 4.1k | ai, defs, diplomacy, world |
  | events | `events`, `events_create`, `events_effects` | 2.5k | defs, situations, world |
  | fleet | `fleet*` (5 files) | 3.0k | defs, fleets, script, world |
  | general | `general`, `general_systems` | 2.3k | diplomacy, script, world |
  | objects + creation | `objects*` (5 files), `creation` | 1.7k | defs, script, world |
  | research + economy | `research`, `economy` | 2.3k | defs, economy, fleets, market, research, script, systems, traditions, world |
  | ideology | `ideology` (uncommitted on `script-coverage-46` at the survey) | 1.2k | script |

  `engine/script` (6.8k: creation, scripted effects the engine runs) is called by almost every area. Port it with the S core, or first in wave 3. Until an engine module is Rust, a Rust handler calls it through the bridge.
- **R windows:** about 60 windows, mostly as triples: `*_data.lua` reads the world, `*_commands.lua` sends commands, and a view. The Rust renderer (`sim/render/src/*.rs`) calls about 40 Lua modules through `mlua` `require`. Port each window's data and commands next to its `.rs` file once the engine modules it reads are Rust or reachable through the world API.
- **R leaves** (`gfx`, `gui`, `models`, `particles`, `portraits`, `texture_set`, `names`, `loctext`, `fonts`, `newgame_dlc`): they parse game files through `stellar.script.source`, so they need X2.

## 5. Porting guide

Stream P writes this section: how to port one phase or function, the registry, the world API,
the parity command, and a worked example.

## 6. Status

| Part | Session / branch | State |
|---|---|---|
| P platform and world | wave 1 | started |
| X pdxscript | wave 1 | started |
| D in-game DLL (design, core) | wave 1 | started |
| G modifier graph (`crates/stellar-graph`) | wave 1 (started early: self-contained) | started |

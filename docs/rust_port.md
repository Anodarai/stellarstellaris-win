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
| `lib/stellar-lua-pdxscript` (submodule) | 2.8k core (+14k oracle and tools) | Paradox script text to a tree, and back | none (the sim no longer loads it; the DLL still does) |
| `lib/lua_fnmatch`, `lib/lua_sigmatch`, `lib/luajit` (submodules) | bindings | Lua bindings to stellar-fnmatch (already a Rust crate: `lib/lua_fnmatch/lua_fnmatch/engine`) and to sigmatch; LuaJIT for the DLL | none |
| `tools/*.lua`, `sim/tools/*.lua`, `headless` (submodule, 4 files) | ~3k | probes, generators, benchmarks | the above |

These parts are already Rust: `sim/src` (6.5k: runtime, scheduler, store, workers, preemption,
VFS, saves, RNG, date) and `sim/render/src` (26k: the wgpu renderer, which reads Lua tables through
`mlua`). The DLL host is 6.1k lines of C++ (`src/dll`, `src/loader`, `src/proxy`, `src/hooking`).

The dependency graph is cyclic. `simscript.handlers` requires almost every engine module, and
almost every engine module requires `simscript.eval`. A module-by-module port with each module
standing alone is therefore impossible. The port goes **phase by phase over a shared world**.

## 2. Strategy: a strangler over the shared store

- **One world, shared by both languages.** The store world (the default) keeps the world in the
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
| ~~**D: the in-game DLL**~~ | **Dropped on 2026-12-09 by the user:** the port covers the alternative client (simulation, script engine, renderer) only. The in-game DLL (`src/`, the in-game parts of `lua/`, LuaJIT there) stays as it is. Its Rust core, already on `rust-port` (`crates/stellar-{injected,proxy,loader}`), is kept but not developed further; the dual `version.dll`/`winmm.dll` proxy (`05ce18b`) is not merged | – | – |
| **G: modifier graph** | `lua/stellar/graph` in Rust: used by the sim (`engine.modifiers`, `economy.world_source`) and the DLL | P, X | Opus |
| **S: script engine** | `simscript` eval, compile, scopes, events, db, the handler registry; then the handlers by area (one session per area) | P, X | Opus core, Sonnet high handlers |
| **E: engine modules** | per module, leaves first: defs, scriptstate, draws, leaders, traditions, situations, market, diplomacy, research, colonies, jobs, pops, economy, ethics, exploration, construction, first_contact, systems, fleets, ai, newgame, savegame, diff, interface | P, S core, G for the economy | Sonnet high; Opus for `fleets`, `ai`, `newgame` |
| **R: renderer logic** | `sim/render/lua`: leaves (gfx, gui, models, particles, portraits, texture_set, names, loctext, fonts) after X; windows after E | X; E | Sonnet high |
| **T: tools and teardown** | Port or drop `tools/*.lua` and `sim/tools/*.lua`; remove `mlua`, `sim/vendor/luajit-src`, the Lua submodules, `require.lua`, `table_sort.lua`; CI and packaging without the Lua trees | everything | Sonnet high |

| **L: localisation** | `crates/stellar-loc`: `engine/localisation.lua`, `render/loctext.lua` and `render/names.lua` (about 520 lines, no dependencies; used by the engine and about 25 renderer modules) | none | Sonnet high |
| **X2: script source** | `lua/stellar/script/source.lua` (693 lines; 85 `require`s in `sim/`): the game folder with the enabled mods over it, the override rules, inline scripts expanded, scripted triggers, effects and values instantiated. Built on `crates/pdxscript` and `sim/src/vfs.rs`. The in-game parts of `stellar.script` (`catalog`, `native`, `memory`, `shadow`, `loader`, `lexer`) belong to D | X | Sonnet high |

- **Wave 1:** P, X, D (design and core), and G (self-contained, so started early).
- **Wave 2:** X2, S core, the store world as the default (P), R leaves. (D's pieces were dropped with D.)
- **Scope:** the alternative client only. `lua/` keeps the in-game DLL's Lua; the client's own uses of it (`stellar.script.source`, done; `stellar.graph`, G) are what the port replaces there.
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

### Wave 4: the remaining handler areas (planned 2026-12-11)

Wave 3 left `engine/script` and the runtime, starbase, planet, fleet and diplomacy areas in Rust
(merged at `86ad2d5`; 180-day diff unchanged at 37,670 fields). Wave 4 ports the rest of
`sim/lua/simscript/handlers/`, so that the script core can become the default in wave 5.

**Paused on 2026-12-11 by the user** after #1 and #2 (merged at `03ed2d8`): the port had brought no
measurable speed gain, and parity work goes on in whichever language the code lives in. Start #3
onwards only when the user asks.

**At most two sessions at a time**, started in this order; the next one starts when one is merged:

| # | Session | Files | Lines | Notes |
|---|---|---|---|---|
| 1 | empire A | `empire`, `empire_triggers`, `empire_council` | 1.9k | |
| 2 | events | `events`, `events_create`, `events_effects` | 2.5k | event firing and delayed events: keep the draw order |
| 3 | empire B | `empire_effects`, `empire_species`, `empire_leaders`, `empire_pops` | 3.7k | calls ethics, newgame, pops, species_mod (still Lua) |
| 4 | general | `general`, `general_systems` | 2.3k | |
| 5 | objects + creation | `objects*` (5 files), `creation` | 1.8k | also fix `resolve.rs`'s `raw_get` of `ctx.created` (misses the `last_created_*` fallback) |
| 6 | research + economy | `research`, `economy` | 2.3k | |
| 7 | planet and runtime_hot | `planet*` to `AREAS` (delete the Lua), `runtime_hot`'s ten keywords | 3.3k | the engine/script readers they waited on are Rust now |

`ideology` is the user's own work on `script-coverage-46`: not in wave 4.

**Every session:**
- Branch from `rust-port`; commit on its own branch; don't push or merge (the coordinator merges).
- Install through `handlers::AREAS` (`package.preload`, in `handlers/init.lua`'s order), not
  `handlers::all()`, and delete the area's Lua. Use the shared helpers (`Sx::world`, `Sx::module`,
  `Sx::prev`, `Sx::lua_fn`, `Builder::value`, `Builder::trigger_value`, `ctx_opt`); don't add copies.
- A store block is `Value::Other` in Rust, though Lua's `type` calls it a table.
- Keep a keyword in Lua when its Rust version must call back into Lua readers and is slower (the
  `runtime_hot.lua` pattern), and say so in the status row.
- Gates: 40 days against the Lua goldens on both saves, with `--base script.core` and `--base none`;
  a probe that calls every registration on sampled objects, Lua build against Rust build (the 40
  days reach only a few keywords; see the wave-3 notes' `handler-probe`); the sim tests; 180-day
  timing, alternating, on a quiet machine.
- Lua bugs are kept for parity and listed as follow-ups.

**Wave 5 (after wave 4):** `script.core` out of `OPT_IN` once it is no slower, then `eval.lua`,
`compile.lua`, `events.lua`, `db` and `host` deleted; the E engine modules, leaves first (defs,
draws, leaders, traditions, situations, market).

## 5. Porting guide

How to move one phase, engine function or handler from Lua to Rust. The worked example is
`systems.count_down` (the daily countdowns of flags and timed modifiers), the first part ported:
`sim/src/engine/countdown.rs`.

### 5.1 The steps

1. **Find the seam.** A part is whatever the Lua reaches through one call: a phase
   (`engine.systems`' `P["daily.galaxy"]`), an engine function (`count_down(what, stores)`), a
   handler. Pick one whose inputs are the world and its arguments; what it reads of the remaining
   Lua's own tables it must reach through `Cx::lua_fn` (slow; keep it out of loops) or wait until
   that Lua is ported.
2. **Write the Rust** in `sim/src/engine/<module>.rs` (or `sim/src/script/...`), with the Lua
   file's header comment, and register it in that module's `register(r: &mut Registry)`, listed
   once in `sim/src/engine/mod.rs`:
   - `r.function(name, doc, |cx, args| ...)`: called with Lua values, returns Lua values. For what
     is quick: a lookup, a leaf computation.
   - `r.stepped(name, doc, |cx, args| Ok(Box::new(state)))`: anything that loops over many
     objects. Its state implements `Steps::step(&mut self, cx) -> Ok(done)`; see 5.5.
3. **Switch the Lua over**, where it defined or called its own version:
   ```lua
   local count_down = require("engine.rust").part("systems.count_down", function(what, stores)
       each_object(stores, what == "flags" and count_down_flags or count_down_modifiers)
   end)
   ```
   `rust.part(name, lua_fn)` returns the Rust function when `STELLAR_RUST` selects the part and the
   world is the store (the default; not `STELLAR_WORLD=table`), else `lua_fn`. For a phase, `rust.has(name)` says
   whether to call the Rust one.
4. **Prove it runs**: `run 2` with the store settings (5.6) prints the switch's line in
   `engine.report()`: `rust: STELLAR_RUST=all; parts: systems.count_down rust; Rust calls:
   systems.count_down 10`.
5. **Pass the gate** (5.4): `parity <save> <days> --rust <name>` must end with `PARITY:
   identical`. Run it over a month boundary (40 days) at least, and on a second save when the part
   is seasonal. Then sabotage it once (write a wrong value) and see the gate name the first
   differing day and line: a gate that cannot fail proves nothing.
6. **Measure** (5.7) and report the timings.
7. **Delete the Lua** once the gate passes, moving its notes into the Rust file's header, and
   record a golden side first for later runs (`--golden`, 5.4). Not yet possible while the table
   world is the default: see 5.9.
8. **Update the status table** (section 6).

### 5.2 The switch

- `STELLAR_RUST`, read once at load: unset, every Rust part but those in `rust.lua`'s `OPT_IN`
  (identical to the Lua but still slower: `script.core` until the handlers are Rust); `all`, every
  one (the gate's default); `none`, none; else a comma list of names, a name ending in `*` a prefix
  (`phase:daily.*`). A part leaves `OPT_IN` once the 180-day run is no slower with it.
- A Rust part is taken only in the store world (the default; not with `STELLAR_WORLD=table`),
  unless its Lua is gone (then it is always taken, and the table world runs without it).
- Names: an engine function by its module and name (`systems.count_down`), a phase as
  `phase:<kind>.<name>`, a handler as `trigger:<name>` / `effect:<name>` (stream S fixes these).
- `RUST.port[name] = { kind, call, doc }` on the Lua side; `RUST.port_calls()` counts calls per
  part; `rust.report()` (in `engine.report()`) says which side ran.

### 5.3 The world API (`sim/src/world`)

The same world the Lua reads, in the same memory: no copy. Types: `Block` (a block id), `Str` (an
interned string id; equal texts, equal ids), `Ent` (an entry index; it moves when its block grows),
`Value` (`Num`, `Text`, `Block` as read), `Token` (as written).

| Lua (`engine.world`) | Rust (`World`) |
|---|---|
| `world.field(obj, key)` | `field(obj, key) -> Option<Value>` (the number when the text reads as one, as the Lua does) |
| `world.path(obj, k1, k2)` | `path(obj, &[k1, k2])` |
| `world.fields`, `list`, `blocks`, `statements` | the same names |
| `world.set`, `append`, `insert`, `set_text`, `set_key`, `remove_value`, `remove_at` | `set`, `append`, `insert`, `set_text`, `set_key`, `remove_value`, `remove_pos` |
| `world.set_entry(b, e, v)` | `set_entry_text(e, &lua_tostring(v))` (5.8: text, not a number) |
| `world.remove_entry(b, e)` | `remove_entry(b, e)`, `remove_block_entry(b, child)` |
| `world.all(kind)`, `world.ids[name]` | `all(kind)`, `objects(kind)` / `store_objects(name)` (id and block, the engine's order) |
| `world.object(kind, id)` | `object(kind, id)` (a lookup by id text: not for hot loops) |
| `world.meta[key]` | `meta(key)` |
| `world.create`, `remove`, `ensure_store` | the same: they call the Lua side's (`engine.rust`'s `R.world`), which keeps `W.stores`/`W.ids` |
| `world.write()` | `write_world()` |
| `core.lua`'s `S.find`, `S.num`, `S.text`, ... | `find`, `num`, `txt`, `text_number`, `entries`, `at`, `count`, `key_is`, `kid` (a key's id, None when no string has that text: then no entry has it) |

`tests/world_api.rs` checks the API against the Lua on a loaded save: `tonumber` on every interned
string (70k), `number_text` and `tostring` on 56k doubles, every store's objects against
`W.ids`/`W.bids`, and the world's text, 49 MB, byte for byte.

How the two sides stay coherent (details in `sim/src/world/mod.rs`):

- **Allocation is shared.** The main Lua state's allocation cursors live in the store (`pdx_alloc`,
  its offset in `H.counters[63]`); Rust takes entries, blocks and index slots from the same chunks.
  So the same writes in the same order give the same ids, and the written world is the same.
- **The empty key index is shared** (`H.counters[62]`, tested as a mask).
- **Objects come from a registry in the store** (root 12): `world = <root>`, and per store
  `name = { holder ids bids }` in `W.ids`' order. `engine.store.world` keeps it in `add_store`,
  `create`, `remove`, `place` and `ensure_store`. Rust reads it, so walking a store costs no call
  into Lua.
- **The Lua's tables stay the truth for objects** while Lua remains: Rust creates and removes
  objects through the Lua side.

### 5.4 The parity gate (`sim/examples/parity.rs`)

```
sim\cargo_msvc.cmd build --release --example parity
parity <save.sav> <days> [--rust <names>] [--base <names>] [--out <dir>] [--no-daily] [--golden <dir>]
```

Each side is its own process (`parity --one`), the two at once: side a with
`STELLAR_RUST=none` (or `--base`), side b with `--rust` (default `all`). It sets
`STELLAR_WORLD=store`, `STELLAR_WORKERS=0` and, when unset, `STELLAR_STORE_SCALE=1`. It compares the
random draw count and a hash of `engine.world.write()` after every day, the phase errors' text,
and the gamestate written at the end (`save_text_at`) byte for byte. On a difference it runs both
sides again to the first differing day and prints the first differing line with its path of keys.
Exit code 0: identical.

What a pass looks like (the humanorder3 2200.01.01 save, 4.6.1 game files):

```
draws: a 403270, b 403270
days: 10 days, every day's draws and world equal
errors: 0 in each, the same
gamestate: identical, 49354633 bytes
PARITY: identical
```

and a fail (the countdown made to write `days - 2`):

```
days: first difference on day 1: draws ... world ... / ...
day 1: the world differs first at line ..., planets.planet.35.timed_modifier.items.[].days:
  a: days=7199
  b: days=7198
PARITY: DIFFERENT
```

`--golden <dir>` keeps side a's record (`a.days`, `a.errors`, `a.time`, `a.gamestate`, `a.meta`)
in `<dir>`: the first run records it, later runs with the same save, days and settings reuse it
instead of running side a. Record it with `--base none` while the Lua is still there, and keep it
for the part whose Lua you delete. A golden side cannot be rerun to the differing day, so a later
difference is localized by its day only; to see the line, run without `--golden` from a commit that
still has the Lua.

The Lua must be deterministic for the gate to mean anything. On this save, Lua against Lua: 10 days
(403,270 draws) identical; 40 days across a month (1,613,968 draws) identical once and a last digit
apart on day 30 another time (a stockpile: `pairs` order, 5.8), fixed in `c97df2c`. Since then the
countdowns in Rust against the Lua: 40 days, every day's world, the draws and the gamestate
(49,184,385 bytes) identical.

Golden records kept on this machine: `%LOCALAPPDATA%\stellarstellaris\parity\humanorder3_2200_10`
and `..._40` (the humanorder3 2200.01.01 save, 10 and 40 days, all Lua, after `c97df2c`). A golden
is only as good as the Lua it was recorded from: record it again after a change to the Lua that
changes results.

### 5.5 Slicing: a Rust part in pieces

The platform runs a phase as a Lua coroutine with a deadline (`Runtime::resume_phase`); the Lua
stops at `slice.check`/`slice.tick` or by the VM's count hook. Neither reaches into Rust: a hook
does not run inside a Rust function, and Rust cannot yield a coroutine from its own stack. So a
Rust part stops itself:

- `resume_phase` sets the same deadline for Rust (`port::slice::set_deadline`, a thread-local).
- A stepped part's loop asks `cx.check()` before each large object or `cx.tick()` before each small
  one (a clock read every 32 calls). Past the deadline it returns `Ok(false)` from `step`, its
  progress kept in its own fields (a cursor into the objects).
- The Lua side (`engine.rust`'s `stepped`) then calls `slice.pause(site)`, which yields the phase's
  coroutine only when `slice.sliced()`, and calls the next step when the platform resumes it.
- `may_pause`: a step may stop only when the Lua side can yield (the phase is running in pieces).
  Without it, a call from a whole tick, a tool or a test would loop for ever.
- Take what a step walks (`store_objects(name)`) at the start of the store, as the Lua's
  `ipairs(world.ids[name])` did, and keep it in the state.

mlua's async functions were considered and rejected: they need a coroutine driven by an
`AsyncThread`, and a plain `Runtime::phase` call outside a coroutine would break.

A library that stops by blocking inside a callback (stream G's `stellar_graph::Graph::set_yield`
assumes the phase runs on a thread or fiber of its own) does not fit this: nothing here can block a
Rust stack mid-call and resume it later. Wrap such a library's work in a stepped part whose steps
are pieces the library can return from (a node range, a pass), or give the whole engine one
thread per phase when the last Lua is gone (stream T decides).

### 5.6 Running it on Windows

- `STELLARIS_DIR=H:\SteamLibrary\steamapps\common\Stellaris`. The store world is the default;
  `STELLAR_WORLD=table` runs the table world (the Lua twins of the Rust parts that still have one).
- The store's capacities are the same on Windows as on Linux (`STELLAR_STORE_SCALE`, default 1):
  Windows commits them at once, about 2.9 GB of commit charge that takes no memory until touched.
  A quarter of them (the old Windows default) fills the index region while loading a 2200 save;
  the index region is 128M slots (512 MB) since a 2450 save (15.6M lines) did not fit in 32M or
  64M (a block's index takes 8-16 slots a key: cuckoo hashing at most a quarter full).
- Exploration's worker pool runs in the store world (a worker's store world attaches itself on
  first use). The gate still runs without workers (`STELLAR_WORKERS=0`): a pool takes countries
  in the order threads get there.
- A worktree needs the pdxscript submodule:
  `git -c protocol.file.allow=always submodule update --init --reference <main checkout>/lib/stellar-lua-pdxscript lib/stellar-lua-pdxscript`.
- `os.getenv` in LuaJIT reads the C runtime's copy of the environment, made at start-up:
  `std::env::set_var` in the same process does not reach the Lua. Set the variables for a child
  process (the gate and `tests/world_api.rs` do).
- The store run loads a 2200 save in about 6.6 s and runs about 0.6 s a day on a quiet machine.
- Tests that need the game pass without running when they find no save ("skipped: no Stellaris
  install or no save"): set `STELLAR_SAVE` to a save on Windows, or `world_api` checks nothing.
- A store block is a read-only handle, and the entries `ipairs` and `world.token_entry` give are
  views: write through the world's writers only. `list[#list + 1] = item` raises "'struct N'
  cannot be indexed with 'number'"; `e.value.text = x` or `t.value.quoted = true` on a view
  changes nothing, silently (a starbase's upgrade kept its old `level` that way). A quoted token
  is `world.set(obj, key, text, true)`; a list item `world.push`.
- Test on late saves too (`STELLAR_SAVE` to a 2258 or 2450 save): the 2200 saves did not show the
  index region filling or an id used again after its object was removed (`W.create` appended a
  second `125 = { }` after `125 = none`, and every lookup by key found the `none`).

### 5.7 What a call costs

Measured on this machine (`port.noop`, a part that does nothing, 1M calls from Lua, best of 5):

| Call | ns |
|---|---|
| a Lua function that does nothing (JIT-compiled) | 5.5 |
| a Rust function part, no arguments | 36 |
| the same with three numbers | 70 |
| the same with one string | 88 |

So a Rust part pays off for work over a loop, not for one call per object from a Lua loop: move
the loop into Rust with it. Strings cost most; pass a few names, not one per item.

The countdowns, 30 days of the humanorder3 save, `STELLAR_RUST=none` against `all`, two runs each
(each phase also does other work, the same in both):

| Phase | Lua, ms a day | Rust, ms a day |
|---|---|---|
| `daily.script_state_expiry` (the flags) | 7.3 / 7.6 | 3.8 / 3.8 |
| `daily.galaxy` (the other stores' timed modifiers) | 6.8 / 5.8 | 3.7 / 3.7 |
| `daily.colonies_parallel` (the planets' timed modifiers) | 9.2 / 10.4 | 7.7 / 7.9 |

About 8 ms a day saved of 650–700. The run's total moves by more than that between runs on the same
setting (19.2–21.2 s for 30 days), so it is not seen there.

### 5.8 Pitfalls

- **Text or number.** The Lua writes `tostring(x)` (`%.14g`) in some places and
  `world.number_text(x)` (`%d` or `%.5f`, the zeros dropped) in others, and passing a number to a
  writer makes a number token while passing a string makes a text token; the save writes the two
  differently. Use `lua_tostring` and `number_text` from `world::text` exactly where the Lua used
  `tostring` and `number_text`, and `set_entry_text` where the Lua passed text. The countdown writes
  `tostring(days - 1)` as text, because `world.set_entry` did.
- **`tonumber` is LuaJIT's.** `world.field` returns a number for any text `tonumber` reads: spaces
  around, a sign, `1.`, `.5`, `1e5`, hex (`0x1F`, `0x1.8p1`), binary (`0b101`), `inf`, `nan`. Use
  `lua_tonumber` (or `World::num_of`, cached per string), never Rust's `parse::<f64>`.
- **LuaJIT's `%f` is wrong for tiny numbers.** `string.format("%.5f", v)` writes garbage for many
  |v| below about 4.7e-153 (`1e-300` gives `828186723201256137.49931`); `number_text` writes the
  zero C writes. Game values that small would have to decay for thousands of steps; the gate would
  catch one.
- **Iteration order.** Walk objects in `W.ids` order (`store_objects`), not by id and not in the
  holder block's order (`place()` re-sorts by `id % gen`). Walk a block's entries in the Lua's
  order, backwards where the Lua went backwards (the countdown removes while walking).
- **Same allocation order.** Ids depend on the order of writes. A Rust port that writes the same
  values in another order (two passes where the Lua made one, a scratch block the Lua did not make)
  gives different block and entry ids, and the written world (which names some of them) differs.
- **Attached Lua tables.** A Lua module that built a block as a table and put it into the world
  keeps that table (`engine.store.engine_world`'s attached tables). A Rust write to that block is
  not seen through the table. Do not port a part that writes blocks a remaining Lua module holds
  that way; no check mode finds it yet, only the gate's results.
- **The Lua's marks.** `W.version` counts object creations and removals (`create`, `remove`,
  `place`); Rust's `create`/`remove` go through the Lua side, so it stays right. The live view's
  write marks (`engine.store.live`) are not set by Rust's block writes: call `touch(kind, id)` where
  the Lua's code marked the object.
- **Random draws** go through `cx.rand()` / `cx.skip(n)`: the same generator and position the Lua
  draws from (`RUST.rand()`), an error in a parallel phase. The draw count is part of the gate.
- **Errors as the Lua's.** Where the Lua would raise (a `timed_modifier` that is a token, indexed
  as a block), raise too: the phase errors are compared.
- **`pairs` order is random per process.** LuaJIT seeds its string hash from the OS at start-up
  (`LUAJIT_SECURITY_PRNG=1`), so `pairs` over string keys visits them in an order that changes from
  run to run (and over table keys by address). Where the Lua adds doubles in a `pairs` loop the sum's
  last digit can change between runs; a Rust port cannot match a random order. Before porting such
  code, make the Lua's order explicit (sort the keys, or follow the definitions' order) in its own
  commit, checked Lua against Lua over a month, as `c97df2c` did for the budget's balance.
- **A part is chosen once**, at the Lua module's load: a part selected by `STELLAR_RUST` cannot be
  switched mid-run.

### 5.9 Deleting the Lua

The store world is the default (2026-12-09): unset `STELLAR_WORLD` is the store, `table` opts out.
On humanorder3 2200.01.01, 180 days serial, the store world now takes 98.3 s of CPU against the
table world's 106.0 s (before: 131.2 s against 122.4 s; the "50 s against 28 s" of
docs/data_layer.md did not reproduce). What closed it: the store's reads make no garbage when a
trace does not compile (number arrays over the regions instead of FFI struct fields; a field read
interpreted 528 ns and 133 bytes, now 289 ns and none), `diplomacy.community` by its key, no
closures in hot functions, `path` without a table per call. `daily.colonies_serial` is now 36.0 s
in both worlds.

A part's Lua twin is deleted once its gate passes against a golden recorded with the Lua (5.4).
The countdowns' Lua is gone (`systems.lua`; their notes are in `countdown.rs`): 40 days against
the golden `humanorder3_2200_40_462` (4.6.2 game files), identical. A part without Lua always runs
in Rust; with `STELLAR_WORLD=table` it reads the store, not the tables, so the table world runs
without it (no countdowns there). The table world is kept only as a fallback for now.

Goldens depend on the game files: the 4.6.2 update (2026-12-09) changed day 1 (`free_housing`),
so the goldens recorded on 4.6.1 (`humanorder3_2200_10`, `_40`) are stale; use `_40_462`. It was
recorded again after `savegame.prepare` was fixed (the store world wrote the loaded save's `date`
and `random_count` into the head); `_40_462_stalehead` is the earlier one, the countdowns' gate.

`sim/tests/*.rs` in the store world (with `STELLAR_SAVE` set to the 2200 save; the default 2210
autosave is not on every machine): all pass but `savefmt::a_save_the_game_wrote_is_written_back_as_the_game_wrote_it`
(4,921 of 3.2 million lines in another layout, the same in the table world) and, in the library,
`vfs::tests::mounts_override_replace_and_sort` (NTFS) and the two `preempt` slice tests, whose
1.5 ms limit a busy machine misses (slices of 1.6-4.1 ms seen).

## 6. Status

Branch `rust-port` (local only, never pushed) collects the finished parts.

| Part | Session / branch | State |
|---|---|---|
| P platform and world | `claude/rust-port-platform-a7719c` | done: world API (`sim/src/world`, `tests/world_api.rs`), switch (`sim/src/port`, `engine/rust.lua`), parity gate with goldens (`examples/parity.rs`), slicing for Rust parts, countdowns in Rust (40 days identical). Task 2: the store world is the default and 7% faster than the table world serially; exploration's workers run in it; the countdowns' Lua is deleted (5.9) |
| X pdxscript (`crates/pdxscript`) | `claude/rust-port-pdxscript-4e87d0`, merged | done: 0 differences from the Lua on fuzz, 5,008 game files (60.6 MB) and 18 saves (2.1 GB); 13-26x faster. Not ported: the reader's `inline_script` callback (X2 takes it) |
| G modifier graph (`crates/stellar-graph`) | `claude/rust-port-graph-8d0e91`, merged | done: bit-identical to LuaJIT in 4 oracles (23M values), the same 46,918 modifier types on 4.6.1, faster on every bench phase. Its `set_yield` blocks inside a callback; the sim's Rust parts stop by returning (5.5), so wiring it needs steps or a thread of its own. **Wiring waits on S core** (looked at 2026-12-09): the client reaches the graph through `engine.modifiers.incremental` (two trees, `h.values`/`h.parents`/`h.children`, `tree.owner`, `each_pending`/`peek`/`alive`, budgeted `mark`/`run`), whose parts come from `engine.modifiers` (2.5k lines evaluating script triggers per holder), and through `economy.lua`'s per-unit `cats:get`/`cats:chain` (`stellar.graph.economy.categories`, trigger blocks kept as Lua trees). Adapters over userdata would add a boundary call per read and be thrown away; port the monthly modifier phase whole (`modifiers`, `structure`, `incremental`, `world`, `world_source`, `check`) once S core's Rust evaluator exists, and the categories with the economy module (E). The graph's budgeted `mark`/`run` already return between pieces, so slicing needs nothing new |
| L localisation (`crates/stellar-loc`) | coordinator, `rust-port-loc`, merged | done and wired: `sim/src/loc.rs` serves `engine.localisation`, `render.loctext` and `render.names` from the crate (`package.preload`); the three Lua modules (520 lines) are deleted. 0 differences against them in one VM on all 155,266 keys; load 0.15 s against 0.54 s; `has` costs about 0.5 us a call (the Lua-to-Rust boundary) |
| newgame geometry (`crates/stellar-newgame`) | coordinator, `rust-port-newgame-geom` and `rust-port-newgame-wire`, merged | done and wired: `sim/src/newgame.rs` serves `engine.newgame.triangle` and `.delaunay`, the Lua is deleted; 0 differences on 52 + 195 point sets, relax bit for bit, new games (tiny, medium, huge) byte-identical; sorting is the shared `crates/stellar-luasort` |
| newgame galaxy and lanes (`crates/stellar-newgame`) | coordinator, `rust-port-newgame-galaxy`, merged | done and wired: `sim/src/newgame_galaxy.rs` serves `engine.newgame.galaxy` and `.lanes` (996 lines of Lua deleted); 16 new games over every shape and size byte-identical; draws go through the Lua streams until `newgame/init.lua` is Rust. Left in `newgame/`: `init`, `empires`, `systems`, `planetgen`, `save`, `scenario`, `post`, `rng`, `fixed` (script-heavy: after S) |
| S script core (`sim/src/script`) | `claude/infallible-sammet-20e623` | core done, **slower until the handlers move**: eval.lua's walker (triggers, values, effects, scope chains, iterators, scripted triggers/effects, flags, `mathexpr`) is the part `script.core`, installed where compile.lua installs; every handler stays in Lua behind the fallback except eval.lua's most called (`and`/`or`/`not`/`nor`/`nand`/`hidden_trigger`/`exists`/`is_same_value`/`has_global_flag`/`has_modifier`/`custom_tooltip`/`always`, `hidden_effect` and the no-op effects). Gate: humanorder3 2200.01.01, 40 days, every day's world and 1,613,968 draws equal, gamestate identical. Timing, 10 days (2 runs each, store world, serial): phases 4.2-4.4 s Lua (compiled) against 5.2-6.1 s Rust core; `colonies_serial` 142-143 against 194-212 ms a day, `countries_serial` 44-47 against 78-86, `micro.update` 8.1-9.0 against 8.0-8.8 ms a tick; the 40-day gate's days 565 against 650 ms. The cost is the boundary: in 10 days 1.2M calls from Rust into Lua handlers, links, lists and property triggers (the most called triggers among them `handlers/runtime.lua`'s `is_country_type`, `has_ethic`, `has_trait`, `is_ai`, about 300k, which chain through economy's and the property triggers' Lua), 555k calls into Rust from Lua and 406k ctx tables made for them. Lowered blocks hold no mlua handles (mlua has room for about 8,000 live ones: DESIGN.md section 3). Not done: db, events and host (still Lua), `STELLAR_SCRIPT_CHECK`, trigger_value / value_op registrations. Next: `engine/script` and `handlers/runtime` (wave 3), which is where the speed comes from |
| S planet handlers (`sim/src/script/handlers/planet.rs`, `planet/`) | `claude/stoic-dijkstra-607979` | done, installed with `script.core` (so opt-in with it): every TRIG (70), EFF (60), LINKS (13) and LISTS (8) entry of `handlers/planet.lua`, `planet_triggers.lua` and `planet_effects.lua`. Gate (`--base script.core`, 40 days): identical on humanorder3 2200.01.01 (1,613,851 draws) and humanorder4 2200.07.01 (1,742,169); `owned_pop_group` sabotaged fails it on day 30. Those days run only about a dozen of the handlers, so every key was also called directly, with the game files' own uses and chains that set up what an effect needs, on 93 objects of both saves: about 17,900 results, draws and the world afterwards the same (54 of the 60 effects wrote something). Timing, 30 days, 2 runs each: 17.9 and 18.8 s with `script.core` alone, 17.3 and 18.4 s with these. Stays in Lua: the three files (the default run and the table world use them), their 15 TVAL entries and `AMOUNTS.owned_workforce` (the registry has no values), the terraform links' reader (a Lua chunk in `effects.rs`); writes go through `engine.world`'s writers. For other areas: `Sx::world()`, `Sx::module(name)`, and a link or list shim now takes no ctx (the Lua calls `LINKS.planet(cur)`). The Lua's `pairs` loops in the effects were put in key order first (`c90c5ae`) |
| S fleet handlers (`sim/src/script/handlers/fleet.rs`, `fleet/`) | `claude/angry-grothendieck-ab3ad1` | done, Rust only: all 163 entries (11 lists, 13 links, 53 triggers, 80 effects, 5 values, 1 amount) of the five `handlers/fleet*.lua`, which are deleted. They run with or without `script.core` through the `handlers::AREAS` preload. Gate against goldens recorded with the Lua: 40 days identical on humanorder3 2200.01.01 and humanorder4 2200.07.01, with `--base script.core` and `--base none`; an inverted `has_citizenship_rights` fails it on day 1. The 40 days call only 6 of the keywords, so a probe also ran every list, link, trigger and value on about 700 objects around 105 effects, Lua against Rust: world byte-identical, the only differing output the text of `create_ship_design`'s error without `script.core` (it fails in the engine's Lua on both sides). Timing (July save, a call of `eval.trigger`): with `script.core` most are about as fast as the Lua handlers; those that call back into Lua are slower (`has_citizenship_rights` 1.8 against 0.8 us, `any_system_ship_colony` 23 against 17). Without it (the default) every call now crosses into Rust: 0.4-1.6 us more a call (`has_role` 1.0 against 0.5 us, `has_citizenship_rights` 1.8 against 0.2), `any_system_ship_colony` 22 against 14 us; at about 850 fleet keyword calls a day that is about 1 ms a day. Helpers are the area's own (`Fx`); nothing added to `Sx` |
| S handlers: starbase (`sim/src/script/handlers/starbase.rs`) | `claude/hungry-tesla-f268a2` | done: `handlers/starbase.lua` (1,916 lines, 150 registrations) in Rust and deleted. An area without Lua is listed in `handlers::AREAS` and installed through `package.preload` at its file's old place in `handlers/init.lua`, with `script.core` or without it; the table world runs without it. Gate identical over 40 days on humanorder3 2200.01.01 (core on and off) and humanorder4 2200.07.01. Those days reach only about 10 of the handlers, so every registration was also compared with the Lua, in two runs of one script (statements from the game's files, hand-written ones for the keywords vanilla never uses, objects of 15 scope kinds): on humanorder4 2201.01.01 (29,864 lines) and a 2429 save (31,500 lines) every result, engine command and the world written afterwards are identical. 180 days with `STELLAR_RUST=all`: 1,879,549 fields equal, 37,717 differ, 40 effects, the same with this area in Lua; 138.6, 140.7 and 130.9 s against 137.0 and 139.9 s with the Lua, one binary. Test: `sim/tests/script_starbase.rs`. For the other areas: `Sx::world`, `prev`, `module`, `mcall`, `eval_trigger` / `eval_effect` / `eval_value` / `eval_resolve`; `Builder::value`, `value_absent`, `link_over`, `setup` |
| S handlers: diplomacy (`sim/src/script/handlers/diplomacy.rs`, `diplomacy/`) | `claude/lucid-carson-7d6619` | done, Rust only: all 311 registrations (162 triggers, 79 effects, 8 links, 13 lists, 3 values, 46 trigger values) of the seven `handlers/diplomacy*.lua`, which are deleted; installed through `handlers::AREAS`, with `script.core` or without it. `engine.diplomacy` stays Lua, called by name. Gate against goldens recorded with the Lua: 40 days identical on humanorder3 2200.01.01 (1,613,851 draws) and humanorder4 2200.07.01 (1,742,169), with `--base script.core` and `--base none`; an inverted `is_at_war` fails it on day 1. Every key was also called directly, Lua against Rust, on 52 objects of the July save after building contacts, a war, a federation, a subject, pacts, rivals, attitudes, resolutions and a spy network: 18,503 results and the world afterwards identical (136 of the 162 triggers answered both yes and no); the one differing text is the error of `set_diplomacy_action_setting`. One change in behaviour: a term value's `activate_effect` is not run again while it runs (`specialist_none`'s is `convert_to_specialist = none`; the Lua recursed until a stack overflow that a pcall caught, and with `script.core` that ended the process). Lua bugs kept: `set_diplomacy_action_setting` raises when the action has no entry yet, `is_alliance_fleet` raises when the first ship's design cannot be read. Timing (July save, 30 days, runs alternating): without `script.core` 24.8 s with the Lua and 24.9 s with these (4 runs each); with it 30.5 and 32.3 s (8 each, single runs between 24 and 39 s on a busy machine, so no difference is resolved). A profile of those days has 21,000 calls into these handlers taking 89 ms, about 3 ms a day. A call of `eval.trigger` without `script.core` now crosses into Rust: most cheap triggers take 1-2.6 us against 0.1-0.95 us (`is_at_war` 1.25 against 0.30), `relative_power` 6.9 against 16.6, `has_intel_level` 5.6 against 1.8 (the Lua cached intel levels, the Rust does not). New in the shared code: `Sx::lua_fn` (a Lua chunk compiled once), `Handler::TriggerValue` and `Builder::trigger_value` (`eval.TRIGGER_VALUES`). `handlers/runtime.lua` defines some of the same keywords and loads first, so its port must be an area too (installed in load order), not part of `handlers::all()`. Test: `sim/tests/script_diplomacy.rs` |
| S handlers: runtime (`sim/src/script/handlers/runtime.rs`, `runtime/`) | `claude/gifted-galileo-54f2b0` | done: `handlers/runtime.lua` (2,667 lines, 234 registrations: 169 triggers, 11 links, 17 lists, 37 values) is deleted; installed through `handlers::AREAS`, before diplomacy, whose keywords of the same name win. **Ten keywords stay Lua** (`handlers/runtime_hot.lua`, loaded by the area: `is_country_type`, `is_ai`, `has_ethic`, `has_trait`, `is_planet_class`, `has_component`, `has_active_building`, `is_inside_storm`, `is_nomadic`, `has_covenant`; about 90% of the area's calls): in Rust each call crossed back into the Lua readers (0.1-1.3 us became 1-8 us) and a 180-day run was 4-12% slower. Port them with `engine/script/runtime.lua` and `E.get` / `E.has`. Gate: 40 days identical on humanorder3 2200.01.01 and humanorder4 2200.07.01, with `--base script.core` and `--base none`; it caught the one bug on day 1. All 234 were also compared with the Lua side by side (795,600 calls on humanorder4, and a 2450 save): no differences. 180 days from humanorder4 2200.07.01, one binary, two rounds, this area in Rust against Lua: default 110.6 and 107.6 s against 106.9 and 105.3; `none` 103.3 and 105.0 against 106.2 (the other Lua run was disturbed); same result in every run, no difference above the machine's noise. `script.core` **stays in `OPT_IN`**: `all` took 124.1 s against the default's 110.6. Test: `sim/tests/script_runtime.rs`. For the other areas: a store world block is `Value::Other`, not `Value::Table` (Lua's `type` calls it a table); `eval.TVAL` is read through its `__index` (`value.rs`, fixed here). No new shared helpers |
| S handlers: events (`sim/src/script/handlers/events.rs`, `events/`) | `claude/wave4-events-43349a` | done, Rust only: all 149 registrations (54 triggers, 58 effects, 6 links, 10 lists, 21 values) of `handlers/events.lua`, `events_effects.lua` and `events_create.lua` (2.5k lines), which are deleted; installed through `handlers::AREAS` at `events`' place in `init.lua`'s order, with `script.core` or without it. Reads go to the store in Rust; **every write goes through `engine.world`'s Lua writers** (through `engine/script/lw.rs`), so blocks built and attached by `world.create` allocate in the Lua's order and keep the store world's quirks; the area keeps its own `Lw` in Lua app data, so no shared file changed. `bypass_event` / `pop_faction_event` still call `eval.fire_event_effect` (Lua, until wave 5). Gate against the goldens recorded with the Lua at `a05a230` (side a `--base none`): 40 days identical on humanorder3 2200.01.01 (1,613,851 draws, 49,176,972 bytes) and humanorder4 2200.07.01 (1,742,169, 47,164,604), side b `--rust all` and `--rust none`. The 40 days reach only the `astral_rift` link, `acquired_specimen_count` and `has_astral_rift`; `acquired_specimen_count` made 5 too high fails the gate on day 1 (a sabotaged `num_cosmic_storms` did not, as nothing reaches it). Every registration was also called directly, Lua build (`8e044dc`) against this one, on 96 objects of both saves (countries, planets, systems, fleets, ships, starbases, leaders, sites, situations, storm fields, and the missions, exhibits, storms and rifts the effects make), reads before and after 259 effect lines (uses found in the game files, and plain ones for keys without a use): 14,277 results, the write log and the world afterwards identical, with `script.core` and without (25 of 54 triggers answered both yes and no, 36 of 58 effects wrote; the saves have no specimens, relics or patrons). Timing: 180 days from humanorder4 2200.07.01, default parts, three rounds alternating the Lua build (`8e044dc`) and this one: 109.9, 111.5, 104.6 s against 109.2, 111.4, 101.9 s, no slowdown (another session may have been running on the machine; every round moved together). Lua bug kept: `create_cosmic_storm` and `spawn_astral_rift` raise in the store world when the save has no storms or rifts (`store/world.lua:552`: the nested store is never registered), so neither can make the first one there; `reset_event_chain_counter`'s `event_chain = <token>` with no other parameter is not mirrored. `has_astral_rift`, `can_have_first_contact_site_with` and the `trigger:<name>` values call the Rust link, list and value directly instead of `LINKS[...]` / `TRIG[...]` at call time (nothing overrides them). Test: `sim/tests/script_events.rs` |
| S handlers: empire A (`sim/src/script/handlers/empire.rs`, `empire/`) | `claude/wave4-empire-a-90a1a0` | done: `handlers/empire.lua`'s lists (7) and links (11), `empire_triggers.lua` (76 triggers, 42 TVAL entries) and `empire_council.lua` (12 effects) in Rust; the three files are deleted; installed as area `empire` through `handlers::AREAS`, with `script.core` or without it. Empire B (`empire_effects`, `empire_pops`, `empire_leaders`, `empire_species`) stays Lua: the helper table `H` that empire.lua passed it is now `handlers/empire_shared.lua` (no registrations), which the area's setup loads and hands to the four files after its own registrations (no key overlaps); `last_changed_policy` reads `H.last_policy` through the Lua registry (`simscript.empire.H`). Delete `empire_shared.lua` with empire B. Gate against goldens recorded with the Lua (`empire_{h3,h4}_40_{none,core}`): 40 days identical on humanorder3 2200.01.01 (1,613,851 draws) and humanorder4 2200.07.01 (1,742,169), `--base none` and `--base script.core`. **The gate hardly reaches this area**: those 40 days call only `has_faction_with_ethic` (175 times, always false) and the `pop_faction` link; every numeric trigger off by one and even every handler failing left it identical, `has_faction_with_ethic` forced true fails it on day 1. So a probe ran every list and link (74 scopes, 3 froms), 456 trigger statements with their TVALs and about 150 council and free-migration effects, the old Lua re-installed over the Rust against the Rust, on both saves (and humanorder4 without `script.core`): every result, value, draw, `stats.script` count and the world afterwards identical; 249 statements true somewhere, 0 errors; an inverted `is_robot_pop` changed 12 lines. Timing, 180 days from humanorder4 2200.07.01, default switch, alternating: Lua 114.1 and 110.1 s, Rust 111.6 and 109.7 s (no difference resolved). `cargo test --release` all pass. Lua bugs kept: `define(group, key)` looks for the group inside each defines definition (so it probably always gives the default); `agenda_cost` evaluates the cost in `S("country", 0)`; the council effects without a `galactic_community` block error (kept through a Lua copy of that path) |
| D in-game DLL | `claude/rust-port-dll-b79f83` | **dropped** (out of scope, see section 4); the core merged earlier stays in `crates/` |
| E engine/script (`sim/src/engine/script`) | `claude/beautiful-varahamihira-18fded` | done, Rust only: the 11 `lua/engine/script/*.lua` (6.8k lines: `scope_random`, `runtime`, `event_save`, `objects` and its six domains, `creation`) are Rust, served through `package.preload` under their old names; the Lua is deleted. Each module keeps its exported functions and its fields (`stats`, `errors`, `defer`, `modifiers_changed`, ... stay Lua tables that other Lua reads and writes) and registers the same appliers in `engine.systems.effects`. Reads of store blocks are Rust (`lw.rs`); writes go through `engine.world`'s Lua writers, with entries passed by the positions the Lua's views had, so store-world quirks stay. Gate against goldens recorded with the Lua at `a05a230` (`escript_h3_40_a05a230`, `escript_h4_40_a05a230`, `--rust all`): 40 days identical on humanorder3 2200.01.01 (1,613,851 draws, 49,176,972 bytes) and humanorder4 2200.07.01 (1,742,169 draws, 47,164,604 bytes). New games byte-identical, Lua against Rust: tiny (day 0, store and table world) and small (30 days). The appliers those runs do not reach were called by chunks (`sim/tools/escript_ab/*.lua` with `examples/escript_ab.rs`: fleets, starbase, colony, creation; valid and invalid calls, every export) on a new game and on humanorder4 2201.01.01: every result, report and the gamestate identical. Timing, 180 days from humanorder4 2200.07.01 (`diff` to 2201.01.01), alternating, quiet machine: Lua 104.0, 97.6, 98.6 s (CPU 136.1, 131.0, 130.5), Rust 102.5, 100.6, 97.8 s (CPU 133.5, 132.0, 128.9): no difference resolved. Lua bugs kept: `objects_leaders` appends with `list[#list + 1]` to a store handle (8 caught errors "'struct N' cannot be indexed with 'number'" in each new game); `objects_starbase`'s `remove_field` leaves a store handle's tokens (`upgrade`, `linked_to`, `closed_borders` stay), and so does `clear_blockers` (`swap_type` stays); `aura_holder` / `create_nebula` raise unless the save already has the holder; `remove_starbase_item` with several matches removes by stale positions |
| E scriptstate (`sim/src/engine/scriptstate.rs`) | coordinator, on `rust-port` | done, **opt-in** (`OPT_IN`): `engine/scriptstate.lua`'s store (`has_flag`, `set_flag`, `remove_flag`, `getvar`, `setvar` on the world's `flags` and `variables`) as five parts; the Lua stays for the table world. Gate identical over 40 days on humanorder3 2200.01.01 (1,613,849 draws) and humanorder4 2200.07.01; a sabotaged flag date fails it on day 1. The gate found `clear_variable` writing `name = nil` into the save (setvar of nil): `nil` now removes the variable, in both. 6% slower over 30 days serially (13.3-14.4 s against 12.6-13.2 s): 522k `has_flag` calls a month from Lua, each a boundary crossing and an object found by its id's text. Leaves `OPT_IN` when the script core calls it from Rust (`Sx::has_flag` still goes through `eval.store`) |
| E yearly cleanup (`sim/src/engine/yearly_cleanup.rs`) | coordinator, on `rust-port` | ship designs done, Rust only (no Lua twin, so the parity gate cannot compare sides: checked against the game's 2201.01.01 save instead, 839 designs only ours down to 5). `ClearInvalidFleetDesigns` not modelled yet |
| shared sort (`crates/stellar-luasort`) | coordinator, on `rust-port` | done: LuaJIT's `table.sort`, moved out of G and newgame; both crates' oracles still identical with it |
| R leaves (`crates/stellar-render-data`) | `claude/rust-port-r-leaves-1f32b0` | done and wired: `render.gfx`, `models`, `particles`, `portraits`, `newgame_dlc` and `texture_set` are served from the crate (`stellar_render_data::lua::register`, `package.preload`, called in `gui::install`); the six Lua modules (about 2,400 lines) are deleted. Oracles against the Lua on the 4.6.2 files, all 0 differences: gfx 9,612 sprites + 484,665 `get` calls; models 8,226 entities, 2,912 meshes, 1,340 animations; particles 1,742 effects; portraits 449,607 results (leader, ruler, species, inset, element, icon, put, card); newgame_dlc 883,524 evals; texture_set `world` 2,401 lines over a stand-in world and `gui` 7,228. The renderer's menu, select-empire, creator and game-setup screens are byte-identical PNGs with the Lua and with the Rust modules. Cold load of gfx + models + particles + portraits: 0.76-0.93 s against 1.22-2.26 s (tables included). Gate without Lua: `tests/golden.rs` (digests; frozen from the oracle's gate commit d1c1f8b). Not slower anywhere except `newgame_dlc.eval` from Lua (4.5 vs 0.5 microseconds a call: a Lua tree walked through mlua; a few dozen calls per new-game screen) and `gfx.get`, which stays four lines of Lua (0.26 vs 1.03 microseconds a call over mlua). `fonts` had no Lua module: the font table is in `render.gfx`, the bitmap loader was already Rust (`sim/render/src/font.rs`). Not ported (no callers): `models.scan`, `models.planet_entity`. What stays Lua: the windows that read these tables (`gui.lua`, `windows/*`), `texture_set.world`'s calls to `engine.world` and `render.system`, and `RENDER_GFX` / `RENDER_MODELS` as real Lua tables (Lua writes into them). |
| X2 script source (`crates/stellar-script-source`, `crates/stellar-vfs`) | `claude/unruffled-snyder-73f6eb`, merged | done: `lua/stellar/script/source.lua` in Rust, 0 differences on vanilla, 15 launcher mods and 113 workshop mods; 4.5x faster on vanilla (1.23 s against 5.60 s). `sim/src/vfs.rs` now re-exports `stellar-vfs`. Wired by the next row |
| X2 wiring (`sim/src/script_source`) | `claude/rust-port-wire-source-cc4b41` | done: `require("pdxscript")` (`parse`, `write`, `unescape`) and `require("stellar.script.source")` come from Rust through `package.preload`, trees as real Lua tables (callers mutate them and use `ipairs`/`pairs`); `expand`, `definitions` and `instantiate` run on those tables. Same-VM gate against the Lua copies (`sim/examples/script_gate.rs`, `sim/tools/script_gate.lua`; runnable at commit be9ad41, the last with the Lua copies): 0 differences in 331,949 checks on vanilla and 333,576 with the 15 launcher mods (parse trees of 5,012 files, writes, expand, definitions, instances); parse 1.69 s Lua against 1.43 s Rust (1.2x: building the tables, not parsing, dominates), definitions 0.62 s against 0.52 s. 40-day parity against the 4.6.2 golden: identical (49,184,392 bytes, 1,613,968 draws). 180 days from the 2200 save, same machine back to back: 79.0 s Lua, 79.5 s Rust; load 6.7 s against 5.6 s. `lua/stellar/script/source.lua` is deleted, so the in-game DLL's Lua (`lua/init.lua`, `script/shadow.lua`) and the standalone LuaJIT tools that required it no longer load until they move; the submodule `lib/stellar-lua-pdxscript` stays for the DLL. Plain mode (a game directory string without the shared VFS) is gone. Test: `sim/tests/script_modules.rs` |

The sim uses `pdxscript`, `stellar-script-source`, `stellar-vfs`, `stellar-loc`, `stellar-newgame` and `stellar-luasort` (see the rows above), the renderer `stellar-render-data`; the DLL none, and there is no Cargo workspace:
each crate has its own target directory, and `pdxscript` and `stellar-graph` declare an empty
`[workspace]` to strip when they join one.

Known before the port, not caused by it: `vfs::tests::mounts_override_replace_and_sort` fails on
Windows (it writes `A.txt` and `a.txt`, one file there).

## 7. Parity with the official game

Once the port is done, the work moves on to parity with the game itself, measured with
`sim/examples/diff.rs`: it loads one of the game's saves, runs N days and compares the world field by
field with a later save of the same game.

**Baseline, 2026-12-09 (`rust-port` at `638c177`):**
- **Input:** `humanorder4`, `autosave_2200.07.01.sav` run 180 days against the game's
  `autosave_2201.01.01.sav`. The command, from `sim` (in PowerShell, with `CARGO_TARGET_DIR` and
  `STELLARIS_DIR` set as in 5.6):
  `cargo_msvc.cmd run --release -j 1 --example diff -- <2200.07.01.sav> <2201.01.01.sav> 25`.
- **Caveats:** the saves were written by 4.6.0, while the game files read are 4.6.2's. The player's
  orders between the two saves are not in them, so the player's country drifts on its own.
- **Result:** 1,868,531 fields equal and 48,353 differ (**97.5%**) in the 41 stores; 180 days in
  101.9 s, no phase errors. The random stream drew 7,895,982 times; the game drew 7,955,579 (the
  second save's position less the first's), 0.75% more.
- **Exact:** 22 stores, among them ambient objects, buildings, districts, megastructures, sectors,
  species, zones and patron relations, plus deposits, planets and construction queues at 99.9%.
- **Worst stores:**

  | Store | Equal | Most frequent differences |
  |---|---|---|
  | `construction.item_mgr.items` | 69.4% | items the game started or finished and we did not (8 only here, 25 only there) |
  | `colony` | 84.7% | monthly growth data, `employable_pops`, `pop_jobs` |
  | `pop_groups` | 89.0% | `ethos.pops`, `crime`, `housing_usage` / `month_start_size` |
  | `situations` | 90.7% | |
  | `fleet` | 92.8% | `movement_manager.last_ftl_jump`, path nodes (65 fleets only here, 25 only there) |
  | `pop_jobs` | 93.7% | `bonus_workforce`, `workforce`, `workforce_limit` |
  | `ships` | 94.5% | rotation, heading and target coordinates |
  | `country` | 97.5% | `ai.strategy.value`, `highest_intel_level`, `sensor_range_fleets`, `hyperlane_systems` |
  | `ship_design` | 100% of shared fields | 839 designs only here (the AI makes designs the game does not keep) |
  | `leaders` | 99.1% | 71 only here |

- **What the run reports as missing:**
  - **Phases not modelled:** `daily.modifiers_1`, `daily.modifiers_2`, `daily.leaders`, `yearly.cleanup`.
  - **Effects not applied:** `set_owner` (72).
  - **Reads the save does not answer:** `modifier` 949, `leader.has_valid_civic` 576, `planet.owner`
    500, `country.leader_class` 216, `leader.has_origin`, `country.is_ruler`, `leader.has_owner` (72 each).
  - **Not modelled:** technology completion and the AI's next pick, special project completion,
    leader level-ups (no traits offered), colony ship construction.
  - **Errors:** `engine/script/creation.lua:850`, "'struct 191' cannot be indexed with 'number'"
    (twice), which also cut short the rest of those events' effects (174 applied, against 193 in the
    table world).
- **After the fix** (writes to world lists through `world.push`: `creation.lua`'s timeline events
  and stored research points, `systems.lua`'s timed modifiers; checked in `tests/world_api.rs`):
  no errors, 193 effects applied, 1,868,576 fields equal and 48,308 differ (97.5%), 95.5 s. The
  table world gives the same draws and 1,868,205 / 48,698 in 153.5 s.
- **After merging S core, wire-source and R leaves** (`42feab6`): the same fields equal, draws and
  effects; 112.1 s with `script.core` (then the default) against 97.6 s without it, so it is opt-in
  (`OPT_IN` in `engine/rust.lua`) until the handlers are Rust.
- **Tests on this save** (`STELLAR_SAVE` set; they skip without one): `savefmt`'s round trip found
  the Rust `pdxscript.write` failing on a block of many `key = { }` children (fixed, `4edc6dc`).
  `world.rs` expects over 100 owned systems (its 2210 save); this one has 82, in both worlds.
- **Saves as the game writes them** (`savefmt` on five saves, 4.6.0 and 4.5.x, 2200 to 2450):
  4.6's layouts added to `savegame.lua` (an empty line before each block of `deeds`,
  `storm_influence_groups`, `completed_callings`, `unlocked_active_accords`; after `attunement`
  blocks and a patron relation's `position`; `species_information`'s keys after the first at the
  start of the line; two more `NO_SPACE` lists) and the 4.6 meta (`mods`; an observer's empty
  portrait, flag and zeros): 0.023-0.076% of lines in another layout (5,754 lines before on the
  2200 save). The 2300.01.01 save's meta is the game's empty one although its `player` names
  country 0 (a benchmark save; nothing in the gamestate says why), so its meta check fails; the
  2450.01.01 save's meta is the same empty one.
- **More layouts** (the 2200.07.01 save's gamestate is now written back byte for byte): a fleet
  action script's effect blocks followed by an empty line (`find_planet`, `wait` inside a
  `repeat`'s or `find_planet`'s `data`, not the `found_planet` parameter), a starbase's `modules`
  and `buildings` on one line, `control_groups` without the ` ` line, the shroud module's
  `last_month_attunement_offset` followed by an empty line, `stored_techpoints_for_tech` indented
  twice, the name database's lists with every key at column 0, and quoted keys broken before `=`
  in `saved_leaders`, `culled_dna_list` and `rarity`. Lines in another layout: 2200.07.01 0 (was
  1,233), 2258 0.018%, 2300 0.023%, 2450 0.022%.
- **Late saves** (2258, 2300, 2450): they did not load (the store's index region, raised) and a
  month of the 2258 save stopped every day in exploration (country 125, destroyed and its id given
  to a new country: `W.create` now takes the `none` slot back); the 31 days now run without
  errors, `daily.countries_parallel` 0.67 s a day instead of 8.4 s.
- **Quoted values** (`world.set(obj, key, value, quoted)`, about 21 sites that marked a view's
  entry quoted after writing it, among them the starbase upgrade's `level` and `ship_size`): the
  180-day diff is unchanged (1,868,576 / 48,308, 193 effects, 95.4 s), and every sim test passes
  but `world.rs`'s threshold above.
- **A country owns itself** (`CCountry::GetOwnerID` returns its own id): the `owner` link gave
  nothing from a country, so `has_councilor` (`exists = owner`) failed everywhere and paragon.605
  made the four gestalt nodes again every month (72 `create_leader`, `set_council_position` and
  `set_owner`; the game's 2201 save has its 28 from 2200.01.01 only). Leaders' `set_owner` now has
  an applier (`CLeader::SetOwner`: out of the old owner's `owned_leaders`, appended to the new).
  1,868,614 fields equal and 47,919 differ, 40 effects applied, none refused, 98.8 s.
- **The yearly cleanup** (`phase:yearly.cleanup`, `sim/src/engine/yearly_cleanup.rs`, Rust with no
  Lua twin): `CShipDesignManager::ClearUnusedShipDesigns` deletes every design that no country,
  federation, galactic defence force, construction item, ship, global design, starbase or
  vivarium critter uses. Across 2201.01.01 the designs only on our side fell from 839 to 5 (none
  only the game's; the 5 left belong to ships that exist only on our side). The fields counted are
  unchanged (1,868,614 / 47,918). `ClearInvalidFleetDesigns`, the phase's other call, is not
  modelled yet: 3 templates only here, 3 only there.
- **Arkship capitals and primary starbases** (4.6's nomad origins): a capital colony carried by a
  ship (`carrier = { type = ship reference = 6 }`, `pc_ark`) had no system, so five countries'
  EXPLORE lists (AI strategy type 2) all had value 1 (no path from the capital).
  `world.colony_system` now follows the colony's carrier (planet or ship); the strategy, exploration,
  return, retreat and upgrade lookups use it. And a system's owner is its primary starbase's
  (`CGalacticObject::CalcOwner`: `_Starbases[0]`), which 4.6 keeps first even when empty
  (`starbases = { 4294967295 <an arkship's> }`); the index took any starbase, giving the arkship
  empires six systems the game leaves unowned (`HasUpgradedPrimaryStarbase` the same). 41,571
  fields differ (from 47,918); `ai.strategy.value` 5,193 to 558, the strategies missing on our
  side 634 to 0; the month's strategy pass 9.1 s to 4.9 s over the 180 days.
- **The income high water mark** (`economy.high_water_mark`, `sim/src/engine/high_water_mark.rs`,
  Rust with no Lua twin, called from `economy.monthly` after the stockpiles):
  `CResourceHighWaterMark::Update` keeps each country's highest month income per resource over
  `RESOURCE_HIGH_WATER_MARK_MONTHS` (12) and a `history` of `..._HISTORY` (2) months. We never
  updated it before. Now 40,752 fields differ (from 41,571), and the block's shape matches the
  game's, but its values follow our month budget, which runs low: country 0's alloys income is 5,
  the game's 12.42.
- **4.6's zone slots:** 4.5 kept a district's zones in the district (`zones = { ... }`), and 4.6
  keeps `zone_slots = { <id> ... }`. Each id is a top-level `zone_slots` object
  `{ zone_slot = "<name>" zone = <id> }`, with no `zone` while the slot is empty. Every reader looked
  for `zones`, so on a 4.6 save no zone counted. The zones' job adds were missing from the
  colony modifiers, and on the first day the jobs pass removed the jobs they give. Country 0's
  capital lost its foundry, physicist, biologist and engineer jobs and part of its artisans and
  bureaucrats, so its alloys income fell from 12.4 to 5.
  `world.district_zones(d)` (both worlds) reads either layout. `engine/zones.lua` writes 4.6's:
  zone construction, `add_zone`, `remove_zone`, new and replaced districts, and removed districts
  and colonies. The render windows read through the helper too. 38,209 fields differ (from
  40,752); `pop_jobs` 1,760 to 444, with none left only on the game's side (from 52), and `colony`
  2,640 to 1,964.
- **4.6's ethics attraction:**
  - **Councilor term:** the value `count_councilors_with_ethic` was computed as 1 + 0.1 per
    councilor, but 4.6's script value has `base = 0`. Its FROM_COUNCIL modifier
    (`value != 0`) therefore held for every ethic and added 1. That gave every country's
    `ethics_attraction` +1 once `check_variable_arithmetic` evaluated, and +1 at load for the
    ethics a councilor holds. The base is now read from the script value.
  - **Pop attraction:** 4.6 combines it as max(0, (pop + country) × (1 + pop_<ethic>_attraction_mult
    + pop_government_ethic_attraction for an ethic the owner holds)), not 4.5's pop × country.
    The new form reproduces every pop group of countries 16777218 and 16777225 at load exactly.
  - **New trigger:** `has_faction_with_ethic` (a faction whose type's `guiding_ethic` is that ethic).
  - **Result:** 37,717 fields differ (from 38,209). Country `ethics_attraction` went from 356
    differing fields to 0, pop groups' from 98 to 22, and `ethos.pops` from 194 to 150.
  - **Still open:** country 0's pop groups need `pop_government_ethic_attraction` 1.125 where we
    have 1 (another missing modifier source, with the job output gap).
- **4.6's ark colonies** (colonies carried by a ship, `carrier = { type=ship reference=N }`; here
  colonies 1, 4, 5, 8, 13 and 101-106 of countries 1, 16777220, 16777221, 16777224):
  - **Owner:** `world.colony_carrier(cid)` gives "planet"|"ship" and the id, and
    `world.colony_owner(cid)` gives the planet's owner or the carrier ship's fleet's
    (`world.fleet_owner`; fleets have no owner field). Both worlds have them.
  - **Users:** the economy's colony list takes ship-carried colonies (scope "colony" in place of
    "planet", `units.colony_ctx`); the economy script's `owner` and `colony` links, the pop group
    owner (species rights, so the living standard's consumer goods upkeep), the modifier graph's
    `owner` ref, `S:colony` and `S:pop_group`, and simscript's `country_of` all fall back to it.
    Before this, `owner` was nil, so jobs took their non-owner branches, e.g. a catalytic empire's
    metallurgists paid minerals 6 in place of food 9.
  - **Result:** at load the ark countries match 125 of 229 budget entries (from 63); all
    countries 68.0% (from 65.1%). 180 days: 37,670 fields differ (from 37,717).
  - **Still open:** the arks' job output has the same ~+0.09 missing from
    `planet_jobs_produces_mult` as country 0 (0.30 where the save implies 0.396). Stability and
    amenities of an ark colony come from the save's fields (the graph's colony node is keyed by
    planet).
- **4.6's governors** (`engine/modifiers.lua`, `S:colony_parts`):
  - **Names:** 4.6 renamed the governor statics (`common/leader_classes/00_README.txt`): a colony's
    own governor gives `skill_<class>_colony_governor`, a colony without one its sector governor's
    `skill_<class>_sector_governor` (a static of its own, not half), a governor of its background
    colony `skill_<class>_background_colony_governor`; all times the effective skill (level, bonus
    levels, the owner's `leader_skill_add` and `<class>_skill_add`). We still asked for 4.5's
    `_planet_governor`, which 4.6 does not define, so no colony had a governor bonus. The 4.5 names
    stay as the fallback when the files do not define the 4.6 ones.
  - **Arks:** a colony's designation, buildings, districts, zones, jobs and governor parts were in
    the planet node only; a ship-carried colony now has them in its colony node.
  - **Result:** at load 68.9% (from 68.0%), the ark countries 139 of 229 (from 125). 180 days:
    37,528 fields differ (from 37,670).
- **Open in the budget at load** (`economy.check()` on the 2200.07 save, inside `run.exe` with
  `STELLAR_LUA`: 68.9% of 2,806 entries within 0.1%):
  - every job of country 0 and of the ark colonies is still about 5% low after the governor fix
    (the governors are level 1 in 2200, worth +0.02 each); the colony's `planet_jobs_produces_mult` is 0.3947, and
    about +0.087 is missing from a source not found without a modifier capture;
  - the fallen empires' automated drone jobs produce 1.5-1.6x the game's;
  - ship upkeep is 1.28x the game's for country 33 and 0.76x for the marauders;
  - `planet_resource_deficit` (trade) is 4x the game's for the ark countries.
- **What is left there:** 1,980 of `highest_intel_level`'s 4,020 are the two dormant marauders'
  alternating cache (complete sensor), out of phase because the port runs the game's load pass and
  these autosaves come from one unbroken game (the headless runs the port was checked against
  loaded their save, so the pass belongs there). `sensor_range_fleets` follows fleet ids;
  `hyperlane_systems` (741) is mostly two fallen empires whose known lanes grew in the game.

Full output: `%TEMP%\claude\s\514179008104\scratchpad\parity_diff_180.txt` (not kept; rerun at
`638c177` to reproduce). A 4.6.2 baseline needs two saves of one 4.6.2 game.

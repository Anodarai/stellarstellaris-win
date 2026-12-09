# stellar-graph

`lua/stellar/graph` in Rust: the modifier dependency graph that the simulation
(`engine.modifiers`, `engine.economy`) and the in-game DLL (`modifier_shadow`,
`modifier_capture`) build on. Its values are the Lua's, bit for bit. The crate stands alone. It is
in no workspace and no `Cargo.toml` uses it yet. It has no runtime dependencies. Its dev-dependency
`mlua` (LuaJIT) runs the Lua as the oracle.

| Rust | Lua | What |
|---|---|---|
| `core` (`Graph`, `Op`, `Options`, the classes `FRAME` `TICK` `DAY` `MONTH` `READ`) | `core.lua` | nodes, formulas, cached values, lazy chunked invalidation, deadline classes, incremental levels |
| `buffer` (private) | `buffer.lua` | chunked growth of the node and edge arrays |
| `luasort` | `table.sort` in `core.lua` | re-export of the shared `crates/stellar-luasort` (LuaJIT's `auxsort` exactly); the pull order depends on it |
| `schedule` (`Scheduler`, `Options`, `Plan`) | `schedule.lua` | spreads pending work over frames by deadline |
| `modifiers` (`Definitions`, `Tree`, `Holder`, `CATEGORY`, `fixed_scale`) | `modifiers.lua` | the game's modifiers as nodes: holders, links (scaled or fixed-point), sources |
| `modifier_types` (`generate`, `generate_with`, `make_static`, `write_static`, `Folder`) | `modifier_types.lua`, `tools/make_modifier_types.lua` | the game's modifier types built from its databases |
| `modifier_types_static` (private) | `modifier_types_static.lua` | the types the game defines in code (46 category lists, 99 ship size stats, 828 types) |
| `economy` (`Categories`, `Economy`, `UnitSpec`, `Unit`) | `economy.lua` | resource tables as formulas over modifier values |
| `nodes` (`Mirror`, `CaptureNode`, `Snapshot`, `read_capture`, ...) | `nodes.lua` | the game's modifier nodes mirrored from a capture |
| `script` (`Item`, `Value`) | pdxscript trees | the parsed input of `modifier_types` and `Categories::read` |
| `slice` (`YieldHook`) | `engine.slice.tick` | where long work may stop |

## API in brief

```rust
use stellar_graph::{Graph, Op, TICK, READ};
use stellar_graph::modifiers::{Definitions, Tree};

let mut g = Graph::new();
let a = g.input(2.0);
let s = g.add(Op::Sum, Some(1.0), TICK);        // base 1, needed before the next tick
g.link(a, s, 0.5)?;                              // s = 1 + 0.5 * a
g.set(a, 4.0)?;                                  // O(1): marks lazily
g.mark(u64::MAX);                                // the end of a tick: finish marking
assert_eq!(g.get(s), 3.0);                       // pulls only what is dirty below s

let mut defs = Definitions::new();
defs.read_log("- ship_fire_rate_mult, Category: Ships\n")?;
let mut tree = Tree::new(Graph::new(), defs);    // the tree owns the graph (tree.g) and defs
let (c, sh) = (tree.holder("country", 1), tree.holder("ship", 42));
tree.link(sh, c, 1.0, None)?;
tree.add(c, "edict:x", &[("ship_fire_rate_mult".into(), 0.1)]);
assert_eq!(tree.get(sh, "ship_fire_rate_mult".into()), 0.1);
```

Differences from the Lua API:
- **Errors.** Graph calls return `Result<_, GraphError>`. A graph error inside the tree, the
  economy or the mirror is a programming error (a cycle, a dead node) and panics. `Tree::link` on a
  linked pair and `Tree::set_scale` on a fixed-point link return `Err(String)`. An unknown class
  panics.
- **Budgets** are `u64`, and `u64::MAX` stands for `math.huge`. Scheduler frame counts are `f64`,
  and `INFINITY` means never.
- **Ownership.** `Tree` owns its `Graph` and `Definitions`, and `Mirror` owns its `Tree`. `Economy`
  and `Scheduler` take `&mut Tree` or `&mut Graph` on each call. `Economy::forget(holder)` replaces
  the Lua's weak tables. Call it when a holder is destroyed.
- **Holders.** Holder ids are never reused: a destroyed holder's slot becomes `None`.
  `Holder::value`, `values`, `node` and `nodes` replace the tables `h.values` and `h.nodes`.
  `Tree::sources(h)` and `Tree::source(h, name)` replace `h.sources`.
- **Masks** are `i64`: `ALL = -1` passes everything, and any other mask is ANDed as `i32`, as
  `bit.band` does. In `nodes` and `link_fixed`, a filter of 0 or -1 passes everything.
- **Parsed input.** `modifier_types` reads through the `Folder` trait, whose `definitions(folder)`
  returns `{key, block, file, line}`. `Folders` is a map that implements it. Blocks are
  `script::Item`s. Nothing here parses text.

## Exactness

Data structures and orders are the Lua's: the LIFO frontier, the per-level bucket stacks, the
free-list block reuse indexed by log2 of the size, and the pull order. Lists of up to 64 nodes are
sorted with the exact `auxsort` port, and longer ones with the same stable bucket sort. Within a
level, the node order decides the order in which deltas accumulate, so all of this has to match.

Lua `pairs` order cannot be reproduced: it comes from LuaJIT's hash layout. Where the Lua iterates
with `pairs` and the order reaches the graph (a holder's nodes when a link is made, the sources a
mirror replaces), the port uses insertion order (`util::OrderedMap`, `Holder::nodes`), or sorted
order (`Mirror::types`). This changes only node ids and the order between unrelated types. Within
one type's subgraph the order is fixed, so every value matches. The tree oracle below checks this
on floats. The game's real values are fixed-point integers, which are exact in any order. In
`nodes`, a tie between two link kinds in `learned()` goes to the first one seen; the Lua takes
whichever `pairs` gives.

## Yield hook

`Graph::set_yield(Some(hook))` calls the hook at the same points as the Lua's
`engine.slice.tick(what)`: "graph grow", "graph mark", "graph pull", "graph needs", "graph levels"
and "modifier node made" (`Graph::tick`).

**Assumption, for stream P's Rust `slice`:** stopping means blocking inside the hook, because the
phase runs on a thread or fiber of its own. It does not mean unwinding. The graph is consistent at
every call, and the hook must not touch the graph. With no hook installed, each point costs a
branch.

## Threads

`Graph` and `Tree` are `Send + Sync`, and funcs are `Arc<dyn Fn + Send + Sync>`. After a flush,
worker threads may read `&Graph::value_if_clean(n)` and `&Tree::peek(h, type)`; a test does this
from 4 threads. All mutation stays on the owner thread, as in `docs/modifier_incremental.md` §6:
workers return per-type sums, and the main thread applies them with `tree.add`.

## Tests

```powershell
cd crates\stellar-graph
$env:STELLARIS_DIR='H:\SteamLibrary\steamapps\common\Stellaris'   # for the modifier types oracle
.\cargo_msvc.cmd test --release -j 1
```

`cargo_msvc.cmd` sets up the MSVC environment that the vendored LuaJIT needs, and puts the target
directory in `%LOCALAPPDATA%\stellarstellaris\graphtarget`. The `[patch]` in `Cargo.toml` builds
the simulation's LuaJIT (`sim/vendor/luajit-src`), so the oracle runs the same LuaJIT as the sim.
pdxscript is found through `STELLAR_PDXSCRIPT_DIR`, the submodule, or the main checkout's submodule
when run from a worktree.

| Test | What | Result |
|---|---|---|
| `graph_test` | every test of `tools/graph_test.lua` (randomized, against naive evaluation), plus the yield hook, a capture round trip, economy categories read from script and reads from 4 threads | 24 pass |
| `oracle_core` | random op sequences (add, link, unlink, coefficients, set, base, class, clamp, remove, mark/run with budgets, get, flush, each_pending, snapshots of every node and counter) in Lua and Rust; float values, products of large values, epsilon rounds, graphs up to 260 nodes | seeds 1–5: 1,260 rounds, 19.9M values bit-identical |
| `oracle_tree` | random holders, link/link_fixed (repeated pairs), unlink, set_scale, sources, destroy, get, local_value, counts | seeds 1–6: 1,560 rounds, 1.51M values bit-identical |
| `oracle_economy` | random category trees (parents, add/mult tables, triggered modifiers), gated blocks, category triggers, scales, totals | seeds 1–4: 960 rounds, 249k values bit-identical |
| `oracle_schedule` | a fake clock, random graphs of every class, frames, barriers, speed/date changes, plans; every work count, time, cost, fps and statistic | seeds 1–4: 960 rounds, 1.55M values bit-identical |
| `oracle_modifier_types` | the 4.6.1 game files read by the Lua (`stellar.script.source`), the same trees handed to Rust `generate` | 24 folders, 3,114 definitions, 46,918 types: same names, order and categories (Lua 0.12 s, Rust 0.018 s) |
| ... continued | a modifiers.log written from that list, then `make_static` | 320 ship sizes, the built-in 99 ship size stats and 828 static types again (compared as masks: a type a database registers again says "Ships" where the table lists its six labels) |

`ORACLE_SEED` and `ORACLE_ROUNDS` (default 1 and 60) select other runs. When two traces differ, the
oracle prints the first difference with the operations around it.

## Benchmark

`examples/graph_bench.rs` ports `tools/graph_bench.lua`, then runs the Lua bench itself in LuaJIT
2.1 with the JIT on, through mlua, with the same parameters. The Lua's `math.random` is replaced by
the same Park–Miller generator the Rust bench uses, so both build the same world. The counters of
the deterministic phases (dirty nodes, computes, deltas, cutoffs) are compared and are identical.

```powershell
.\cargo_msvc.cmd run --release -j 1 --example graph_bench -- [ships] [types] [ticks] [--rust-only]
```

Defaults: 10,000 ships, 1,000 fleets, 50 countries, 2,000 planets, 400 types (120 for ships), 20
types read per ship and 200 ticks. Times are in ms from one run (Windows, release):

| phase | 10k LuaJIT | 10k Rust | | 50k LuaJIT | 50k Rust | |
|---|---:|---:|---:|---:|---:|---:|
| build countries, fleets, ships, planets | 58.1 | 18.7 | 3.1x | 300.7 | 81.2 | 3.7x |
| materialize 20 types on every ship | 225.1 | 48.5 | 4.6x | 994.9 | 321.7 | 3.1x |
| tooltip reads, all clean | 16.06 | 0.158 | 102x | 75.9 | 1.08 | 70x |
| country edict on 1 type: add | 0.013 | 0.003 | 4.1x | 0.017 | 0.003 | 4.9x |
| mark (end of tick) | 0.374 | 0.010 | 37x | 0.193 | 0.052 | 3.7x |
| read every tooltip again (pulls) | 14.86 | 0.164 | 91x | 76.4 | 0.942 | 81x |
| baseline: the game's full rebuild | 0.854 | 0.328 | 2.6x | 3.08 | 2.16 | 1.4x |
| every country changes 5 types | 1.103 | 0.027 | 40x | 0.258 | 0.026 | 9.8x |
| mark | 0.453 | 0.129 | 3.5x | 0.639 | 0.544 | 1.2x |
| flush everything | 2.89 | 0.523 | 5.5x | 6.89 | 2.35 | 2.9x |
| 10% of ships change a component | 3.48 | 0.651 | 5.4x | 15.5 | 3.84 | 4.0x |
| 1% of ships change fleet | 9.54 | 0.145 | 66x | 5.97 | 0.924 | 6.5x |
| session, 200 ticks / 1,200 frames | 360 | 8.1 | 45x | 370 | 14.5 | 26x |
| session: graph work per frame, avg | 0.282 | 0.003 | 85x | 0.285 | 0.004 | 76x |
| session: graph work per frame, max | 2.88 | 0.083 | 35x | 1.29 | 0.263 | 4.9x |

The narrowest phase is the 50k "mark", which was 1.2x to 2.2x over four runs. It is bound by cache
misses on 1.1M nodes on both sides. Component churn on cold holders was at parity until holders
kept a type's value and node in one map and sources became interned ids in a short list. That
halved its cost (14 → 7 ms at 50k ships, with the benchmark's split timing in place).

## Integration

- **Workspace.** Before adding the crate to `sim/Cargo.toml` (or the root workspace), remove the
  empty `[workspace]`, the `[patch.crates-io]` (the workspace patches luajit-src already) and the
  profiles from its `Cargo.toml`.
- **Parsed script.** Convert `crates/pdxscript` trees to `script::Item`:
  `Entry::Statement` → `Item::Pair { key, op, value }`, where `Value::Token` becomes
  `Value::Text(text)` and a block recurses; `Entry::Token` → `Item::Word`; a block in a list and
  `Entry::Condition` → `Item::Block(entries)`. A `Folder` over `stellar.script.source.definitions`'s
  Rust port (stream X2) then feeds `Definitions::read_game` and `modifier_types::generate`.
  `oracle_modifier_types.rs::block` does the same conversion from the Lua tree.
- **Yield.** Install `Graph::set_yield` with stream P's `slice`. The assumption is blocking (see
  above).
- **Sim callers** (`engine/modifiers/{world,incremental,check}.lua`, `engine/economy.lua`,
  `economy/{world_source,capture}.lua`) take `&mut Tree` and own it per world. Lua weak-table
  cleanup becomes explicit: call `Economy::forget(h)` and `Tree::destroy(h)` together.
- **DLL callers** (`modifier_shadow.lua`, `modifier_capture.lua`) use `nodes::Mirror` and
  `read_capture`/`write_capture`. The capture format is the Lua's `.tsv`.
- **Clock.** `Scheduler` takes `Box<dyn FnMut() -> f64 + Send + Sync>`. Its default is a process
  `Instant`; the Lua's default is `stellar.util.now` (QPC).

## Not done

- **No mirror (`nodes`) oracle against the Lua.** `graph_test` covers it (a capture round trip and
  the Lua tests' cases), and no capture `.tsv` was found for `tools/graph_nodes.lua`.
- **No check against a real modifiers.log.** There is none on this machine: the engine-fixes mod's
  `skip_modifier_docs` leaves `modifiers.log` empty. So `tools/modifier_types_test.lua`'s check
  against a 4.5.2 log and `tools/graph_mapping.lua` were not run. The substitutes are the
  Lua-vs-Rust parity on the 4.6.1 files and the `make_static` round trip.
- **Not wired in.** No `STELLAR_RUST` dispatch and no sim or DLL caller uses the crate yet (streams
  P and D).
- **`learned()` ties** and the `pairs` order are as described under Exactness.

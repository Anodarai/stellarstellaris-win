# stellar-newgame

Game creation (`sim/lua/engine/newgame`, 6.3k lines of Lua) in Rust: part of stream E of the Rust
port (`docs/rust_port.md`). It starts with the parts that need nothing else of the engine.
`sim/src/newgame.rs` and `sim/src/newgame_galaxy.rs` serve them to the Lua under their old names
(`engine.newgame.triangle`, `.delaunay`, `.galaxy`, `.lanes`), and the Lua files are deleted. The
galaxy steps draw through the Lua streams (`Draw`), so the draws stay where the rest of game
creation, still Lua (`rng.lua` and `fixed.lua` too), sees them:

| Lua (deleted) | Rust |
|---|---|
| `newgame/triangle.lua` (459 lines) | `triangle::edges`: Triangle's divide-and-conquer Delaunay, in Triangle's edge order |
| `newgame/delaunay.lua` (176 lines) | `delaunay::{triangulate, edges, relax}`: Bowyer-Watson and the one Lloyd relaxation |
| `newgame/galaxy.lua` (474 lines) | `galaxy::{parameters, stars, nebulas, galactic_map, clusters, place_empires, resource_clusters, radius}` |
| `newgame/lanes.lua` (522 lines) | `lanes::{partition, hyperlanes}`, with `rng` (`noise32`, `Stream`, the `Draw` trait) and `fixed` (the Lua's `fixed.lua` arithmetic in `f64`) |
| `table.sort` (LuaJIT's `auxsort`, `sim/src/table_sort.lua`) | `luasort::sort_by` (the shared `crates/stellar-luasort`): the same comparisons in the same order, so ties come out as in the Lua |

The rest of game creation goes into this crate as the engine is ported: the empires, the systems'
initializers and the start (they run script), with `newgame/rng.lua` and `fixed.lua`.

## The oracle

The oracle ran `triangle.lua` and `delaunay.lua` in LuaJIT next to the crate and compared every
result. It was removed with the Lua; to run it again, check out `rust-port` at `dc6b2d9` (the last
commit with the Lua modules) and run `crates\stellar-newgame\cargo_msvc.cmd test --release -j 1 --
--nocapture --test-threads 1` there.

Results on 2026-12-09, on 52 point sets from 0 to 3,000 points of four kinds (whole units in a
galaxy-sized square; fractional coordinates; a small grid with collinear and cocircular points and
duplicates; truncated rings):

| Check | Point sets | Differ |
|---|---|---|
| `triangle.edges`: every edge, in order | 52, duplicates included | 0 |
| `delaunay.triangulate`: triangle count, and the edges | 30 (sets with duplicates or under three points left out) | 0 |
| `delaunay.relax`: every point | 30 sets, 5,999 points | 0, every point bit for bit |

Before the Lua was deleted, the modules as `sim/src/newgame.rs` serves them were compared with
copies of the Lua in one VM: 195 point sets up to 2,000 points (181,379 edges), 0 differences. New
games from `sim/examples/newgame.rs` (`--days 0 --start-script no`; `tiny` seed 7, `medium` and
`huge` seed 11, 4.6.2) wrote byte-identical saves with the Lua and with the crate, and the
geometry steps got faster (`huge`: stars 0.08 s to 0.01 s, galactic map 0.02 s to 0.00 s).

The Lua's Bowyer-Watson made a point's new triangles in `pairs()` order over a hash, which LuaJIT
leaves unspecified. The port makes them in the order their edges were first seen. In theory that
can start a triangle at another corner and change its circumcentre in the last bits; the oracle
found no such case.

`sim/tests/newgame_modules.rs` checks the modules as the Lua sees them, without the Lua.

## Galaxy and lanes

`galaxy.lua` and `lanes.lua` were compared before they were deleted (2026-12-09, 4.6.2):
- sixteen new games from `sim/examples/newgame.rs` (`--days 0 --start-script no`; tiny to huge,
  every shape: elliptical, spiral 2/3/4/6, ring, bar, starburst, cartwheel, spoked; hyperlane
  densities 0.5, 1, 2 and 3) wrote byte-identical saves and step summaries with the Lua and with
  the crate; the hyperlanes step went from 0.03 s to 0.00 s on huge;
- `sim/tests/newgame_galaxy.rs` ran every step on three made-up scenarios (elliptical, two arms,
  a ring with random starts and the partition methods swapped) with the Rust modules and with
  copies of the Lua in one VM: the same results, line for line. It keeps their hashes; with
  `NEWGAME_LUA` set to a folder with the copies (`git show 5c3a56b:sim/lua/engine/newgame/galaxy.lua`,
  `lanes.lua`) it compares with them again.

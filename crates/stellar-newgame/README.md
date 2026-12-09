# stellar-newgame

Game creation (`sim/lua/engine/newgame`, 6.3k lines of Lua) in Rust: part of stream E of the Rust
port (`docs/rust_port.md`). It starts with the parts that need nothing else of the engine:

| Lua | Rust |
|---|---|
| `newgame/triangle.lua` (459 lines) | `triangle::edges`: Triangle's divide-and-conquer Delaunay, in Triangle's edge order |
| `newgame/delaunay.lua` (176 lines) | `delaunay::{triangulate, edges, relax}`: Bowyer-Watson and the one Lloyd relaxation |
| `table.sort` (LuaJIT's `auxsort`, `sim/src/table_sort.lua`) | `luasort::sort_by`: the same comparisons in the same order, so ties come out as in the Lua |

The rest of game creation goes into this crate as the engine is ported: stars, partitions, lanes,
empires and the start, with `newgame/rng.lua`. `luasort` should move to a crate the ports share;
every port that sorts where the Lua sorted needs it to keep the Lua's order of equal elements.

## The oracle

`tests/oracle.rs` runs `triangle.lua` and `delaunay.lua` in LuaJIT (`mlua`, a dev-dependency) on 52
point sets from 0 to 3,000 points, of four kinds:
- whole units in a galaxy-sized square;
- fractional coordinates;
- a small grid (collinear points, cocircular points, duplicates);
- truncated rings.

Run it with:

```
crates\stellar-newgame\cargo_msvc.cmd test --release -j 1 -- --nocapture --test-threads 1
```

Results on 2026-12-09:

| Check | Point sets | Differ |
|---|---|---|
| `triangle.edges`: every edge, in order | 52, duplicates included | 0 |
| `delaunay.triangulate`: triangle count, and the edges | 30 (sets with duplicates or under three points left out) | 0 |
| `delaunay.relax`: every point | 30 sets, 5,999 points | 0, every point bit for bit |

The Lua's Bowyer-Watson makes a point's new triangles in `pairs()` order over a hash, which LuaJIT
leaves unspecified. The port makes them in the order their edges were first seen. In theory that
can start a triangle at another corner and change its circumcentre in the last bits; the oracle
found no such case.

`mlua`, `tests/oracle.rs` and `cargo_msvc.cmd` go when the Lua does.

//! The oracle: `sim/lua/engine/newgame/triangle.lua` and `delaunay.lua` run in LuaJIT next to the
//! crate on random point sets (integer and fractional coordinates, small and galaxy-sized, with
//! duplicates, collinear and cocircular points).
//!
//!   crates\stellar-newgame\cargo_msvc.cmd test --release --test oracle -j 1 -- --nocapture

use std::path::Path;

use mlua::{Function, Lua, Table};
use stellar_newgame::{delaunay, triangle};

fn lua() -> Lua {
    let lua = Lua::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sim/lua");
    let root = root.to_string_lossy().replace('\\', "/");
    lua.load(format!("package.path = [[{root}/?.lua]]")).exec().unwrap();
    lua
}

/// A small deterministic generator (xorshift), the same on both sides since Rust makes the points.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// Point sets: (name, xs, ys).
fn cases() -> Vec<(String, Vec<f64>, Vec<f64>)> {
    let mut out = Vec::new();
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for &n in &[0usize, 1, 2, 3, 4, 5, 7, 10, 31, 100, 500, 1000, 3000] {
        for kind in 0..4 {
            let (mut xs, mut ys) = (Vec::new(), Vec::new());
            for i in 0..n {
                let (x, y) = match kind {
                    // whole units in a galaxy-sized square (the game's systems)
                    0 => (r.below(1000) as f64 - 500.0, r.below(1000) as f64 - 500.0),
                    // fractional
                    1 => ((r.below(1 << 30) as f64) / 1024.0 - 5e5, (r.below(1 << 30) as f64) / 1024.0 - 5e5),
                    // a small grid: many collinear and cocircular points, duplicates
                    2 => ((r.below(12)) as f64, (r.below(12)) as f64),
                    // a ring and its centre (the spiral arms' truncated points)
                    _ => {
                        let a = i as f64 * 2.399963229728653;
                        let rad = 100.0 + (i % 7) as f64 * 37.0;
                        ((rad * a.cos()).trunc(), (rad * a.sin()).trunc())
                    }
                };
                xs.push(x);
                ys.push(y);
            }
            out.push((format!("n={n} kind={kind}"), xs, ys));
        }
    }
    out
}

fn to_lua(lua: &Lua, v: &[f64]) -> Table {
    let t = lua.create_table().unwrap();
    for (i, x) in v.iter().enumerate() {
        t.set(i + 1, *x).unwrap();
    }
    t
}

fn has_duplicates(xs: &[f64], ys: &[f64]) -> bool {
    let mut p: Vec<(u64, u64)> = xs.iter().zip(ys).map(|(x, y)| (x.to_bits(), y.to_bits())).collect();
    p.sort();
    p.windows(2).any(|w| w[0] == w[1])
}

#[test]
fn triangle_edges_match_lua() {
    let lua = lua();
    let edges: Function = lua.load("return require('engine.newgame.triangle').edges").eval().unwrap();
    let (mut same, mut differ, mut dup_differ) = (0, 0, 0);
    for (name, xs, ys) in cases() {
        let lt: Table = edges.call((to_lua(&lua, &xs), to_lua(&lua, &ys))).unwrap();
        let lua_e: Vec<(usize, usize)> = lt
            .sequence_values::<Table>()
            .map(|e| {
                let e = e.unwrap();
                (e.get(1).unwrap(), e.get(2).unwrap())
            })
            .collect();
        let rust_e = triangle::edges(&xs, &ys);
        if lua_e == rust_e {
            same += 1;
        } else {
            if has_duplicates(&xs, &ys) {
                dup_differ += 1;
            }
            differ += 1;
            println!("MISMATCH {name}: lua {} edges, rust {}; first lua {:?} rust {:?}", lua_e.len(), rust_e.len(),
                lua_e.iter().take(5).collect::<Vec<_>>(), rust_e.iter().take(5).collect::<Vec<_>>());
        }
    }
    println!("triangle.edges: {same} sets the same, {differ} differ ({dup_differ} of them with duplicate points)");
    assert_eq!(differ, 0);
}

#[test]
fn delaunay_matches_lua() {
    let lua = lua();
    let f: Function = lua
        .load(
            r#"
local d = require("engine.newgame.delaunay")
return function(xs, ys)
    local t = d.triangulate(xs, ys)
    local nx, ny = d.relax(xs, ys, t, -50000, 50000)
    return d.edges(t), nx, ny, #t.tris
end
"#,
        )
        .eval()
        .unwrap();
    let (mut edge_sets, mut edge_differ) = (0, 0);
    let (mut points, mut exact, mut worst) = (0usize, 0usize, 0f64);
    for (name, xs, ys) in cases() {
        if has_duplicates(&xs, &ys) || xs.len() < 3 {
            continue; // Bowyer-Watson is undefined for equal points (the game's stars are distinct)
        }
        let (le, lnx, lny, ltris): (Table, Table, Table, usize) = f.call((to_lua(&lua, &xs), to_lua(&lua, &ys))).unwrap();
        let lua_e: Vec<(usize, usize)> = le
            .sequence_values::<Table>()
            .map(|e| {
                let e = e.unwrap();
                (e.get(1).unwrap(), e.get(2).unwrap())
            })
            .collect();
        let t = delaunay::triangulate(&xs, &ys);
        let rust_e = delaunay::edges(&t);
        edge_sets += 1;
        if lua_e != rust_e || ltris != t.tris.len() {
            edge_differ += 1;
            println!("MISMATCH {name}: edges lua {} rust {}, triangles lua {ltris} rust {}", lua_e.len(), rust_e.len(), t.tris.len());
        }
        let (nx, ny) = delaunay::relax(&xs, &ys, &t, -50000.0, 50000.0);
        for i in 0..xs.len() {
            let (lx, ly): (f64, f64) = (lnx.get(i + 1).unwrap(), lny.get(i + 1).unwrap());
            points += 1;
            if lx.to_bits() == nx[i].to_bits() && ly.to_bits() == ny[i].to_bits() {
                exact += 1;
            } else {
                let scale = lx.abs().max(ly.abs()).max(1.0);
                worst = worst.max((lx - nx[i]).abs().max((ly - ny[i]).abs()) / scale);
            }
        }
    }
    println!("delaunay: {edge_sets} point sets, {edge_differ} differ in edges or triangles; relax: {points} points, {exact} bit for bit, worst relative difference {worst:e}");
    assert_eq!(edge_differ, 0);
    assert!(worst < 1e-9, "relax differs by {worst:e}");
}

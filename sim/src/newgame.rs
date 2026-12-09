//! The galaxy generator's geometry the Lua side requires, `engine.newgame.triangle` and
//! `engine.newgame.delaunay`, served by `crates/stellar-newgame` under the same names
//! (`package.preload`, so a reload that clears `package.loaded` finds them again). They replace the
//! Lua modules of those names (deleted; the crate's README has the oracle that compared them).
//!
//! ```lua
//! local triangle = require("engine.newgame.triangle")
//! triangle.edges(xs, ys)               -- { {a, b} }: Triangle's edges, in its order (1-based)
//! local delaunay = require("engine.newgame.delaunay")
//! local t = delaunay.triangulate(xs, ys)   -- a userdata: t.n, t.ntris (no caller reads more)
//! delaunay.edges(t)                        -- { {a, b} } each once, a < b
//! xs, ys = delaunay.relax(xs, ys, t, lo, hi)   -- one Lloyd step, new tables
//! ```
//!
//! `xs` and `ys` are sequences of numbers, `#xs` of them, as the Lua took them.

use mlua::{AnyUserData, Lua, MultiValue, Table, UserData, UserDataFields};
use stellar_newgame::{delaunay, triangle};

struct Triangulation(delaunay::Triangulation);

impl UserData for Triangulation {
    fn add_fields<F: UserDataFields<Self>>(f: &mut F) {
        f.add_field_method_get("n", |_, t| Ok(t.0.n));
        f.add_field_method_get("ntris", |_, t| Ok(t.0.tris.len()));
    }
}

/// Registers the modules in `package.preload` (with `newgame_galaxy`'s two).
pub fn register(lua: &Lua) -> mlua::Result<()> {
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    preload.set("engine.newgame.triangle", lua.create_function(|lua, _: MultiValue| triangle_module(lua))?)?;
    preload.set("engine.newgame.delaunay", lua.create_function(|lua, _: MultiValue| delaunay_module(lua))?)?;
    // engine.newgame.galaxy and engine.newgame.lanes
    crate::newgame_galaxy::register(lua)

}

/// The points of `xs` and `ys`: `#xs` of each, as the Lua read them.
fn points(xs: &Table, ys: &Table) -> mlua::Result<(Vec<f64>, Vec<f64>)> {
    let n = xs.raw_len();
    let (mut px, mut py) = (Vec::with_capacity(n), Vec::with_capacity(n));
    for i in 1..=n {
        px.push(xs.raw_get::<f64>(i)?);
        py.push(ys.raw_get::<f64>(i)?);
    }
    Ok((px, py))
}

fn edge_table(lua: &Lua, edges: &[(usize, usize)]) -> mlua::Result<Table> {
    let out = lua.create_table_with_capacity(edges.len(), 0)?;
    for (i, &(a, b)) in edges.iter().enumerate() {
        let e = lua.create_table_with_capacity(2, 0)?;
        e.raw_set(1, a)?;
        e.raw_set(2, b)?;
        out.raw_set(i + 1, e)?;
    }
    Ok(out)
}

fn sequence(lua: &Lua, v: &[f64]) -> mlua::Result<Table> {
    let t = lua.create_table_with_capacity(v.len(), 0)?;
    for (i, x) in v.iter().enumerate() {
        t.raw_set(i + 1, *x)?;
    }
    Ok(t)
}

fn triangle_module(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "edges",
        lua.create_function(|lua, (xs, ys): (Table, Table)| {
            let (px, py) = points(&xs, &ys)?;
            edge_table(lua, &triangle::edges(&px, &py))
        })?,
    )?;
    Ok(m)
}

fn delaunay_module(lua: &Lua) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "triangulate",
        lua.create_function(|_, (xs, ys): (Table, Table)| {
            let (px, py) = points(&xs, &ys)?;
            Ok(Triangulation(delaunay::triangulate(&px, &py)))
        })?,
    )?;
    m.set(
        "edges",
        lua.create_function(|lua, t: AnyUserData| edge_table(lua, &delaunay::edges(&t.borrow::<Triangulation>()?.0)))?,
    )?;
    m.set(
        "relax",
        lua.create_function(|lua, (xs, ys, t, lo, hi): (Table, Table, AnyUserData, f64, f64)| {
            let (px, py) = points(&xs, &ys)?;
            let t = t.borrow::<Triangulation>()?;
            // the Lua read t.n points of xs and ys (a shorter list was an error there too)
            let n = t.0.n;
            if px.len() < n {
                return Err(mlua::Error::runtime(format!("delaunay.relax: {} points for a triangulation of {n}", px.len())));
            }
            let (nx, ny) = delaunay::relax(&px[..n], &py[..n], &t.0, lo, hi);
            Ok((sequence(lua, &nx)?, sequence(lua, &ny)?))
        })?,
    )?;
    Ok(m)
}

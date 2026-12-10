//! `sim/lua/engine/script/*` in Rust: the script engine's world-facing modules (scope-keyed
//! random numbers, the runtime readers, ...), served to Lua under their old names through
//! `package.preload`, so `require("engine.script.runtime")` finds the Rust module. The Lua files
//! are gone; each module keeps its exported names, arguments and results.
//!
//! [`lw`] is the layer they share: reads of store blocks in Rust, of Lua-table blocks through
//! mlua, and writes through `engine.world`'s own Lua writers.

pub mod creation;
pub mod event_save;
pub mod lw;
pub mod objects;
pub mod objects_colony;
pub mod objects_countries;
pub mod objects_fleets;
pub mod objects_galaxy;
pub mod objects_leaders;
pub mod objects_starbase;
pub mod runtime;
pub mod scope_random;


use mlua::{Lua, MultiValue, Table};

/// Registers the modules in `package.preload` of `lua`. `src` gives the store world, or `None` in
/// the table world (`STELLAR_WORLD=table`); it is asked on every call that reads a store block.
pub fn install(lua: &Lua, src: lw::WorldSrc) -> mlua::Result<()> {
    if std::env::var("STELLAR_RUST").as_deref() == Ok("none") || std::env::var_os("STELLAR_ESCRIPT_LUA").is_some() {
        return Ok(()); // TEMP: same-commit parity against the Lua
    }
    let lw = lw::Lw::new(lua, src)?;
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    preload.set("engine.script.scope_random", lua.create_function(|lua, _: MultiValue| scope_random::module(lua))?)?;
    let l = lw.clone();
    preload.set("engine.script.runtime", lua.create_function(move |lua, _: MultiValue| runtime::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects", lua.create_function(move |lua, _: MultiValue| objects::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects_colony", lua.create_function(move |lua, _: MultiValue| objects_colony::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects_countries", lua.create_function(move |lua, _: MultiValue| objects_countries::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects_fleets", lua.create_function(move |lua, _: MultiValue| objects_fleets::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects_galaxy", lua.create_function(move |lua, _: MultiValue| objects_galaxy::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects_leaders", lua.create_function(move |lua, _: MultiValue| objects_leaders::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.objects_starbase", lua.create_function(move |lua, _: MultiValue| objects_starbase::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.creation", lua.create_function(move |lua, _: MultiValue| creation::module(lua, &l))?)?;
    let l = lw.clone();
    preload.set("engine.script.event_save", lua.create_function(move |lua, _: MultiValue| event_save::module(lua, &l))?)?;
    Ok(())
}

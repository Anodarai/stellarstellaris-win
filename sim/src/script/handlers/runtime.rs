//! The keywords the simulation hits at run time that eval.lua does not evaluate: cosmic storms,
//! megastructures, starbases, councilors, sectors, and the country, planet, fleet and ship
//! properties the save keeps. Each follows the trigger class's evaluation in the game (GOG 4.5.2;
//! docs/script_runtime.md has the classes, [V] / [I] and what is approximated); the world is read
//! through `engine/script/runtime.lua` (called here as `R`), the most called ones from the store.
//!
//! The ten most-called keywords are still Lua (`simscript/handlers/runtime_hot.lua`, loaded by
//! this area): calling their Lua readers from Rust costs more than running them there.
//!
//! `STELLAR_RUNTIME_OFF=<name,name,...>` (or `all`): those keywords (triggers, links, lists,
//! trigger values) are left as they were before this area, to measure what each changes.

mod base;
mod countries;
mod empire;
mod fleets;
mod links;
mod more;
mod planets;
mod politics;
mod pops;
mod ships;
mod values;
mod worlds;

use crate::script::handlers::Builder;

pub fn register(b: &mut Builder) {
    ships::register(b);
    planets::register(b);
    countries::register(b);
    links::register(b);
    politics::register(b);
    empire::register(b);
    worlds::register(b);
    pops::register(b);
    fleets::register(b);
    more::register(b);
    values::register(b);
    if let Ok(off) = std::env::var("STELLAR_RUNTIME_OFF") {
        let names: Vec<String> = off.split(|c: char| c == ',' || c.is_whitespace()).map(str::to_ascii_lowercase).filter(|n| !n.is_empty()).collect();
        b.regs.retain(|r| !names.iter().any(|n| n == "all" || n == r.name));
    }
}

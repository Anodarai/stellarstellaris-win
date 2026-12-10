//! `simscript/handlers/diplomacy*.lua`: war, peace and diplomacy (docs/script_diplomacy.md),
//! one submodule per Lua file; `common` has their shared helpers. Installed as the area
//! `diplomacy` (`handlers::AREAS`), where `diplomacy.lua` was in `handlers/init.lua`'s load order.
//!
//! `engine.diplomacy` stays Lua and is called by name. A numeric trigger also registers its value
//! (`eval.TRIGGER_VALUES`, `num_trigger!`).

mod agreements;
mod base;
mod common;
mod espionage;
mod federations;
mod relations;
mod wars;

pub fn register(b: &mut crate::script::handlers::Builder) {
    base::register(b);
    relations::register(b);
    wars::register(b);
    federations::register(b);
    agreements::register(b);
    espionage::register(b);
}

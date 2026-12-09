//! The yearly cleanup (`CGameState::YearlyUpdate`, after the pulses): the ship designs nothing
//! uses are deleted. Written in Rust from the start: no Lua twin.
//!
//! `CShipDesignManager::ClearUnusedShipDesigns` (4.5.2 GOG `1409162a0`, 4.6.1 Steam `140a21ad0`,
//! the same 2132 bytes) marks a design's index (`id & 0xFFFFFF`) when any of these uses it, in
//! this order, and then deletes, in ascending index order, every design whose index is unmarked:
//!
//! - every country's designs (`ship_design_collection = { ship_design = { ids } }`);
//! - every federation's designs (the same block);
//! - the galactic community's defence force designs, when it has a defence force
//!   (`galactic_community`'s `ship_design_collection`, with `galactic_defense_force` present);
//! - every construction item: one that is a design reference (`buildable_ship_upgrade`'s
//!   `ship_design`), else one that has a design implementation (`buildable_ship`,
//!   `buildable_colony_ship`, `buildable_federation_ship`: its `design`, not its upgrade);
//! - every ship's implementation: its `design`, and its `upgrade` unless -1;
//! - the global designs (`ship_designs = { global_ship_design = { { ship_design = id } } }`);
//! - every starbase's implementation, as a ship's;
//! - the vivarium critters of every country's Grand Archive module
//!   (`modules.standard_grand_archive_module.vivarium_critters`): each critter's `design`. The
//!   game skips a country whose module is not valid or without the DLC; a saved module is taken
//!   as valid here [I].
//!
//! A deleted design's slot goes on the database's free list, the last freed first: the next
//! design takes the highest index freed. The world's `remove` keeps the slot as `id = none`, and
//! `engine.fleets.create`'s allocator puts freed slots in front, highest first, so the order
//! matches.
//!
//! `CFleetTemplateManager::ClearInvalidFleetDesigns`, the phase's second call (a template's
//! entries whose design is gone, then templates without entries or with no fleet left), is not
//! modelled yet.

use std::collections::{HashMap, HashSet};

use crate::port::Registry;
use crate::world::{Block, Value, World};

const INDEX: u32 = 0xFF_FFFF;
const NONE: f64 = 4294967295.0;

pub fn register(r: &mut Registry) {
    r.function(
        "phase:yearly.cleanup",
        "the yearly cleanup: ship designs nothing uses deleted (CShipDesignManager::ClearUnusedShipDesigns)",
        |cx, _args| {
            let removed = clear_unused_ship_designs(cx.world)?;
            Ok(mlua::MultiValue::from_iter([mlua::Value::Integer(removed as i64)]))
        },
    );
}

/// The designs' indices in use (the game's mark array).
struct Marks {
    used: HashSet<u32>,
}

impl Marks {
    fn id(&mut self, id: f64) {
        if id >= 0.0 && id != NONE {
            self.used.insert(id as u32 & INDEX);
        }
    }

    /// `ship_design_collection = { ship_design = { ids } }`
    fn collection(&mut self, w: &World, obj: Block) {
        if let Some(Value::Block(list)) = w.path(obj, &["ship_design_collection", "ship_design"]) {
            for id in w.numbers(list) {
                self.id(id);
            }
        }
    }

    /// `ship_design_implementation = { design upgrade }`: the design, and the upgrade if `upgrade`
    fn implementation(&mut self, w: &World, obj: Block, upgrade: bool) {
        let Some(imp) = w.blk(obj, "ship_design_implementation") else { return };
        if let Some(d) = w.num(imp, "design") {
            self.id(d);
        }
        if upgrade {
            if let Some(u) = w.num(imp, "upgrade") {
                self.id(u);
            }
        }
    }
}

/// A top-level section of the gamestate.
fn section(w: &World, name: &str) -> Option<Block> {
    w.blk(w.root()?, name)
}

/// The objects of a store, or of a top-level `name = { <id> = { } }` block when it is no store.
fn objects(w: &World, name: &str) -> Vec<(u32, Block)> {
    if w.holder(name).is_some() {
        return w.store_objects(name);
    }
    let Some(b) = section(w, name) else { return Vec::new() };
    w.statements(b)
        .into_iter()
        .filter_map(|(k, e)| Some((w.str(k).parse().ok()?, w.block_of(e)?)))
        .collect()
}

/// `ClearUnusedShipDesigns`: the number of designs deleted.
pub fn clear_unused_ship_designs(w: &World) -> mlua::Result<usize> {
    let mut m = Marks { used: HashSet::new() };
    let countries = w.objects("country");
    for &(_, c) in &countries {
        m.collection(w, c);
    }
    for (_, f) in w.objects("federation") {
        m.collection(w, f);
    }
    if let Some(gc) = section(w, "galactic_community") {
        if w.blk(gc, "galactic_defense_force").is_some() {
            m.collection(w, gc);
        }
    }
    if let Some(Value::Block(items)) = section(w, "construction").and_then(|c| w.path(c, &["item_mgr", "items"])) {
        for item in w.blocks(items) {
            for b in w.blocks(item) {
                if w.blk(b, "ship_design_implementation").is_some() {
                    m.implementation(w, b, false);
                } else if let Some(d) = w.num(b, "ship_design") {
                    m.id(d);
                }
            }
        }
    }
    for (_, s) in w.objects("ship") {
        m.implementation(w, s, true);
    }
    if let Some(Value::Block(globals)) = section(w, "ship_designs").and_then(|b| w.field(b, "global_ship_design")) {
        for g in w.blocks(globals) {
            if let Some(d) = w.num(g, "ship_design") {
                m.id(d);
            }
        }
    }
    for (_, s) in w.objects("starbase") {
        m.implementation(w, s, true);
    }
    let mut critters: Option<HashMap<u32, Block>> = None;
    for &(_, c) in &countries {
        let Some(Value::Block(list)) = w.path(c, &["modules", "standard_grand_archive_module", "vivarium_critters"]) else {
            continue;
        };
        let by_id = critters.get_or_insert_with(|| objects(w, "vivarium_critters").into_iter().collect());
        for id in w.numbers(list) {
            if let Some(&cr) = by_id.get(&(id as u32)) {
                m.implementation(w, cr, false);
            }
        }
    }

    // the unmarked designs, by ascending index
    let mut gone: Vec<u32> = w.objects("ship_design").into_iter().map(|(id, _)| id).filter(|id| !m.used.contains(&(id & INDEX))).collect();
    gone.sort_by_key(|id| id & INDEX);
    for &id in &gone {
        w.remove("ship_design", id).map_err(|e| mlua::Error::RuntimeError(format!("yearly.cleanup: {e}")))?;
    }
    Ok(gone.len())
}

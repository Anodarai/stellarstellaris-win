//! Countdowns: what counts its days on the objects themselves (once `sim/lua/engine/systems.lua`'s
//! "countdowns", whose Lua is deleted: the first part ported to Rust, docs/rust_port.md section 5).
//!
//! - flags with a duration (`flags = { name = { flag_date = <hour set> flag_days = <days left> } }`):
//!   a day less each day, gone at 0 (`CPdxIntegerFlags::UpdateFlags` in the daily task graph);
//! - timed modifiers (`timed_modifier = { items = { { modifier = x days = n } } }`, -1 for ever): a
//!   day less each day, gone at 0 (`CCountry::DailyUpdateSelfDontReadOthers`,
//!   `NColonyUpdate::DailyParallelUpdate`, and the other objects' in the galaxy's day).
//!
//! The part `systems.count_down(what, stores)` (`what`: "flags" or "modifiers") walks the objects
//! of the stores in the engine's order, as `systems.lua`'s `each_object` did, and stops at its
//! deadline between objects (a stepped part: `slice.tick(name)` before each object in the Lua).
//!
//! The days are written back as text, `tostring(days - 1)`, as the Lua did (`world.set_entry`):
//! an entry read from the save stays a text token, so the save writes it as it was written.

use crate::port::{Cx, Registry, Steps};
use crate::world::{lua_tostring, Block, World};

pub fn register(r: &mut Registry) {
    r.stepped(
        "systems.count_down",
        "the daily countdowns of flags and timed modifiers, store by store (systems.lua each_object)",
        |_cx, args| {
            let mut it = args.into_iter();
            let what: String = match it.next() {
                Some(mlua::Value::String(s)) => s.to_str()?.to_string(),
                _ => return Err(mlua::Error::RuntimeError("systems.count_down(what, stores)".into())),
            };
            let flags = match what.as_str() {
                "flags" => true,
                "modifiers" => false,
                w => return Err(mlua::Error::RuntimeError(format!("systems.count_down: {w}?"))),
            };
            let stores: Vec<String> = match it.next() {
                Some(mlua::Value::Table(t)) => t.sequence_values::<String>().collect::<mlua::Result<_>>()?,
                _ => Vec::new(),
            };
            Ok(Box::new(CountDown { flags, stores, store: 0, objects: None, next: 0 }))
        },
    );
}

/// The walk over the stores' objects, kept between steps.
struct CountDown {
    flags: bool,
    stores: Vec<String>,
    store: usize,
    objects: Option<Vec<(u32, Block)>>,
    next: usize,
}

impl Steps for CountDown {
    fn step(&mut self, cx: &mut Cx) -> mlua::Result<bool> {
        loop {
            if self.objects.is_none() {
                let Some(name) = self.stores.get(self.store) else { return Ok(true) };
                self.objects = Some(cx.world.store_objects(name));
                self.next = 0;
            }
            let objects = self.objects.as_ref().unwrap();
            while self.next < objects.len() {
                if cx.tick() {
                    return Ok(false);
                }
                let (_, obj) = objects[self.next];
                self.next += 1;
                if self.flags {
                    count_down_flags(cx.world, obj)?;
                } else {
                    count_down_modifiers(cx.world, obj)?;
                }
            }
            self.objects = None;
            self.store += 1;
        }
    }
}

/// An object's flags with a duration, a day less.
fn count_down_flags(w: &World, obj: Block) -> mlua::Result<()> {
    let Some(flags) = w.field(obj, "flags").and_then(|v| v.block()) else { return Ok(()) };
    let flag_days = w.kid("flag_days");
    for pos in (1..=w.count(flags)).rev() {
        let Some(e) = w.at(flags, pos) else { continue };
        let rec = w.entry(e);
        // a `name = { ... }` statement (a token's value has a text, a block's not)
        let Some(flag) = (rec.op != 0).then(|| w.block_of(e)).flatten() else { continue };
        // its last `flag_days`
        let days_e = flag_days.and_then(|k| w.entries(flag).filter(|&j| w.key_is(j, k)).last());
        let Some(days_e) = days_e else { continue };
        let Some(days) = w.text_number(days_e) else { continue };
        if days > 0.0 {
            if days <= 1.0 {
                w.remove_entry(flags, e);
            } else {
                w.set_entry_text(days_e, &lua_tostring(days - 1.0))?;
            }
        }
    }
    Ok(())
}

/// An object's timed modifiers, a day less.
fn count_down_modifiers(w: &World, obj: Block) -> mlua::Result<()> {
    let tm = w.field(obj, "timed_modifier");
    if let Some(v) = tm {
        if v.block().is_none() {
            // (the Lua indexes the token as a block: an error there too)
            return Err(mlua::Error::RuntimeError("count_down_modifiers: timed_modifier is not a block".into()));
        }
    }
    let Some(items) = w.field_of(tm, "items").and_then(|v| v.block()) else { return Ok(()) };
    let days_k = w.kid("days");
    for pos in (1..=w.count(items)).rev() {
        let Some(e) = w.at(items, pos) else { continue };
        let rec = w.entry(e);
        // a bare block `{ modifier = x days = n }`
        if rec.op != 0 {
            continue;
        }
        let Some(item) = w.block_of(e) else { continue };
        let Some(days_k) = days_k else { continue };
        let n = w.count(item);
        for fpos in 1..=n {
            let Some(f) = w.at(item, fpos) else { continue };
            if !w.key_is(f, days_k) {
                continue;
            }
            let Some(days) = w.text_number(f) else { continue };
            if days > 0.0 {
                if days <= 1.0 {
                    // (the entry holding the item; a second `days` finds none)
                    w.remove_block_entry(items, item);
                } else {
                    w.set_entry_text(f, &lua_tostring(days - 1.0))?;
                }
            }
        }
    }
    Ok(())
}

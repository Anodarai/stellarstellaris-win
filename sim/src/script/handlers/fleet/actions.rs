//! queue_actions, clear_fleet_actions (engine.fleets.actions), auto_move_to_planet,
//! remove_auto_move_target (engine.fleets.automove) and destroy_fleet
//! (`simscript/handlers/fleet_actions.lua`). Applied at once (after the pending engine effects):
//! queue_actions makes its actions now, with their draws, as the game does
//! (CQueueFleetActionsEffect::ExecuteActual 0x372c950).

use mlua::Value as Lv;

use super::Fx;
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

/// A scope's fleet: a fleet, or a ship's (its `fleet` as it stands, the "no object" id too).
fn fleet_in(x: &Fx, sc: Option<&Scope>) -> Option<f64> {
    let sc = sc?;
    if sc.is_none() {
        return None;
    }
    if x.is(sc, "fleet") {
        return Some(x.id(sc));
    }
    if x.is(sc, "ship") {
        let id = x.id(sc);
        let s = x.ship(id).or_else(|| x.object("ship", id))?;
        return x.field_num(s, "fleet");
    }
    None
}

/// `ctx.this`'s fleet
fn this_fleet(x: &Fx, ctx: &Ctx) -> R<Option<f64>> {
    Ok(fleet_in(x, x.sx.this(ctx)?.as_ref()))
}

/// `e.value`, the table eval.resolve is given here
fn value_table(sx: &Sx, e: &Stmt) -> R<Lv> {
    sx.lh(&e.lua)?.raw_get("value")
}

fn queue_actions(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_fleet(&x, ctx)? else { return Ok(()) };
    let Some(block) = e.value.block() else { return Ok(()) };
    sx.sync()?;
    x.call("engine.fleets.actions", "queue", (fid, sx.lh(&block.lua)?, sx.twin(ctx)?))
}

fn clear_fleet_actions(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let mut sc = sx.this(ctx)?;
    if let Some(v) = e.value.text().filter(|&v| v != "this" && v != "yes") {
        let (found, s) = x.resolve_with(v, ctx, value_table(sx, e)?)?;
        if found {
            sc = s;
        }
    }
    let Some(fid) = fleet_in(&x, sc.as_ref()) else { return Ok(()) };
    sx.sync()?;
    x.call("engine.fleets.actions", "clear", fid)
}

/// auto_move_to_planet = <target> | { target clear_auto_move_on_arrival (yes) destroy_on_arrival
/// (no) arrival_effect = <scripted effect> } (CAutoMoveToPlanetEffect 0x3793c30 / 0x3793f00)
fn auto_move_to_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_fleet(&x, ctx)? else { return Ok(()) };
    let (mut target, mut clear, mut destroy, mut effect) = (None, true, false, None);
    if let Some(t) = e.value.text() {
        target = Some(t);
    } else if let Some(block) = e.value.block() {
        for s in &block.stmts {
            let t = s.value.text();
            match &*s.key {
                "target" => target = t,
                "clear_auto_move_on_arrival" => clear = t == Some("yes"),
                "destroy_on_arrival" => destroy = t == Some("yes"),
                "arrival_effect" => effect = t,
                _ => {}
            }
        }
    }
    let Some(target) = target else { return Ok(()) };
    let (found, sc) = x.resolve_with(target, ctx, value_table(sx, e)?)?;
    let Some(planet) = sc.filter(|s| found && x.is(s, "planet")) else { return Ok(()) };
    sx.sync()?;
    x.call("engine.fleets.automove", "to_planet", (fid, x.id(&planet), clear, destroy, effect))
}

/// destroy_fleet = <fleet> | { target kill_leader destroy_template } (CDestroyFleetEffect
/// 0x372dcc0: CFleet::SetToBeKilled; removed after the phase: engine.fleets.create.kill)
fn destroy_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let v = match e.value.text() {
        Some(v) => v,
        // the block form: its `target` (none: nothing) [I]
        None => {
            let target = e.value.block().and_then(|b| b.stmts.iter().rev().find(|s| &*s.lk == "target"));
            match target.and_then(|s| s.value.text()) {
                Some(v) => v,
                None => return Ok(()),
            }
        }
    };
    let mut sc = sx.this(ctx)?;
    if v != "this" {
        let (found, s) = x.resolve_with(v, ctx, value_table(sx, e)?)?;
        if !found {
            return Ok(());
        }
        sc = s;
    }
    let Some(fid) = fleet_in(&x, sc.as_ref()) else { return Ok(()) };
    sx.sync()?;
    x.call("engine.fleets.create", "kill", fid)
}

/// remove_auto_move_target = yes (CRemoveAutoMoveTargetEffect 0x3795760: the setting reset, the
/// current and queued orders cancelled)
fn remove_auto_move_target(sx: &Sx, _: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_fleet(&x, ctx)? else { return Ok(()) };
    sx.sync()?;
    x.call::<()>("engine.fleets.automove", "reset", fid)?;
    x.call("engine.fleets.orders", "clear", fid)
}

pub(super) fn register(b: &mut Builder) {
    b.effect("queue_actions", queue_actions);
    b.effect("clear_fleet_actions", clear_fleet_actions);
    b.effect("auto_move_to_planet", auto_move_to_planet);
    b.effect("destroy_fleet", destroy_fleet);
    b.effect("remove_auto_move_target", remove_auto_move_target);
}

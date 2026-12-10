//! The fleet package's effects (`simscript/handlers/fleet_effects.lua`). They write the world
//! directly, after the pending engine effects are flushed (`sync`); ships and fleets are removed
//! through `engine.fleets.destroy`. [V] marks what the 4.5.2 Linux binary's effect class shows;
//! [I] what is read from the documentation and the save's fields.
//!
//! `destroy_fleet` is `fleet_actions`' ([`super::actions`]): the Lua here registered its own only
//! where there was none.

use mlua::{Function, Value as Lv};

use super::{entry, nx, param, quoted, text_of, tx, unq, word, yes, Entries, Fx, Node};
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;
use crate::script::value::{lua_max, lua_min, lua_mod};
use crate::world::{Block, Value};

/// A `y.m.d` date as a day number (`^(%d+)%.(%d+)%.(%d+)$`).
pub(super) fn day_of(date: &str) -> Option<f64> {
    let mut parts = date.split('.');
    let mut next = || -> Option<f64> {
        let p = parts.next()?;
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        p.parse().ok()
    };
    let (y, m, d) = (next()?, next()?, next()?);
    if parts.next().is_some() {
        return None;
    }
    Some(y * 360.0 + (m - 1.0) * 30.0 + d - 1.0)
}

/// `ctx.this` when it exists and is of that kind, and its id
fn this_kind(x: &Fx, ctx: &Ctx, kind: &str) -> R<Option<f64>> {
    x.this_of(ctx, kind)
}

/// amount(e, ctx): `<effect> = <v>` or `{ amount = v }` / `{ value = v }`, else 0
fn amount(x: &Fx, e: &Stmt, ctx: &Ctx) -> R<f64> {
    if e.value.text().is_some() {
        return x.value(e, ctx);
    }
    x.value_or(param(&e.value, "amount").or_else(|| param(&e.value, "value")), ctx, 0.0)
}

fn destroy_ship(x: &Fx, sid: f64) -> R<()> {
    x.call("engine.fleets.destroy", "ship", sid)
}

fn destroy_whole_fleet(x: &Fx, fid: f64) -> R<()> {
    x.call("engine.fleets.destroy", "fleet", fid)
}

// -----------------------------------------------------------------------------------------
// hit points

/// shields, then armour, then hull take a flat damage (the ship virtual NCombatRules applies,
/// each ship of a fleet in turn: CDamageShipEffect::ExecuteActual 0x371d0d0 [V the loop and the
/// attacker; I the order of the pools]); a ship at 0 hull is destroyed
fn damage(x: &Fx, sid: f64, dmg: f64, killed: &mut Vec<f64>) -> R<()> {
    let Some(s) = x.ship(sid) else { return Ok(()) };
    if dmg <= 0.0 {
        return Ok(());
    }
    let mut rem = dmg;
    for k in ["shield_hitpoints", "armor_hitpoints", "hitpoints"] {
        let v = x.getn(s, k);
        if v > 0.0 && rem > 0.0 {
            let take = lua_min(v, rem);
            x.setn(s, k, v - take)?;
            rem -= take;
        }
    }
    if x.getn(s, "hitpoints") <= 0.0 {
        killed.push(sid);
    }
    Ok(())
}

/// damage_ship = <amount> | { amount attacker } (a ship, a fleet: each ship)
fn damage_ship(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    let dmg = amount(&x, e, ctx)?;
    let mut killed = Vec::new();
    for sid in x.this_ships(ctx)? {
        damage(&x, sid, dmg, &mut killed)?;
    }
    for sid in killed {
        destroy_ship(&x, sid)?;
    }
    Ok(())
}

/// the ship `ctx.this` is, flushed, when it exists
fn this_ship_synced(x: &Fx, ctx: &Ctx) -> R<Option<Block>> {
    let Some(id) = this_kind(x, ctx, "ship")? else { return Ok(None) };
    x.sx.sync()?;
    Ok(x.ship(id))
}

/// reduce_hp = <amount> (a ship): the hull less the amount, at least 1: it does not kill [I]
fn reduce_hp(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    if let Some(s) = this_ship_synced(&x, ctx)? {
        let hp = x.getn(s, "hitpoints");
        let v = x.value(e, ctx)?;
        x.setn(s, "hitpoints", lua_max(1.0, hp - v))?;
    }
    Ok(())
}

/// reduce_hp_percent = <0..1> (a ship): the hull less the max hull's fraction, at least 1 [I]
fn reduce_hp_percent(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    if let Some(s) = this_ship_synced(&x, ctx)? {
        let max = x.getn(s, "max_hitpoints");
        let cut = max * x.value(e, ctx)?;
        x.setn(s, "hitpoints", lua_max(1.0, x.getn(s, "hitpoints") - cut))?;
    }
    Ok(())
}

/// reduce_shield = <amount> (a ship): the shield less the amount, at least 0
fn reduce_shield(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    if let Some(s) = this_ship_synced(&x, ctx)? {
        let shield = x.getn(s, "shield_hitpoints");
        let v = x.value(e, ctx)?;
        x.setn(s, "shield_hitpoints", lua_max(0.0, shield - v))?;
    }
    Ok(())
}

/// repair_amount / repair_armor_amount / repair_shield_amount = <amount>, and the _percentage
/// ones = <0..1> of the max (a ship, a fleet: each ship): the pool up, at most its max
/// (CRepairAmountEffect 0x371e460 [V the class])
fn repair(sx: &Sx, e: &Stmt, ctx: &Ctx, pool: &str, max_key: &str, percent: bool) -> R<()> {
    let x = Fx::synced(sx)?;
    let v = x.value(e, ctx)?;
    for sid in x.this_ships(ctx)? {
        let Some(s) = x.ship(sid) else { continue };
        let max = x.getn(s, max_key);
        let add = if percent { max * v } else { v };
        let now = x.getn(s, pool);
        if now < max {
            x.setn(s, pool, lua_min(max, now + add))?;
        }
    }
    Ok(())
}

fn repair_amount(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    repair(sx, e, ctx, "hitpoints", "max_hitpoints", false)
}
fn repair_armor_amount(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    repair(sx, e, ctx, "armor_hitpoints", "max_armor_hitpoints", false)
}
fn repair_shield_amount(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    repair(sx, e, ctx, "shield_hitpoints", "max_shield_hitpoints", false)
}
fn repair_percentage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    repair(sx, e, ctx, "hitpoints", "max_hitpoints", true)
}
fn repair_armor_percentage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    repair(sx, e, ctx, "armor_hitpoints", "max_armor_hitpoints", true)
}
fn repair_shield_percentage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    repair(sx, e, ctx, "shield_hitpoints", "max_shield_hitpoints", true)
}

/// repair_ship = yes (a ship): its hull to its max (CRepairShipEffect 0x371d790 [V the class])
fn repair_ship(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    if this_kind(&x, ctx, "ship")?.is_none() || !yes(e) {
        return Ok(());
    }
    if let Some(s) = this_ship_synced(&x, ctx)? {
        x.setn(s, "hitpoints", x.getn(s, "max_hitpoints"))?;
    }
    Ok(())
}

/// set_disabled = yes/no (a ship): `disabled` (engine.fleets.combat's disabled ship)
fn set_disabled(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(s) = this_ship_synced(&x, ctx)? else { return Ok(()) };
    if yes(e) {
        x.set_text(s, "disabled", "yes")
    } else {
        x.drop_field(s, "disabled");
        x.set_text(s, "disabled_by_event", "no")
    }
}

/// set_disable_at_health = <0..1> | no (a ship, a fleet: each ship): `disable_at_health`
fn set_disable_at_health(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    let v = if e.value.text() == Some("no") { 0.0 } else { x.value(e, ctx)? };
    for sid in x.this_ships(ctx)? {
        if let Some(s) = x.ship(sid) {
            x.setn(s, "disable_at_health", v)?;
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// armies

fn remove_from_list(x: &Fx, o: Option<Block>, key: &str, id: f64) {
    if let Some(l) = o.and_then(|o| x.field_block(o, key)) {
        x.w.remove_value(l, &crate::world::lua_tostring(id));
    }
}

/// an army removed: from its owner's `owned_armies`, its colony's `army`, its ship, its ground
/// combat, then the world
fn remove_one_army(x: &Fx, aid: f64) -> R<()> {
    let Some(a) = x.army(aid) else { return Ok(()) };
    if let Some(owner) = x.field_ref(a, "owner") {
        remove_from_list(x, x.object("country", owner), "owned_armies", aid);
    }
    if let Some(cid) = x.field_ref(a, "colony") {
        remove_from_list(x, x.object("colony", cid), "army", aid);
    }
    if let Some(s) = x.field_ref(a, "ship").and_then(|s| x.ship(s)) {
        if x.field_ref(s, "army") == Some(aid) {
            x.drop_field(s, "army");
        }
    }
    if let Some(gc) = x.field_ref(a, "ground_combat").and_then(|g| x.object("ground_combat", g)) {
        remove_from_list(x, Some(gc), "attackers", aid);
        remove_from_list(x, Some(gc), "defenders", aid);
    }
    // (an army was found, so its id is one the store has)
    x.w.remove("army", aid as u32)?;
    Ok(())
}

/// remove_army = yes (an army)
fn remove_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(aid) = this_kind(&x, ctx, "army")? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    sx.sync()?;
    remove_one_army(&x, aid)
}

/// remove_all_armies = yes (a planet or ship colony): every army of its colony
fn remove_all_armies(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let x = Fx::synced(sx)?;
    let colony = x.this_colony(ctx)?.and_then(|c| x.object("colony", c));
    for aid in x.ids_in(colony, "army") {
        remove_one_army(&x, aid)?;
    }
    Ok(())
}

/// damage_army = <amount> (an army): its health less the amount; at 0 it dies (removed) [I]
fn damage_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(aid) = this_kind(&x, ctx, "army")? else { return Ok(()) };
    sx.sync()?;
    let Some(a) = x.army(aid) else { return Ok(()) };
    let health = x.getn(a, "health");
    let h = health - x.value(e, ctx)?;
    if h <= 0.0 {
        remove_one_army(&x, aid)
    } else {
        x.setn(a, "health", h)
    }
}

// -----------------------------------------------------------------------------------------
// removing ships and fleets

/// the target of `<effect> = <target>` or `{ target = <target> ... }`
fn target_of_effect(x: &Fx, e: &Stmt, ctx: &Ctx) -> R<Option<Scope>> {
    if e.value.text().is_some() {
        x.target_of(Some(e), ctx)
    } else {
        x.target_of(param(&e.value, "target"), ctx)
    }
}

/// kill_leader = yes, the default
fn kills_leader(e: &Stmt) -> bool {
    param(&e.value, "kill_leader").is_none_or(yes)
}

/// a fleet's commander killed (kill_leader = yes) [I]
fn kill_commander(x: &Fx, fid: f64) -> R<()> {
    let Some(l) = x.fleet(fid).and_then(|f| x.field_ref(f, "leader")) else { return Ok(()) };
    if x.object("leaders", l).is_none() {
        return Ok(());
    }
    // (both under pcall in the Lua)
    if let Ok(m) = x.module("engine.leaders") {
        if let Ok(Lv::Function(kill)) = m.get::<Lv>("kill") {
            let _ = kill.call::<()>(l);
        }
    }
    Ok(())
}

/// delete_fleet = <fleet> | { target kill_leader destroy_template } (any scope): the fleet
/// removed (destroy: with its death, on_ship_destroyed... not fired here [I])
fn delete_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(t) = target_of_effect(&x, e, ctx)?.filter(|t| x.is(t, "fleet")) else { return Ok(()) };
    sx.sync()?;
    let fid = x.id(&t);
    if x.fleet(fid).is_none() {
        return Ok(());
    }
    if kills_leader(e) {
        kill_commander(&x, fid)?;
    }
    destroy_whole_fleet(&x, fid)
}

/// delete_ship / destroy_ship = <ship> (any scope)
fn delete_ship(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(t) = target_of_effect(&x, e, ctx)?.filter(|t| x.is(t, "ship")) else { return Ok(()) };
    sx.sync()?;
    let sid = x.id(&t);
    if x.ship(sid).is_none() {
        return Ok(());
    }
    destroy_ship(&x, sid)
}

/// delete_fleet_naval_cap / destroy_fleet_naval_cap = { target naval_cap kill_leader }: ships of
/// the fleet removed, last first, up to naval_cap of their size_multiplier [I]
fn remove_naval_cap(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(t) = target_of_effect(&x, e, ctx)?.filter(|t| x.is(t, "fleet")) else { return Ok(()) };
    sx.sync()?;
    let fid = x.id(&t);
    let cap = x.value_or(param(&e.value, "naval_cap"), ctx, 1.0)?;
    let ships = x.fleet_ships(fid);
    let mut used = 0.0;
    for (i, &sid) in ships.iter().enumerate().rev() {
        let size: Lv = x.rt("ship_size_of", sid)?;
        let m = if crate::script::core::truthy(&size) {
            let v: Lv = x.rt("ship_size_field", (size, "size_multiplier"))?;
            crate::script::core::tonumber(&v).unwrap_or(1.0)
        } else {
            1.0
        };
        if used + m > cap {
            break;
        }
        used += m;
        if i == 0 && kills_leader(e) {
            kill_commander(&x, fid)?;
        }
        destroy_ship(&x, sid)?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// orders

/// `ctx.this`'s fleet id for a `<effect> = yes` on a fleet
fn yes_fleet(x: &Fx, e: &Stmt, ctx: &Ctx) -> R<Option<f64>> {
    Ok(this_kind(x, ctx, "fleet")?.filter(|_| yes(e)))
}

/// clear_orders = yes (a fleet): every order cleared (engine.fleets.orders)
fn clear_orders(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = yes_fleet(&x, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    if x.fleet(fid).is_none() {
        return Ok(());
    }
    x.call("engine.fleets.orders", "clear", fid)
}

/// order_forced_return = yes (a fleet): its orders cleared, then the return to its home base
/// (engine.fleets.orders' return_fleet_order) [I]
fn order_forced_return(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = yes_fleet(&x, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    if x.fleet(fid).is_none() {
        return Ok(());
    }
    x.call::<()>("engine.fleets.orders", "clear", fid)?;
    x.call("engine.fleets.orders", "return_to_base", fid)
}

/// auto_follow_fleet = { target attack_fleet } (a ship's fleet, a fleet): a follow order on the
/// target (attack_when_in_range with attack_fleet) and its auto-movement set to it [I]
fn auto_follow_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = x.this_fleet(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(t) = x.target_of(param(&e.value, "target"), ctx)?.filter(|t| x.is(t, "fleet")) else { return Ok(()) };
    sx.sync()?;
    let Some(f) = x.fleet(fid) else { return Ok(()) };
    let target = x.id(&t);
    let attack = param(&e.value, "attack_fleet").is_some_and(yes);
    // the order's block is a plain Lua table (engine.fleets.orders keeps it)
    let lua = sx.lua()?;
    let world = x.module("engine.world")?;
    let append: Function = world.get("append")?;
    let b = lua.create_table()?;
    append.call::<()>((&b, "fleet", target))?;
    append.call::<()>((&b, "attack_when_in_range", if attack { "yes" } else { "no" }))?;
    x.call::<()>("engine.fleets.orders", "clear", fid)?;
    let key = lua.create_table()?;
    key.raw_set("text", "follow_order")?;
    let order = lua.create_table()?;
    order.raw_set("key", key)?;
    order.raw_set("op", "=")?;
    order.raw_set("value", b)?;
    let orders = lua.create_table()?;
    orders.raw_set(1, order)?;
    x.call::<()>("engine.fleets.orders", "issue", (fid, orders))?;
    x.replace_block(
        f,
        "auto_movement",
        &[entry("type", tx("auto_move_fleet")), entry("auto_move_target", nx(target)), entry("clear_on_new_orders", tx("yes"))],
    )
}

/// set_home_base = <starbase> (a fleet): `home_base` (engine.fleets.orders' return order goes
/// there) [I]
fn set_home_base(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    let Some(t) = x.target_of(Some(e), ctx)?.filter(|t| x.is(t, "starbase")) else { return Ok(()) };
    sx.sync()?;
    if let Some(f) = x.fleet(fid) {
        x.set_num(f, "home_base", x.id(&t))?;
    }
    Ok(())
}

/// dismantle = yes (a fleet: an orbital station): removed [I: no refund]
fn dismantle(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = yes_fleet(&x, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    if x.fleet(fid).is_some() && x.is_station(fid) {
        destroy_whole_fleet(&x, fid)?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// fleet fields

/// a fleet's field (`key`) set to `v`, or removed for `none`; a country's default for its
/// fleets (`<key>` on the country) [I]
fn put_setting(x: &Fx, sc: &Scope, key: &str, v: &str, country: bool, none: bool) -> R<()> {
    let fleet = x.is(sc, "fleet");
    if !fleet && !(country && x.is(sc, "country")) {
        return Ok(());
    }
    x.sx.sync()?;
    if fleet {
        let Some(f) = x.fleet(x.id(sc)) else { return Ok(()) };
        if none && v == "none" {
            x.drop_field(f, key);
        } else {
            x.set_text(f, key, v)?;
        }
    } else if let Some(c) = x.object("country", x.id(sc)) {
        x.set_text(c, key, v)?;
    }
    Ok(())
}

/// set_aggro_range = <int> (a country, a fleet): `aggro_range`
fn set_aggro_range(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() || !(x.is(&sc, "fleet") || x.is(&sc, "country")) || e.value.text().is_none() {
        return Ok(());
    }
    let v = crate::world::text::format_f5(x.value(e, ctx)?);
    put_setting(&x, &sc, "aggro_range", &v, true, false)
}

/// set_aggro_range_measure_from = self | return_point: `aggro_range_measure_from` (0 / 1 as the
/// save writes it)
fn set_aggro_range_measure_from(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() {
        return Ok(());
    }
    let v = match word(e).as_deref() {
        Some("self") => "0",
        Some("return_point") => "1",
        _ => return Ok(()),
    };
    sx.sync()?;
    let o = if x.is(&sc, "fleet") {
        x.fleet(x.id(&sc))
    } else if x.is(&sc, "country") {
        x.object("country", x.id(&sc))
    } else {
        None
    };
    if let Some(o) = o {
        x.set_text(o, "aggro_range_measure_from", v)?;
    }
    Ok(())
}

/// set_fleet_bombardment_stance = <stance> (a fleet): `bombardment_stance` (common/
/// bombardment_stances)
fn set_fleet_bombardment_stance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    let Some(v) = word(e) else { return Ok(()) };
    if sc.is_none() {
        return Ok(());
    }
    put_setting(&x, &sc, "bombardment_stance", &v, false, false)
}

/// set_fauna_fleet_growth_stance = controlled | excessive | none (a country, a fleet):
/// `space_fauna_growth_stance` (none: back to the country's policy)
fn set_fauna_fleet_growth_stance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    let Some(v) = word(e) else { return Ok(()) };
    if sc.is_none() || !matches!(v.as_str(), "controlled" | "excessive" | "none") {
        return Ok(());
    }
    put_setting(&x, &sc, "space_fauna_growth_stance", &v, true, true)
}

/// set_formation_scale = <float> (a fleet): `movement_manager.formation.scale`
fn set_formation_scale(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    sx.sync()?;
    let fm = x.fleet(fid).and_then(|f| x.w.path(f, &["movement_manager", "formation"])).and_then(|v| v.block());
    if let Some(fm) = fm {
        let v = x.value(e, ctx)?;
        x.setn(fm, "scale", v)?;
    }
    Ok(())
}

/// set_fleet_formation = { position = { x y } ... } (a fleet): a custom formation, the ships'
/// positions in order (`movement_manager.formation = { type = custom position ... }`) [I]
fn set_fleet_formation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    let Some(block) = e.value.block() else { return Ok(()) };
    sx.sync()?;
    let Some(mm) = x.fleet(fid).and_then(|f| x.field_block(f, "movement_manager")) else { return Ok(()) };
    let scale = match x.field_block(mm, "formation").and_then(|fm| x.field(fm, "scale")) {
        Some(Value::Num(n)) => nx(n),
        Some(Value::Text(t)) => tx(x.w.str(t).into_owned()),
        _ => tx("1"),
    };
    let mut b: Entries = vec![entry("scale", scale), entry("type", tx("custom"))];
    for p in &block.stmts {
        if &*p.lk != "position" || p.value.block().is_none() {
            continue;
        }
        let px = x.value_or(param(&p.value, "x"), ctx, 0.0)?;
        let py = x.value_or(param(&p.value, "y"), ctx, 0.0)?;
        let f5 = crate::world::text::format_f5;
        b.push(entry("position", Node::Block(vec![entry("x", tx(f5(px))), entry("y", tx(f5(py)))])));
    }
    x.drop_field(mm, "formation");
    let child = x.build(&b)?;
    x.w.insert_child(mm, 1, "formation", child)?;
    Ok(())
}

/// set_fleet_settings = { <setting> = yes/no ... } (a fleet): `settings`, every setting not
/// named back to its default (the block holds only the non-default ones, as the save) [I]
fn set_fleet_settings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    let Some(block) = e.value.block() else { return Ok(()) };
    sx.sync()?;
    let Some(f) = x.fleet(fid) else { return Ok(()) };
    let b: Entries = block.stmts.iter().filter_map(|s| s.value.text().map(|t| entry(&s.key, tx(t)))).collect();
    x.replace_block(f, "settings", &b)
}

/// set_cloaking_active = yes/no (a fleet): `cloaking_active` [I]
fn set_cloaking_active(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    sx.sync()?;
    if let Some(f) = x.fleet(fid) {
        x.set_text(f, "cloaking_active", if yes(e) { "yes" } else { "no" })?;
    }
    Ok(())
}

/// lock_animation_state = <state> | none (a ship, a fleet: each ship): `locked_animation_state`
/// (none clears it) [I]
fn lock_animation_state(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(v) = word(e) else { return Ok(()) };
    let x = Fx::synced(sx)?;
    for sid in x.this_ships(ctx)? {
        let Some(s) = x.ship(sid) else { continue };
        if v == "none" {
            x.drop_field(s, "locked_animation_state");
        } else {
            x.set_quoted(s, "locked_animation_state", &v)?;
        }
    }
    Ok(())
}

/// set_confused = yes/no (a ship, a fleet: each ship): the combat state, cleared at the end of
/// combat (`confused`) [I]
fn set_confused(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    for sid in x.this_ships(ctx)? {
        let Some(s) = x.ship(sid) else { continue };
        if yes(e) {
            x.set_text(s, "confused", "yes")?;
        } else {
            x.drop_field(s, "confused");
        }
    }
    Ok(())
}

/// set_terrified_by = <attacker> (a ship, a fleet: each ship): `terrified_by` [I]
fn set_terrified_by(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(t) = x.target_of(Some(e), ctx)?.filter(|t| x.is(t, "ship") || x.is(t, "fleet")) else { return Ok(()) };
    sx.sync()?;
    let by = if x.is(&t, "ship") { Some(x.id(&t)) } else { x.fleet_ships(x.id(&t)).first().copied() };
    let Some(by) = by else { return Ok(()) };
    for sid in x.this_ships(ctx)? {
        if let Some(s) = x.ship(sid) {
            x.set_num(s, "terrified_by", by)?;
        }
    }
    Ok(())
}

/// remove_terrified = yes (a ship, a fleet: each ship) [I]
fn remove_terrified(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let x = Fx::synced(sx)?;
    for sid in x.this_ships(ctx)? {
        if let Some(s) = x.ship(sid) {
            x.drop_field(s, "terrified_by");
        }
    }
    Ok(())
}

fn not_fauna(x: &Fx, sid: f64) -> R<bool> {
    let size: Lv = x.rt("ship_size_of", sid)?;
    Ok(match size {
        Lv::String(s) => !x.size_flag(&s.to_string_lossy(), "is_space_fauna_ship")?,
        _ => true,
    })
}

/// add_growth = <amount> (a ship, a fleet: each ship; not space fauna): `growth` up [I]
fn add_growth(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    let v = x.value(e, ctx)?;
    for sid in x.this_ships(ctx)? {
        let Some(s) = x.ship(sid) else { continue };
        if not_fauna(&x, sid)? {
            x.setn(s, "growth", x.getn(s, "growth") + v)?;
        }
    }
    Ok(())
}

/// reset_growth = { } (a ship, a fleet: each ship; not space fauna): `growth` back to 0 [I]
fn reset_growth(sx: &Sx, _: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    for sid in x.this_ships(ctx)? {
        let Some(s) = x.ship(sid) else { continue };
        if not_fauna(&x, sid)? {
            x.setn(s, "growth", 0.0)?;
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// MIA and leases

fn date_plus(x: &Fx, days: f64) -> R<String> {
    let d = x.today()? + days.floor();
    let y = (d / 360.0).floor();
    let m = (lua_mod(d, 360.0) / 30.0).floor() + 1.0;
    Ok(format!("{}.{:02}.{:02}", y as i64, m as i64, (lua_mod(d, 30.0) + 1.0) as i64))
}

/// set_mia = <mia type> (a fleet): MIA (`mia_type`, `mia_from` its place, `return_date` the
/// type's days (MIA_TIME_MULT... the type's `days` [I])); not for a fleet that cannot go MIA
fn set_mia(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    let Some(key) = word(e) else { return Ok(()) };
    sx.sync()?;
    let Some(f) = x.fleet(fid) else { return Ok(()) };
    if x.is_text(x.w.path(f, &["properties", "station"]), "yes") {
        return Ok(());
    }
    let days = match x.def_block("common/mia_types", &key)? {
        Some(b) => crate::script::core::tonumber(&x.def_field(&b, "days")?).unwrap_or(30.0),
        None => 30.0,
    };
    x.set_text(f, "mia_type", &key)?;
    let date = date_plus(&x, days)?;
    x.set_quoted(f, "return_date", &date)?;
    let c = x.w.path(f, &["movement_manager", "coordinate"]).and_then(|v| v.block());
    let mf = x.field_block(f, "mia_from");
    if let (Some(c), Some(mf)) = (c, mf) {
        for k in ["x", "y", "origin"] {
            x.copy_field(c, mf, k)?;
        }
    }
    Ok(())
}

/// set_mia_return_delay = <days> (a fleet MIA): `return_date` today + days
fn set_mia_return_delay(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    sx.sync()?;
    let Some(f) = x.fleet(fid).filter(|&f| x.field(f, "mia_type").is_some()) else { return Ok(()) };
    let days = x.value(e, ctx)?;
    let date = date_plus(&x, days)?;
    x.set_quoted(f, "return_date", &date)
}

/// return_from_mia = <fleet> (a fleet): an MIA fleet back at once (`mia_type`, `return_date`
/// removed; its place its mia_from's) [I]
fn return_from_mia(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let t = match x.target_of(Some(e), ctx)? {
        Some(t) => Some(t),
        None => sx.this(ctx)?.filter(|s| !s.is_none()),
    };
    let Some(t) = t.filter(|t| x.is(t, "fleet")) else { return Ok(()) };
    sx.sync()?;
    let Some(f) = x.fleet(x.id(&t)).filter(|&f| x.field(f, "mia_type").is_some()) else { return Ok(()) };
    x.drop_field(f, "mia_type");
    x.drop_field(f, "return_date");
    let mf = x.field_block(f, "mia_from");
    let c = x.w.path(f, &["movement_manager", "coordinate"]).and_then(|v| v.block());
    if let (Some(mf), Some(c)) = (mf, c) {
        if x.field_ref(mf, "origin").is_some() {
            for k in ["x", "y", "origin"] {
                x.copy_field(mf, c, k)?;
            }
        }
    }
    Ok(())
}

/// give_fleet = { controller days } (a fleet): leased to the controller (`contract = {
/// controller end_date }`) [I]
fn give_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(c) = x.target_of(param(&e.value, "controller"), ctx)?.filter(|c| x.is(c, "country")) else { return Ok(()) };
    sx.sync()?;
    let Some(f) = x.fleet(fid) else { return Ok(()) };
    let controller = x.id(&c);
    let days = x.value_or(param(&e.value, "days"), ctx, 0.0)?;
    let end = date_plus(&x, days)?;
    x.replace_block(f, "contract", &[entry("controller", nx(controller)), entry("end_date", quoted(end))])
}

/// prolong_fleet_contract = { days } [I]
fn prolong_fleet_contract(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let Some(c) = x.fleet(fid).and_then(|f| x.field_block(f, "contract")) else { return Ok(()) };
    let end = x.field_unq(c, "end_date").as_deref().and_then(day_of);
    let today = x.today()?;
    let left = end.map_or(0.0, |end| end - today);
    let days = x.value_or(param(&e.value, "days"), ctx, 0.0)?;
    let date = date_plus(&x, left + days)?;
    x.set_quoted(c, "end_date", &date)
}

/// end_fleet_contract = yes | { initiator reason }: the contract removed [I]
fn end_fleet_contract(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = this_kind(&x, ctx, "fleet")? else { return Ok(()) };
    if e.value.text() == Some("no") {
        return Ok(());
    }
    sx.sync()?;
    if let Some(f) = x.fleet(fid) {
        x.drop_field(f, "contract");
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// countries, starbases, federations, debris

/// `ctx.this`'s country block, flushed, for a `<effect> = yes`-like effect on a country
fn country_synced(x: &Fx, id: f64) -> R<Option<Block>> {
    x.sx.sync()?;
    Ok(x.object("country", id))
}

/// set_ship_prefix = <string> (a country): `ship_prefix = { key }`
fn set_ship_prefix(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "country")? else { return Ok(()) };
    let Some(prefix) = word(e) else { return Ok(()) };
    let Some(c) = country_synced(&x, id)? else { return Ok(()) };
    x.replace_block(c, "ship_prefix", &[entry("key", quoted(prefix))])
}

/// set_ai_ship_roles = { <size> = <role> | { <role> = <weight> ... } } (a country):
/// `ai_ship_role_overrides` as the save writes them (one block per role: corvette = { "gunship"
/// = "70" })
fn set_ai_ship_roles(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "country")? else { return Ok(()) };
    let Some(block) = e.value.block() else { return Ok(()) };
    let Some(c) = country_synced(&x, id)? else { return Ok(()) };
    let mut b: Entries = Vec::new();
    for s in &block.stmts {
        match (s.value.text(), s.value.block()) {
            (Some(role), _) => b.push(entry(&s.key, Node::Block(vec![entry(&unq(role), quoted("100"))]))),
            (None, Some(roles)) => {
                for r in &roles.stmts {
                    if let Some(weight) = r.value.text() {
                        b.push(entry(&s.key, Node::Block(vec![entry(&unq(&r.key), quoted(unq(weight)))])));
                    }
                }
            }
            _ => {}
        }
    }
    x.replace_block(c, "ai_ship_role_overrides", &b)
}

/// clear_ai_ship_roles = yes removes them
fn clear_ai_ship_roles(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "country")? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    if let Some(c) = country_synced(&x, id)? {
        x.drop_field(c, "ai_ship_role_overrides");
    }
    Ok(())
}

/// rebuild_owned_starbase_designs = yes / refresh_auto_generated_ship_designs = yes (a country):
/// the auto-generated designs marked to be made again (`ship_designs_dirty = yes`: the designer
/// is not ported) [I]
fn mark_designs_dirty(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "country")? else { return Ok(()) };
    if !yes(e) {
        return Ok(());
    }
    if let Some(c) = country_synced(&x, id)? {
        x.set_text(c, "ship_designs_dirty", "yes")?;
    }
    Ok(())
}

/// set_ship_construction_type = <starbase type> | none (a starbase): `ship_construction_type` [I]
fn set_ship_construction_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "starbase")? else { return Ok(()) };
    let Some(v) = word(e) else { return Ok(()) };
    sx.sync()?;
    let Some(sb) = x.object("starbases", id) else { return Ok(()) };
    if v == "none" {
        x.drop_field(sb, "ship_construction_type");
        Ok(())
    } else {
        x.set_quoted(sb, "ship_construction_type", &v)
    }
}

/// set_only_leader_builds_fleets = yes/no (a federation): `only_leader_builds_fleets` [I]
fn set_only_leader_builds_fleets(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "federation")? else { return Ok(()) };
    sx.sync()?;
    if let Some(f) = x.object("federation", id) {
        x.set_text(f, "only_leader_builds_fleets", if yes(e) { "yes" } else { "no" })?;
    }
    Ok(())
}

/// pass_debris_ownership = { owner } (a debris): `owner` [I]
fn pass_debris_ownership(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(id) = this_kind(&x, ctx, "debris")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(o) = x.target_of(param(&e.value, "owner"), ctx)?.filter(|o| x.is(o, "country")) else { return Ok(()) };
    sx.sync()?;
    if let Some(d) = x.object("debris", id) {
        x.set_num(d, "owner", x.id(&o))?;
    }
    Ok(())
}

/// owned_fleet_list_tooltip = { limit divider_tooltip } (a country): a tooltip only; the limit
/// evaluated for each owned fleet, nothing changed (the game's tooltip text)
fn owned_fleet_list_tooltip(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    if this_kind(&x, ctx, "country")?.is_none() || e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let limit = param(&e.value, "limit");
    let list: Lv = sx.lists.raw_get("owned_fleet")?;
    if !crate::script::core::truthy(&list) {
        return Ok(());
    }
    let this = sx.this(ctx)?;
    for s2 in sx.call_list(&list, this.as_ref(), ctx)? {
        if let Some(limit) = limit.and_then(|l| l.value.block()) {
            sx.eval_trigger(limit, &sx.push(ctx, Some(s2)), &[])?;
        }
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// citizenship and military service

/// the species a species, leader or pop group scope stands for
fn species_of(x: &Fx, sc: &Scope) -> Option<f64> {
    if x.is(sc, "species") {
        return Some(x.id(sc));
    }
    let store = if x.is(sc, "leader") { "leaders" } else { "pop_groups" };
    let o = x.object(store, x.id(sc))?;
    x.field_block(o, "key").and_then(|k| x.field_ref(k, "species")).or_else(|| x.field_ref(o, "species"))
}

/// set_citizenship_type / set_military_service_type = { country type cooldown } (a pop group,
/// leader, species): the country's species rights entry for the species (`species_rights = {
/// { species citizenship military_service former_* } }`), the old one kept as former_* [I]
fn set_rights(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() || e.value.text().is_some() {
        return Ok(());
    }
    let c = x.target_of(param(&e.value, "country"), ctx)?;
    let ty = text_of(param(&e.value, "type"));
    let (Some(c), Some(ty)) = (c.filter(|c| x.is(c, "country")), ty) else { return Ok(()) };
    sx.sync()?;
    let species = species_of(&x, &sc);
    let (Some(species), Some(country)) = (species, x.object("country", x.id(&c))) else { return Ok(()) };
    let rights = match x.field_block(country, "species_rights") {
        Some(b) => b,
        None => x.add_block(country, "species_rights", &[])?,
    };
    let found = x.w.blocks(rights).into_iter().find(|&b| x.field_ref(b, "species") == Some(species));
    let entry_block = match found {
        Some(b) => b,
        None => {
            let b = x.build(&[entry("species", nx(species))])?;
            x.w.push_block(rights, b)?
        }
    };
    if let Some(old) = x.field_unq(entry_block, key) {
        x.set_text(entry_block, &format!("former_{key}"), &old)?;
    }
    x.set_text(entry_block, key, &ty)?;
    if param(&e.value, "cooldown").is_some_and(yes) {
        let date = date_plus(&x, 360.0)?;
        x.set_quoted(entry_block, &format!("{key}_cooldown"), &date)?;
    }
    Ok(())
}

fn set_citizenship_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_rights(sx, e, ctx, "citizenship")
}
fn set_military_service_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_rights(sx, e, ctx, "military_service")
}

pub(super) fn register(b: &mut Builder) {
    b.effect("damage_ship", damage_ship);
    b.effect("reduce_hp", reduce_hp);
    b.effect("reduce_hp_percent", reduce_hp_percent);
    b.effect("reduce_shield", reduce_shield);
    b.effect("repair_amount", repair_amount);
    b.effect("repair_armor_amount", repair_armor_amount);
    b.effect("repair_shield_amount", repair_shield_amount);
    b.effect("repair_percentage", repair_percentage);
    b.effect("repair_armor_percentage", repair_armor_percentage);
    b.effect("repair_shield_percentage", repair_shield_percentage);
    b.effect("repair_ship", repair_ship);
    b.effect("set_disabled", set_disabled);
    b.effect("set_disable_at_health", set_disable_at_health);
    b.effect("remove_army", remove_army);
    b.effect("remove_all_armies", remove_all_armies);
    b.effect("damage_army", damage_army);
    b.effect("delete_fleet", delete_fleet);
    b.effect("delete_ship", delete_ship);
    b.effect("destroy_ship", delete_ship);
    b.effect("delete_fleet_naval_cap", remove_naval_cap);
    b.effect("destroy_fleet_naval_cap", remove_naval_cap);
    b.effect("clear_orders", clear_orders);
    b.effect("order_forced_return", order_forced_return);
    b.effect("auto_follow_fleet", auto_follow_fleet);
    b.effect("set_home_base", set_home_base);
    b.effect("dismantle", dismantle);
    b.effect("set_aggro_range", set_aggro_range);
    b.effect("set_aggro_range_measure_from", set_aggro_range_measure_from);
    b.effect("set_fleet_bombardment_stance", set_fleet_bombardment_stance);
    b.effect("set_fauna_fleet_growth_stance", set_fauna_fleet_growth_stance);
    b.effect("set_formation_scale", set_formation_scale);
    b.effect("set_fleet_formation", set_fleet_formation);
    b.effect("set_fleet_settings", set_fleet_settings);
    b.effect("set_cloaking_active", set_cloaking_active);
    b.effect("lock_animation_state", lock_animation_state);
    b.effect("set_confused", set_confused);
    b.effect("set_terrified_by", set_terrified_by);
    b.effect("remove_terrified", remove_terrified);
    b.effect("add_growth", add_growth);
    b.effect("reset_growth", reset_growth);
    b.effect("set_mia", set_mia);
    b.effect("set_mia_return_delay", set_mia_return_delay);
    b.effect("return_from_mia", return_from_mia);
    b.effect("give_fleet", give_fleet);
    b.effect("prolong_fleet_contract", prolong_fleet_contract);
    b.effect("end_fleet_contract", end_fleet_contract);
    b.effect("set_ship_prefix", set_ship_prefix);
    b.effect("set_ai_ship_roles", set_ai_ship_roles);
    b.effect("clear_ai_ship_roles", clear_ai_ship_roles);
    b.effect("rebuild_owned_starbase_designs", mark_designs_dirty);
    b.effect("refresh_auto_generated_ship_designs", mark_designs_dirty);
    b.effect("set_ship_construction_type", set_ship_construction_type);
    b.effect("set_only_leader_builds_fleets", set_only_leader_builds_fleets);
    b.effect("pass_debris_ownership", pass_debris_ownership);
    b.effect("owned_fleet_list_tooltip", owned_fleet_list_tooltip);
    b.effect("set_citizenship_type", set_citizenship_type);
    b.effect("set_military_service_type", set_military_service_type);
}

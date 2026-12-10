//! Vanilla's keywords on fleets and ships, and `distance`.

use mlua::Value;

use super::base::*;
use super::countries::planet_carrier;
use super::planets::carrier_of;
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Op, Stmt};

fn one(sx: &Sx, v: Value) -> R<Value> {
    Ok(Value::Table(sx.lua()?.create_sequence_from([v])?))
}

/// num_ships <op> n (CNumShipsTrigger 0x1986be0): the alive ships of a country's fleets, a
/// fleet's, a ship's fleet's
fn num_ships(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    if t.is("country") {
        let fleets = r.v("owned_fleets", t.id(sx)?)?;
        return Ok(Some(r.l("alive_ships", fleets)?.len() as f64));
    }
    let fid = if t.is("fleet") { t.id(sx)? } else { r.v("ship_fleet", t.id(sx)?)? };
    Ok(Some(if truthy(&fid) { r.l("alive_ships", one(sx, fid)?)?.len() as f64 } else { 0.0 }))
}

/// num_fleets <op> n (CNumFleetsTrigger 0x1986a10): the country's fleets (stations included)
fn num_fleets(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    Ok(Some(r.l("owned_fleet_entries", t.id(sx)?)?.len() as f64))
}

/// `r.ship_size_field(r.ship_size_of(ship), key)`
fn size_field(r: &Rt, ship: Value, key: &str) -> R<Value> {
    let size = r.v("ship_size_of", ship)?;
    r.v("ship_size_field", (size, key))
}

/// fleet_size <op> x (CFleetSizeTrigger 0x196c210): the ship sizes' size_multiplier, summed
fn fleet_size(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let mut n = 0.0;
    for s in r.l("fleet_ships", t.id(sx)?)? {
        if r.b("obj", ("ship", s.clone()))? {
            n += tonumber(&size_field(r, s, "size_multiplier")?).unwrap_or(1.0);
        }
    }
    Ok(Some(n))
}

/// is_civilian = yes/no (CIsCivilianTrigger 0x1a1fc20): a fleet's `properties`; a ship's ship
/// size's is_civilian
fn is_civilian(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    if t.is("fleet") {
        return r.b("fleet_property", (t.id(sx)?, "civilian"));
    }
    let size = r.v("ship_size_of", t.id(sx)?)?;
    r.b("ship_size_flag", (size, "is_civilian"))
}

/// is_disabled = yes/no (CIsDisabledTrigger 0x197a980, a fleet): its disabled ships are all its
/// ships not killed (`cached_disabled_ships`, `cached_killed_ships`); a ship's flag is not read
fn is_disabled(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let n = r.l("fleet_ships", t.id(sx)?)?.len() as f64;
    if n == 0.0 {
        return Ok(false);
    }
    let dis = tonumber(&r.v("fleet_field", (t.id(sx)?, "cached_disabled_ships"))?).unwrap_or(0.0);
    let killed = tonumber(&r.v("fleet_field", (t.id(sx)?, "cached_killed_ships"))?).unwrap_or(0.0);
    Ok(dis > 0.0 && dis >= n - killed)
}

/// has_hp_percentage <op> x (CHasHitPointsPercentageTrigger 0x1967400): a ship's hitpoints over
/// max_hitpoints; a fleet's summed
fn has_hp_percentage(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let ships = if t.is("ship") { vec![t.id(sx)?] } else { r.l("fleet_ships", t.id(sx)?)? };
    let (mut hp, mut max) = (0.0, 0.0);
    for s in ships {
        hp += tonumber(&r.v("ship_field", (s.clone(), "hitpoints"))?).unwrap_or(0.0);
        max += tonumber(&r.v("ship_field", (s, "max_hitpoints"))?).unwrap_or(0.0);
    }
    Ok(Some(if max <= 0.0 { 0.0 } else { hp / max }))
}

/// distance = { source = <scope> min_distance / max_distance <op> x type = euclidean
/// same_solar_system = yes } (CDistanceTrigger 0x1964df0): the euclidean distance between the two
/// systems (both in one system: false unless same_solar_system); the hyperlane distance and jumps
/// (the galaxy's distance cache) are not modelled: a miss
fn distance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() || t.none() {
        return Ok(false);
    }
    let Some(source) = param(e, "source") else { return Ok(false) };
    let Some(name) = source.value.text() else { return Ok(false) };
    let Some(src) = resolve_some(sx, name, source, ctx)? else { return Ok(false) };
    let euclid = param_text(e, "type") == Some("euclidean");
    let in_system = param_text(e, "same_solar_system") == Some("yes");
    if !euclid && !in_system {
        sx.miss("trigger", "distance (hyperlane)", ctx, Some(&e.lua))?;
        return Ok(false);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    let a = r.v("system_of", (k, id))?;
    let (k, id) = sx.kind_id(&src.sc)?;
    let b = r.v("system_of", (k, id))?;
    if !truthy(&a) || !truthy(&b) {
        return Ok(false);
    }
    if in_system {
        sx.miss("trigger", "distance (same_solar_system)", ctx, Some(&e.lua))?;
        return Ok(false);
    }
    if same(&a, &b) {
        return Ok(false);
    }
    let xy = |sid: Value| -> R<(f64, f64)> {
        let c = r.v("system_field", (sid, "coordinate"))?;
        Ok((tonumber(&field(sx, &c, "x")?).unwrap_or(0.0), tonumber(&field(sx, &c, "y")?).unwrap_or(0.0)))
    };
    let (ax, ay) = xy(a)?;
    let (bx, by) = xy(b)?;
    let d = ((ax - bx) * (ax - bx) + (ay - by) * (ay - by)).sqrt();
    let bound = |name: &str, ops: [Op; 2]| -> R<bool> {
        let Some(x) = param(e, name) else { return Ok(true) };
        let lim = value(sx, x, ctx)?;
        if lim == 0.0 {
            return Ok(true);
        }
        Ok(ops.contains(&x.op) && x.op.compare(d, lim))
    };
    let lo = bound("min_distance", [Op::Gt, Op::Ge])?;
    let hi = bound("max_distance", [Op::Lt, Op::Le])?;
    Ok(lo && hi)
}

/// lists: a planet's moons
fn moon(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    sx.sync()?;
    let Some(sc) = sc else { return crate::script::core::err("attempt to index local 'sc' (a nil value)") };
    let t = of(sx, sc);
    let Some(p) = planet_carrier(sx, &t, &r)? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for v in world_list(sx, r.v("planet_field", (p, "moons"))?)? {
        if let Some(id) = tonumber(&v) {
            if r.b("obj", ("planet", id))? {
                out.push(scope(sx, "planet", &Value::Number(id))?);
            }
        }
    }
    Ok(out)
}

/// a carrier's deposits
fn deposit(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    sx.sync()?;
    let Some(sc) = sc else { return crate::script::core::err("attempt to index local 'sc' (a nil value)") };
    let t = of(sx, sc);
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(Vec::new());
    }
    super::links::scopes(sx, "deposit", &r.l("carrier_deposits", (kind, id))?)
}

/// every species
fn galaxy_species(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    sx.sync()?;
    super::links::scopes(sx, "species", &r.l("all", "species")?)
}

pub fn register(b: &mut Builder) {
    numeric!(b, "num_ships", &["country", "fleet", "ship"], num_ships);
    numeric!(b, "num_fleets", &["country"], num_fleets);
    numeric!(b, "fleet_size", &["fleet"], fleet_size);
    // is_mobile = yes/no (CIsMobileTrigger 0x19bd0a0): a fleet's `properties`
    yes_no!(b, "is_mobile", &["fleet"], |sx, t, r| r.b("fleet_property", (t.id(sx)?, "mobile")));
    yes_no!(b, "is_civilian", &["fleet", "ship"], is_civilian);
    yes_no!(b, "is_disabled", &["fleet"], is_disabled);
    numeric!(b, "has_hp_percentage", &["ship", "fleet"], has_hp_percentage);
    b.trigger("distance", distance);
    b.list("moon", moon);
    b.list("deposit", deposit);
    b.list("galaxy_species", galaxy_species);
    // (the contact_country link is engine/first_contact.lua's: a first contact's `country`, as
    // the game's CFirstContact::GetContactCountry)
}

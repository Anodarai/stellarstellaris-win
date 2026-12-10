//! Planets, colonies, deposits.

use mlua::Value;

use super::base::*;
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;

/// r.carrier_of(kind, id): the carrier of a planet, ship or colony scope
pub fn carrier_of(sx: &Sx, t: &This, r: &Rt) -> R<(Value, Value)> {
    let (k, id) = sx.kind_id(&t.sc)?;
    r.v2("carrier_of", (k, id))
}

/// r.colony_of(kind, id)
pub fn colony_of(sx: &Sx, t: &This, r: &Rt) -> R<Value> {
    let (k, id) = sx.kind_id(&t.sc)?;
    r.v("colony_of", (k, id))
}

/// num_uncleared_blockers <op> n (CNumUnclearedBlockersTrigger 0x1a08ed0, a planet, ship or
/// colony): the carrier's deposits whose category is a blocker
fn num_uncleared_blockers(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let (kind, id) = carrier_of(sx, t, r)?;
    if !truthy(&kind) {
        return Ok(None);
    }
    let mut n = 0.0;
    for d in r.l("carrier_deposits", (kind, id))? {
        let ty = r.v("deposit_type", d)?;
        if r.b("deposit_is_blocker", ty)? {
            n += 1.0;
        }
    }
    Ok(Some(n))
}

/// is_colonizable = yes/no (CIsColonizableTrigger 0x19669b0, a planet, ship or colony): a planet
/// carrier without an owner whose class is colonizable; a ship carrier never; no carrier: false
fn is_colonizable(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(false);
    }
    let mut is = Value::Boolean(false);
    if is_str(&kind, "planet") {
        // `r.planet_owner(id) == nil and r.planet_class_flag(id, "colonizable")`
        is = if r.v("planet_owner", id.clone())?.is_nil() { r.v("planet_class_flag", (id, "colonizable"))? } else { Value::Boolean(false) };
    }
    Ok(is_bool(&is, yes(e)))
}

/// is_artificial = yes/no (CIsArtificalTrigger 0x195dbe0): the planet's (a colony's or ship's
/// carrier's) class has is_artificial_planet; another scope: `= no` holds
fn is_artificial(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !is_str(&kind, "planet") {
        return Ok(!yes(e));
    }
    Ok(is_bool(&r.v("planet_class_flag", (id, "is_artificial_planet"))?, yes(e)))
}

/// has_deposit = yes / no / <deposit type> (CHasDepositTrigger 0x1984910, a planet, ship, colony
/// or deposit): a deposit: its type, or yes/no whether it has resources; a carrier: a deposit of
/// the type, or yes/no whether one has resources; no carrier: false
fn has_deposit(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    if t.is("deposit") {
        let ty = r.v("deposit_type", t.id(sx)?)?;
        return Ok(match v {
            "yes" => r.b("deposit_has_resources", ty)?,
            "no" => !r.b("deposit_has_resources", ty)?,
            _ => is_str(&ty, v),
        });
    }
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(false);
    }
    let deps = r.l("carrier_deposits", (kind, id))?;
    if v == "yes" || v == "no" {
        let mut any = false;
        for d in deps {
            let ty = r.v("deposit_type", d)?;
            if r.b("deposit_has_resources", ty)? {
                any = true;
                break;
            }
        }
        return Ok(any == (v == "yes"));
    }
    for d in deps {
        if is_str(&r.v("deposit_type", d)?, v) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// a colony's field against the value's text
fn colony_field_is(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let col = colony_of(sx, &t, &r)?;
    Ok(!col.is_nil() && is_str(&r.v("colony_field", (col, key))?, v))
}

/// has_designation = <designation> (CHasDesignationTrigger 0x1952050, a planet, ship or colony):
/// the colony's final designation (CColony +0x100, `final_designation`; `designation` is the
/// manual one)
fn has_designation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    colony_field_is(sx, e, ctx, "final_designation")
}

/// has_building = yes / no / <building> (CHasBuildingTrigger 0x196cbc0, a planet, ship or
/// colony): yes/no whether a zone of the colony holds a building; a building type: one of the
/// colony's (owner's) buildings is of it (ruined and disabled ones count)
fn has_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let col = colony_of(sx, &t, &r)?;
    if !truthy(&col) {
        return Ok(false);
    }
    if v == "yes" || v == "no" {
        return Ok(!r.l("colony_zone_buildings", col)?.is_empty() == (v == "yes"));
    }
    for b in r.l("colony_buildings", col)? {
        if is_str(&r.v("building_field", (b, "type"))?, v) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// free_amenities <op> n (CFreeAmenitiesTrigger 0x197c050, a planet, ship or colony): the colony's
/// cached free amenities (`free_amenities`), truncated toward zero; no colony: 0
fn free_amenities(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let col = colony_of(sx, t, r)?;
    let v = if truthy(&col) { tonumber(&r.v("colony_field", (col, "free_amenities"))?).unwrap_or(0.0) } else { 0.0 };
    Ok(Some(if v < 0.0 { v.ceil() } else { v.floor() }))
}

/// has_available_jobs / has_forbidden_jobs = <job> (CHasAvailableJobsTrigger 0x1959f50,
/// CHasForbiddenJobsTrigger 0x195ab10, a planet, ship or colony): the colony's first job of the
/// type: workforce_limit - workforce > 0 / workforce_limit < max_workforce
fn colony_job_test(sx: &Sx, e: &Stmt, ctx: &Ctx, forbidden: bool) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let col = colony_of(sx, &t, &r)?;
    if !truthy(&col) {
        return Ok(false);
    }
    let j = r.v("colony_job", (col, v))?;
    if !truthy(&j) {
        return Ok(false);
    }
    let f = |key: &str| -> R<f64> { Ok(tonumber(&field(sx, &j, key)?).unwrap_or(0.0)) };
    Ok(if forbidden { f("workforce_limit")? < f("max_workforce")? } else { f("workforce_limit")? - f("workforce")? > 0.0 })
}

pub fn register(b: &mut Builder) {
    numeric!(b, "num_uncleared_blockers", &["planet", "ship", "colony"], num_uncleared_blockers);
    b.trigger("is_colonizable", is_colonizable);
    b.trigger("is_artificial", is_artificial);
    b.trigger("has_deposit", has_deposit);
    b.trigger("has_designation", has_designation);
    b.trigger("has_building", has_building);
    numeric!(b, "free_amenities", &["planet", "ship", "colony"], free_amenities);
    // last_district_changed / last_building_changed = <type> (CLastChangedDistrictTrigger
    // 0x196f090, CLastChangedBuildingTrigger 0x196d450, a planet, ship or colony): the colony's
    // `last_district_changed` / `last_building_changed`
    b.trigger("last_district_changed", |sx, e, ctx| colony_field_is(sx, e, ctx, "last_district_changed"));
    b.trigger("last_building_changed", |sx, e, ctx| colony_field_is(sx, e, ctx, "last_building_changed"));
    b.trigger("has_available_jobs", |sx, e, ctx| colony_job_test(sx, e, ctx, false));
    b.trigger("has_forbidden_jobs", |sx, e, ctx| colony_job_test(sx, e, ctx, true));
}

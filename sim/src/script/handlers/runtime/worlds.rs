//! Vanilla's keywords on planets, colonies, carriers and deposits.

use mlua::Value;

use super::base::*;
use super::countries::planet_carrier;
use super::planets::{carrier_of, colony_of};
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;

fn class_flag(r: &Rt, planet: Value, flag: &str) -> R<bool> {
    r.b("planet_class_flag", (planet, flag))
}

/// is_ringworld = yes/no (CIsRingworldTrigger 0x195d7a0): the carrier class's ringworld flag
fn is_ringworld(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    match planet_carrier(sx, t, r)? {
        Some(p) => class_flag(r, p, "ringworld"),
        None => Ok(false),
    }
}

/// has_climate = <climate> (CPlanetClimateTrigger 0x1a09670): the carrier class's `climate`
fn has_climate(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let Some(p) = planet_carrier(sx, &t, &r)? else { return Ok(false) };
    Ok(is_str(&r.v("planet_class_field", (p, "climate"))?, v))
}

/// is_moon = yes/no (CIsMoonTrigger 0x195cb50): the IsMoon planet flag (512 of `binary_flags`);
/// another scope: `= no` holds
fn is_moon(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(!yes(e));
    }
    let is = is_str(&kind, "planet") && (tonumber(&r.v("planet_field", (id, "binary_flags"))?).unwrap_or(0.0) / 512.0).floor().rem_euclid(2.0) == 1.0;
    Ok(is == yes(e))
}

/// has_moon = yes/no (CHasMoonTrigger 0x195cd30): the planet has `moons`; the trigger has no
/// yes/no field, so `= no` is the same as `= yes`
fn has_moon(sx: &Sx, _: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let Some(p) = planet_carrier(sx, &t, &r)? else { return Ok(false) };
    Ok(!world_list(sx, r.v("planet_field", (p, "moons"))?)?.is_empty())
}

/// planet_size <op> n (CPlanetSizeTrigger 0x1986400): the carrier's `planet_size`
fn planet_size(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let Some(p) = planet_carrier(sx, t, r)? else { return Ok(None) };
    Ok(tonumber(&r.v("planet_field", (p, "planet_size"))?))
}

/// is_star_class = <star class | system> (CIsStarClassTrigger 0x1953200): the star class of the
/// system of a planet, a ship or the system itself
fn is_star_class(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let want = if v.starts_with("sc_") {
        lstr(sx, v)?
    } else {
        match target(sx, e, ctx)? {
            Some(s) if s.is("system") => r.v("system_field", (s.id(sx)?, "star_class"))?,
            _ => return Ok(false),
        }
    };
    let sid = if t.is("system") {
        t.id(sx)?
    } else if t.is("planet") || t.is("ship") {
        let (k, id) = sx.kind_id(&t.sc)?;
        r.v("system_of", (k, id))?
    } else {
        Value::Nil
    };
    Ok(!sid.is_nil() && same(&r.v("system_field", (sid, "star_class"))?, &want))
}

/// has_planet_modifier = <modifier> (CHasPlanetModifierTrigger 0x19866a0): the planet's
/// `planet_modifier` entries
fn has_planet_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let Some(p) = planet_carrier(sx, &t, &r)? else { return Ok(false) };
    Ok(has_str(&world_fields(sx, r.v("obj", ("planet", p))?, "planet_modifier")?, v))
}

/// the planet's orbital station: has_mining_station / has_research_station (its fleet's class),
/// has_orbital_station (any); a ship or another scope: `= no` holds
fn station(sx: &Sx, t: &This, r: &Rt, class: Option<&str>) -> R<bool> {
    let c = r.v("orbital_station_class", t.id(sx)?)?;
    Ok(!c.is_nil() && class.is_none_or(|class| is_str(&c, class)))
}

/// has_observation_outpost = yes/no (CHasObservationOutpostTrigger 0x1970e60): the planet's
/// orbital station is an observation station
fn has_observation_outpost(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let Some(p) = planet_carrier(sx, t, r)? else { return Ok(false) };
    Ok(is_str(&r.v("orbital_station_class", p)?, "shipclass_observation_station"))
}

/// has_deposit_for = <ship class> (CHasDepositForTrigger 0x1984ec0): shipclass_starbase holds;
/// else the carrier's orbital deposit class: none for an unowned colonizable planet or no
/// deposits, else the first deposit's type's `station`
fn has_deposit_for(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let (kind, id) = carrier_of(sx, &t, &r)?;
    if !truthy(&kind) {
        return Ok(false);
    }
    if v == "shipclass_starbase" {
        return Ok(true);
    }
    if is_str(&kind, "planet") && r.v("planet_owner", id.clone())?.is_nil() && class_flag(&r, id.clone(), "colonizable")? {
        return Ok(false);
    }
    let Some(d) = r.l("carrier_deposits", (kind, id))?.into_iter().next() else { return Ok(false) };
    let ty = r.v("deposit_type", d)?;
    Ok(is_str(&r.v("deposit_type_field", (ty, "station"))?, v))
}

/// has_any_megastructure = yes/no (CHasAnyMegastructureTrigger 0x19a7a50): a planet's system has
/// a megastructure at the planet (else `= no` holds); a system has one
fn has_any_megastructure(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    if t.is("system") {
        return Ok(!r.l("system_list", (t.id(sx)?, "megastructures"))?.is_empty() == yes(e));
    }
    if !t.is("planet") {
        return Ok(false);
    }
    let sid = r.v("system_of", ("planet", t.id(sx)?))?;
    let list = if truthy(&sid) { r.l("system_list", (sid, "megastructures"))? } else { Vec::new() };
    let id = tonumber(&t.id(sx)?);
    for m in list {
        let mo = r.v("obj", ("megastructure", m))?;
        if truthy(&mo) && tonumber(&field(sx, &mo, "planet")?) == id {
            return Ok(yes(e));
        }
    }
    Ok(!yes(e))
}

/// original_owner = yes/no (COriginalOwnerTrigger 0x19489e0): the carrier's owner is its original
/// owner; no carrier or owner: `= no` holds
fn original_owner(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let Some(p) = planet_carrier(sx, &t, &r)? else { return Ok(!yes(e)) };
    let owner = r.v("planet_owner", p.clone())?;
    if !truthy(&owner) {
        return Ok(!yes(e));
    }
    let original = r.v("ref", r.v("planet_field", (p, "original_owner"))?)?;
    Ok(same(&original, &owner) == yes(e))
}

/// is_terraforming = yes/no (CIsTerraformingTrigger 0x1a09ca0): the planet has a
/// `scripted_terraform_process` [I: present = running]
fn is_terraforming(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let Some(p) = planet_carrier(sx, t, r)? else { return Ok(false) };
    Ok(!r.v("planet_field", (p, "scripted_terraform_process"))?.is_nil())
}

/// is_inside_border = <country> (CIsInsideBorder 0x195c5e0): the owner of the system of a planet,
/// a ship, a fleet's first ship, or a system is the country
fn is_inside_border(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(to) = target(sx, e, ctx)? else { return Ok(false) };
    if !to.is("country") {
        return Ok(false);
    }
    sx.sync()?;
    let mut sid = Value::Nil;
    if t.is("system") {
        sid = t.id(sx)?;
    } else if t.is("planet") {
        sid = r.v("system_of", ("planet", t.id(sx)?))?;
    } else if t.is("ship") || t.is("fleet") {
        let fid = if t.is("fleet") { t.id(sx)? } else { r.v("ship_fleet", t.id(sx)?)? };
        if t.is("fleet") && r.l("fleet_ships", t.id(sx)?)?.is_empty() {
            return Ok(false);
        }
        if truthy(&fid) {
            sid = r.v("system_of", ("fleet", fid.clone()))?;
            if !truthy(&sid) {
                sid = r.v("last_jump_origin", fid)?;
            }
        }
    }
    Ok(!sid.is_nil() && same(&r.v("system_owner", sid)?, &to.id(sx)?))
}

/// is_owned_by = <country> (CIsOwnedByTrigger 0x194c930): the scope's owner (the `owner` link) and
/// the country both exist and are the same
fn is_owned_by(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(to) = target(sx, e, ctx)? else { return Ok(false) };
    let sc = sx.this_some(ctx)?;
    if !to.is("country") || sc.is_none() {
        return Ok(false);
    }
    let Some(o) = super::empire::owner_link(sx, &sc, ctx)? else { return Ok(false) };
    if o.is_none() {
        return Ok(false);
    }
    let o = of(sx, &o);
    Ok(o.is("country") && same(&o.id(sx)?, &to.id(sx)?))
}

/// has_ground_combat = yes/no (CHasGroundCombat 0x1958060): the colony's `ground_combat` set
fn has_ground_combat(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let col = colony_of(sx, &t, &r)?;
    let g = if truthy(&col) { r.v("ref", r.v("colony_field", (col, "ground_combat"))?)? } else { col };
    Ok(!g.is_nil() == yes(e))
}

fn level(sx: &Sx, obj: &Value) -> R<f64> {
    Ok(tonumber(&field(sx, obj, "level")?).unwrap_or(0.0))
}

/// the levels of a colony's districts (`any`), or the level of its first district of the type
fn districts(sx: &Sx, r: &Rt, col: Value, dtype: &str) -> R<f64> {
    let mut n = 0.0;
    for d in world_list(sx, r.v("colony_field", (col, "districts"))?)? {
        let o = r.v("obj", ("districts", tonumber(&d)))?;
        if truthy(&o) {
            if dtype == "any" {
                n += level(sx, &o)?;
            } else if is_str(&field(sx, &o, "type")?, dtype) {
                return level(sx, &o);
            }
        }
    }
    Ok(n)
}

/// The colony ids of a country (`owned_planets`).
fn country_colonies(sx: &Sx, r: &Rt, country: Value) -> R<Vec<f64>> {
    Ok(world_list(sx, r.v("country_field", (country, "owned_planets"))?)?.iter().filter_map(tonumber).collect())
}

/// num_districts = { type = <district | any> value <op> n } (CNumDistrictsTrigger 0x196f9a0): any:
/// the levels of the colony's districts; a type: the level of its first district of the type; a
/// country: summed over its colonies
fn num_districts(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let dtype = param_text(e, "type").unwrap_or("any");
    let Some(val) = param(e, "value") else { return Ok(false) };
    sx.sync()?;
    let mut n = 0.0;
    let col = colony_of(sx, &t, &r)?;
    if truthy(&col) {
        n = districts(sx, &r, col, dtype)?;
    } else if t.is("country") {
        for cid in country_colonies(sx, &r, t.id(sx)?)? {
            if r.b("obj", ("colony", cid))? {
                n += districts(sx, &r, Value::Number(cid), dtype)?;
            }
        }
    } else {
        return Ok(false);
    }
    Ok(val.op.compare(n, value(sx, val, ctx)?))
}

/// free_housing <op> n (CFreeHousingTrigger 0x197bdf0): the colony's `free_housing`, truncated
fn free_housing(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let col = colony_of(sx, t, r)?;
    let v = if truthy(&col) { tonumber(&r.v("colony_field", (col, "free_housing"))?).unwrap_or(0.0) } else { 0.0 };
    Ok(Some(if v < 0.0 { v.ceil() } else { v.floor() }))
}

/// free_jobs <op> n (CFreeJobsTrigger 0x1959b50): the vacancies of the colony's jobs with a
/// workforce (workforce_limit - workforce, summed, at least 0)
fn free_jobs(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let col = colony_of(sx, t, r)?;
    if !truthy(&col) {
        return Ok(Some(0.0));
    }
    let mut sum = 0.0;
    for v in world_list(sx, r.v("colony_field", (col, "pop_jobs"))?)? {
        let j = r.v("obj", ("pop_job", tonumber(&v)))?;
        if !truthy(&j) {
            continue;
        }
        let f = |key: &str| -> R<f64> { Ok(tonumber(&field(sx, &j, key)?).unwrap_or(0.0)) };
        if f("max_workforce")? > 0.0 {
            sum += f("workforce_limit")? - f("workforce")?;
        }
    }
    Ok(Some(f64::max(0.0, sum)))
}

/// the pop amounts of a colony's first job of the type
fn assigned(sx: &Sx, r: &Rt, col: Value, job: &str) -> R<f64> {
    let j = r.v("colony_job", (col, job))?;
    let groups = if truthy(&j) { field(sx, &j, "pop_groups")? } else { j };
    let mut n = 0.0;
    for b in items(&call(sx, "engine.world", "blocks", groups)?)? {
        n += tonumber(&field(sx, &b, "amount")?).unwrap_or(0.0);
    }
    Ok(n)
}

/// num_assigned_jobs = { job = x value <op> n } (CNumAssignedJobsTrigger 0x199b750): the pop
/// amounts of the colony's first job of the type (a country's colonies, a system's colonies
/// summed)
fn num_assigned_jobs(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (Some(job), Some(val)) = (param_text(e, "job"), param(e, "value")) else { return Ok(false) };
    sx.sync()?;
    let mut cols: Vec<Value> = Vec::new();
    let col = colony_of(sx, &t, &r)?;
    if truthy(&col) {
        cols.push(col);
    } else if t.is("country") {
        cols = country_colonies(sx, &r, t.id(sx)?)?.into_iter().map(Value::Number).collect();
    } else if t.is("system") {
        let planets = match sx.e_fn("system_planets")? {
            Some(f) => items(&f.call::<Value>(t.id(sx)?)?)?,
            None => Vec::new(),
        };
        for pid in planets {
            let c = r.v("colony_of", ("planet", pid))?;
            if truthy(&c) {
                cols.push(c);
            }
        }
    } else {
        return Ok(false);
    }
    let mut n = 0.0;
    for c in cols {
        if truthy(&c) && r.b("obj", ("colony", c.clone()))? {
            n += assigned(sx, &r, c, job)?;
        }
    }
    Ok(val.op.compare(n, value(sx, val, ctx)?))
}

pub fn register(b: &mut Builder) {
    // planet class flags read through the planet scope only (is_star, is_asteroid: a ship or
    // colony scope never reaches its planet in the game, `= no` holds; is_astral_scar: false)
    yes_no!(b, "is_star", &["planet"], |sx, t, r| class_flag(r, t.id(sx)?, "star"), other = no);
    yes_no!(b, "is_asteroid", &["planet"], |sx, t, r| class_flag(r, t.id(sx)?, "asteroid"), other = no);
    yes_no!(b, "is_astral_scar", &["planet"], |sx, t, r| class_flag(r, t.id(sx)?, "astral_scar"));
    yes_no!(b, "is_ringworld", &["planet", "colony"], is_ringworld);
    b.trigger("has_climate", has_climate);
    b.trigger("is_moon", is_moon);
    b.trigger("has_moon", has_moon);
    numeric!(b, "planet_size", &["planet", "ship", "colony"], planet_size);
    b.trigger("is_star_class", is_star_class);
    b.trigger("has_planet_modifier", has_planet_modifier);
    yes_no!(b, "has_mining_station", &["planet"], |sx, t, r| station(sx, t, r, Some("shipclass_mining_station")), other = no);
    yes_no!(b, "has_research_station", &["planet"], |sx, t, r| station(sx, t, r, Some("shipclass_research_station")), other = no);
    yes_no!(b, "has_orbital_station", &["planet"], |sx, t, r| station(sx, t, r, None), other = no);
    yes_no!(b, "has_observation_outpost", &["planet", "ship", "colony"], has_observation_outpost);
    b.trigger("has_deposit_for", has_deposit_for);
    // is_deposit_type / has_deposit_category (a deposit): its type / its type's category
    equals_field!(b, "is_deposit_type", &["deposit"], |sx, t, r| r.v("deposit_type", t.id(sx)?));
    equals_field!(b, "has_deposit_category", &["deposit"], |sx, t, r| {
        let ty = r.v("deposit_type", t.id(sx)?)?;
        r.v("deposit_type_field", (ty, "category"))
    });
    b.trigger("has_any_megastructure", has_any_megastructure);
    b.trigger("original_owner", original_owner);
    yes_no!(b, "is_terraforming", &["planet", "ship", "colony"], is_terraforming);
    b.trigger("is_inside_border", is_inside_border);
    b.trigger("is_owned_by", is_owned_by);
    b.trigger("has_ground_combat", has_ground_combat);
    b.trigger("num_districts", num_districts);
    numeric!(b, "free_housing", &["planet", "ship", "colony"], free_housing);
    numeric!(b, "free_jobs", &["planet", "ship", "colony"], free_jobs);
    b.trigger("num_assigned_jobs", num_assigned_jobs);
}

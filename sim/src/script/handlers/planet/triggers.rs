//! The planet package's triggers (`simscript/handlers/planet_triggers.lua`). [V] read in the 4.5.2
//! Linux binary's trigger class, [I] inferred.

use mlua::{Table, Value};

use super::{days_of, items, param, param_text, unquote, vis, vnum, vtext, yes, P};
use crate::script::core::{num, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Stmt, Val};
use crate::script::value::lua_max;
use crate::world::Block;

// ---------------------------------------------------------------------------------------------
// the planet itself

/// the months since the planet's `colonize_date`; None without a colony
fn colony_months(p: &P, sc: Option<&Scope>) -> R<Option<f64>> {
    let (planet, pid) = p.planet_obj(sc);
    if planet.is_none() || p.colony_of_planet(pid)?.is_none() {
        return Ok(None);
    }
    let d0 = p.text(planet, "colonize_date").and_then(|t| days_of(&t));
    let d1 = p.today()?;
    Ok(match (d0, d1) {
        (Some(d0), Some(d1)) => Some(((d1 - d0) / 30.0).floor()),
        _ => None,
    })
}

/// colony_age <op> months (CColonyAgeTrigger): the months since the planet's `colonize_date`;
/// false without a colony
fn colony_age(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let m = colony_months(&p, sx.this(ctx)?.as_ref())?;
    p.cmp(m, e, ctx)
}

/// colony_age_years <op> years
fn colony_age_years(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let m = colony_months(&p, sx.this(ctx)?.as_ref())?;
    p.cmp(m.map(|m| (m / 12.0).floor()), e, ctx)
}

/// colony_type = <key> | <planet scope> (CColonyTypeTrigger): the colony's designation
/// (`final_designation`), or the same as the target planet's
fn colony_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let Some(t) = p.text(c, "final_designation") else { return Ok(false) };
    if let Some(tgt) = p.target(e, ctx)? {
        if p.kind_is(&tgt, "planet") {
            let (c2, _, _) = p.colony_obj(Some(&tgt))?;
            return Ok(c2.is_some() && p.text(c2, "final_designation").as_deref() == Some(&*t));
        }
    }
    Ok(e.value.text() == Some(&*t))
}

/// is_planet = <target> (CIsPlanetTrigger): the scope is the target planet
fn is_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(t) = p.target(e, ctx)? else { return Ok(false) };
    let this = p.this(ctx)?;
    Ok(!this.is_none() && p.kind_is(&t, "planet") && p.kind_is(&this, "planet") && p.id(&t) == p.id(&this))
}

/// `#ids(world.field(planet, key))` compared; no value without a planet
fn planet_count(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, _) = p.planet_obj(sx.this(ctx)?.as_ref());
    p.cmp(planet.map(|_| p.ids_at(planet, key).len() as f64), e, ctx)
}

/// num_deposits <op> n (CNumDepositsTrigger): the planet's deposits
fn num_deposits(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    planet_count(sx, e, ctx, "deposits")
}

/// num_moons <op> n (CNumMoonsTrigger): the planet's `moons`
fn num_moons(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    planet_count(sx, e, ctx, "moons")
}

/// is_primary_star = yes/no (CIsPrimaryStarTrigger): the planet is its system's star (the system's
/// first planet of a star class)
fn is_primary_star(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, pid) = p.planet_obj(sx.this(ctx)?.as_ref());
    if planet.is_none() {
        return Ok(false);
    }
    let star = match p.system_of("planet", pid)? {
        Some(sys) => match p.runtime("star_planet")? {
            Some(f) => vnum(&f.call::<Value>(sys)?),
            None => return crate::script::core::err("attempt to call field 'star_planet' (a nil value)"),
        },
        None => None,
    };
    Ok((star.is_some() && star == pid) == yes(e))
}

/// is_ideal = yes/no (CIsIdealTrigger): the planet class's `ideal = yes` (planet_classes)
fn is_ideal(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, _) = p.planet_obj(sx.this(ctx)?.as_ref());
    if planet.is_none() {
        return Ok(false);
    }
    let cdef = p.def("common/planet_classes", p.text(planet, "planet_class").as_deref())?;
    Ok(vis(&p.dfield(&cdef, "ideal")?, "yes") == yes(e))
}

/// has_planet_class = <class> | <planet scope> (a system: CHasPlanetClassTrigger): a planet of the
/// system is of the class (the target's class)
fn has_planet_class(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "system") {
        return Ok(false);
    }
    sx.sync()?;
    let mut want = e.value.text().map(str::to_string);
    if let Some(t) = p.target(e, ctx)? {
        if p.kind_is(&t, "planet") {
            want = p.text(p.obj("planet", p.id(&t)), "planet_class");
        }
    }
    let Some(want) = want else { return Ok(false) };
    for v in p.fields_text(p.obj("galactic_object", p.id(&sc)), "planet") {
        let planet = p.obj("planet", crate::world::lua_tonumber(v.as_bytes()));
        if planet.is_some() && p.text(planet, "planet_class").as_deref() == Some(&*want) {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------------------------
// the colony's numbers (the colony's own fields: CColony)

fn colony_num(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    p.cmp(p.num(c, key), e, ctx)
}

/// planet_stability <op> n (CPlanetStabilityTrigger): the colony's `stability`
fn planet_stability(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    colony_num(sx, e, ctx, "stability")
}

/// planet_crime <op> n (CPlanetCrimeTrigger): the colony's `crime`
fn planet_crime(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    colony_num(sx, e, ctx, "crime")
}

/// is_occupied_flag = yes/no (CIsOccupiedFlagTrigger): the planet's controller is not its owner
fn is_occupied_flag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let this = sx.this(ctx)?;
    let (planet, pid) = p.planet_obj(this.as_ref());
    if planet.is_none() || p.colony_of_planet(pid)?.is_none() {
        return Ok(false);
    }
    let (o, c) = (p.id_at(planet, "owner"), p.id_at(planet, "controller"));
    Ok((o.is_some() && c.is_some() && o != c) == yes(e))
}

// ---------------------------------------------------------------------------------------------
// jobs

fn job_def(p: &P, jt: Option<&str>) -> R<Value> {
    p.def("common/pop_jobs", jt)
}

/// the job type's category
fn job_category(p: &P, jt: Option<&str>) -> R<Option<String>> {
    let jd = job_def(p, jt)?;
    Ok(vtext(&p.dfield(&jd, "category")?))
}

fn job_of(p: &P, ctx: &Ctx) -> R<Option<Block>> {
    let sc = p.this(ctx)?;
    Ok(if sc.is_none() || !p.kind_is(&sc, "job") { None } else { p.obj("pop_jobs", p.id(&sc)) })
}

/// has_job_category = <category> (a job: CHasJobCategoryTrigger): the job type's `category`
fn has_job_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let Some(j) = job_of(&p, ctx)? else { return Ok(false) };
    let jd = job_def(&p, p.text(Some(j), "type").as_deref())?;
    Ok(truthy(&jd) && vtext(&p.dfield(&jd, "category")?).as_deref() == e.value.text())
}

/// is_job_of_pop_category = { job category } (CIsJobOfPopCategoryTrigger): the job type's
/// category, wherever it is used
fn is_job_of_pop_category(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let jd = job_def(&p, param_text(e, "job"))?;
    let Some(cat) = param_text(e, "category") else { return Ok(false) };
    Ok(truthy(&jd) && vtext(&p.dfield(&jd, "category")?).as_deref() == Some(cat))
}

/// num_pops_assigned_to_job = { pop_group value } (a job: CNumPopsAssignedToJobTrigger): the pops
/// working it (its pop_groups' amounts), or the given pop group's
fn num_pops_assigned_to_job(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let Some(j) = job_of(&p, ctx)? else { return Ok(false) };
    let mut only = None;
    if let Some(x) = param(e, "pop_group") {
        if let Some(t) = x.value.text() {
            only = Some(match p.resolved(t, ctx, Some(x))? {
                Some(sc) => p.id(&sc).unwrap_or(-1.0),
                None => -1.0,
            });
        }
    }
    let mut n = 0.0;
    for b in p.blocks(p.field(Some(j), "pop_groups")) {
        if only.is_none() || p.id_at(Some(b), "pop_group") == only {
            n += p.num(Some(b), "amount").unwrap_or(0.0);
        }
    }
    p.cmp_param(Some(n), param(e, "value"), ctx)
}

/// free_jobs_of_type = { job | category, include_deprioritized_jobs, value } (CFreeJobsOfType):
/// the colony's jobs of the type (or category): their limit (with deprioritized jobs: their
/// maximum) less their workforce
fn free_jobs_of_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let jt = param_text(e, "job");
    let cat = param_text(e, "category");
    let depr = param_text(e, "include_deprioritized_jobs") == Some("yes");
    let mut n = 0.0;
    for j in p.colony_jobs(sx.this(ctx)?.as_ref())? {
        let t = p.text(Some(j), "type");
        let mut is = jt.is_some() && t.as_deref() == jt;
        if !is {
            if let Some(cat) = cat {
                is = job_category(&p, t.as_deref())?.as_deref() == Some(cat);
            }
        }
        if is {
            let wf = p.num(Some(j), "workforce").unwrap_or(0.0);
            let max = if depr { p.num(Some(j), "max_workforce") } else { None };
            let top = max.or_else(|| p.num(Some(j), "workforce_limit"));
            n += lua_max(0.0, top.unwrap_or(0.0) - wf);
        }
    }
    p.cmp_param(Some(n), param(e, "value"), ctx)
}

/// whether the job type has all the tags (`tags`); false when no tag is asked
fn has_tags(p: &P, jt: Option<&str>, want: &[String]) -> R<bool> {
    let jd = job_def(p, jt)?;
    let tags = p.def_names(&jd, "tags")?;
    Ok(want.iter().all(|w| tags.contains(w)) && !want.is_empty())
}

/// the bare values of the parameters' `tags = { ... }`
fn tag_list(sx: &Sx, e: &Stmt) -> R<Vec<String>> {
    let mut out = Vec::new();
    let Some(x) = param(e, "tags") else { return Ok(out) };
    let Val::Block(b) = &x.value else { return Ok(out) };
    // (the bare values are not statements: read from the Lua's table)
    for v in items(&Value::Table(sx.lh(&b.lua)?))? {
        if let Value::Table(v) = v {
            if let Some(t) = vtext(&v.get::<Value>("text")?) {
                out.push(t);
            }
        }
    }
    Ok(out)
}

fn workforce_with_tags(p: &P, pids: &[f64], want: &[String]) -> R<f64> {
    let mut n = 0.0;
    for &pid in pids {
        let sc = p.scope("planet", pid)?;
        for j in p.colony_jobs(Some(&sc))? {
            if has_tags(p, p.text(Some(j), "type").as_deref(), want)? {
                n += p.num(Some(j), "workforce").unwrap_or(0.0);
            }
        }
    }
    Ok(n)
}

/// total_workforce_with_job_tag = { tags = { ... } value } (a colony): the workforce of jobs whose
/// type has all the tags
fn total_workforce_with_job_tag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let Some(pid) = p.planet_id(sx.this(ctx)?.as_ref()) else { return Ok(false) };
    let n = workforce_with_tags(&p, &[pid], &tag_list(sx, e)?)?;
    p.cmp_param(Some(n), param(e, "value"), ctx)
}

/// total_country_workforce_with_job_tag (a country): the same over its colonies
fn total_country_workforce_with_job_tag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "country") {
        return Ok(false);
    }
    sx.sync()?;
    let pids = p.colonies_under(&sc)?;
    let n = workforce_with_tags(&p, &pids, &tag_list(sx, e)?)?;
    p.cmp_param(Some(n), param(e, "value"), ctx)
}

// ---------------------------------------------------------------------------------------------
// the game's own state the simulation does not show

/// is_paused, is_on_galaxy_map (the player's client: paused, viewing the galaxy map): the
/// simulation runs its scripts unpaused and has no map view; false [I]
fn never(_: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    Ok(!yes(e))
}

/// is_scope_set = <target> (CIsScopeSetTrigger): the target resolves to an object
fn is_scope_set(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(t) = e.value.text() else { return Ok(false) };
    let (found, sc) = sx.resolve(t, ctx, Some(&e.lua))?;
    Ok(found && sc.is_some_and(|s| !s.is_none()))
}

/// is_valid = yes/no (a planet, country or army: CIsValidTrigger): the scope's object exists
fn is_valid(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    let ok = !sc.is_none() && ["planet", "country", "army"].iter().any(|k| p.kind_is(&sc, k) && p.obj(k, p.id(&sc)).is_some());
    Ok(ok == yes(e))
}

// ---------------------------------------------------------------------------------------------
// the second batch

/// has_ring = yes/no (CHasRingTrigger): bit 8; another scope: true iff `= no`
fn has_ring(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, _) = p.planet_obj(sx.this(ctx)?.as_ref());
    Ok(match planet {
        None => !yes(e),
        Some(b) => p.planet_bit(b, 8) == yes(e),
    })
}

/// is_terraformed = yes/no (CIsTerraformedTrigger): bit 11; another scope false
fn is_terraformed(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, _) = p.planet_obj(sx.this(ctx)?.as_ref());
    Ok(match planet {
        None => false,
        Some(b) => p.planet_bit(b, 11) == yes(e),
    })
}

/// terraformed_by = <country> (CIsTerraformedByTrigger): the planet's `terraformed_by` [I key]
fn terraformed_by(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, _) = p.planet_obj(sx.this(ctx)?.as_ref());
    let t = p.target(e, ctx)?;
    let (Some(_), Some(t)) = (planet, t) else { return Ok(false) };
    if !p.kind_is(&t, "country") {
        return Ok(false);
    }
    Ok(p.id_at(planet, "terraformed_by") == p.id(&t))
}

/// is_scripted_terraforming = yes/no (CIsScriptedTerraformingTrigger): a terraform process on the
/// planet (its `terraform_process`, engine/construction_planet.lua)
fn is_scripted_terraforming(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, _) = p.planet_obj(sx.this(ctx)?.as_ref());
    Ok(p.blk(planet, "terraform_process").is_some() == yes(e))
}

/// is_in_cluster = <cluster> (CBelongsToClusterTrigger): the system's (a planet's system's)
/// spawning cluster (`cluster` [I key])
fn is_in_cluster(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    let Some(want) = e.value.text() else { return Ok(false) };
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let sys = if p.kind_is(&sc, "system") {
        p.id(&sc)
    } else if p.kind_is(&sc, "planet") {
        p.system_of("planet", p.id(&sc))?
    } else {
        None
    };
    let g = p.obj("galactic_object", sys);
    if g.is_none() {
        return Ok(false);
    }
    if p.fields_text(g, "cluster").iter().any(|x| x == want) {
        return Ok(true);
    }
    let cl = p.blk(g, "cluster");
    Ok(cl.is_some() && p.text(cl, "id").as_deref() == Some(want))
}

fn zone_max(p: &P, zone: Block, district: Option<Block>) -> R<f64> {
    let zd = p.def("common/zones", p.text(Some(zone), "type").as_deref())?;
    let mut max = vnum(&p.dfield(&zd, "max_buildings")?).unwrap_or(3.0);
    if let Some(per) = vnum(&p.dfield(&zd, "districts_per_building")?) {
        if per > 0.0 {
            max = crate::script::value::lua_min(max, (p.num(district, "level").unwrap_or(0.0) / per).floor());
        }
    }
    Ok(max)
}

/// free_building_slots <op> n (CFreeBuildingSlotsTrigger): over the colony's districts' zones, the
/// zone's max buildings less its buildings (no colony: 0)
fn free_building_slots(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let mut n = 0.0;
    for did in p.ids_at(c, "districts") {
        let d = p.obj("districts", Some(did));
        for z in p.district_zones(d) {
            if let Some(zb) = p.obj("zones", Some(z)) {
                n += zone_max(&p, zb, d)? - p.ids_at(Some(zb), "buildings").len() as f64;
            }
        }
    }
    p.cmp(Some(n), e, ctx)
}

/// has_building_construction = yes/no | <building> (CHasBuildingConstructionTrigger): the planet's
/// build queue holds a building or district item; with a type, a building of it
fn has_building_construction(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let this = sx.this(ctx)?;
    let (planet, _) = p.planet_obj(this.as_ref());
    if planet.is_none() || p.colony_obj(this.as_ref())?.0.is_none() {
        return Ok(false);
    }
    let q = p.obj("construction.queue_mgr.queues", p.id_at(planet, "build_queue"));
    let v = e.value.text();
    let mut found = false;
    for iid in p.ids_at(q, "items") {
        let Some(item) = p.obj("construction.item_mgr.items", Some(iid)) else { continue };
        for (k, ent) in p.w.statements(item) {
            let k = p.w.str(k);
            if k == "buildable_district" || k == "buildable_planet_building" || k == "buildable_planet_upgrade_building" {
                if v == Some("yes") || v == Some("no") {
                    found = true;
                } else if k != "buildable_district" && p.text(p.w.block_of(ent), "building").as_deref() == v {
                    found = true;
                }
            }
        }
    }
    if v == Some("no") {
        return Ok(!found);
    }
    Ok(found)
}

/// num_unemployed <op> n (CNumUnemployedTrigger): the colony's `unemploy_pop` (a country: its
/// colonies' sum)
fn num_unemployed(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let pids = if p.kind_is(&sc, "country") {
        p.colonies_under(&sc)?
    } else {
        match p.planet_id(Some(&sc)) {
            Some(pid) => vec![pid],
            None => return Ok(false),
        }
    };
    let mut n = 0.0;
    for pid in pids {
        let c = p.obj("colony", p.colony_of_planet(Some(pid))?);
        n += p.num(c, "unemploy_pop").unwrap_or(0.0);
    }
    p.cmp(Some(n), e, ctx)
}

/// num_housing truncates (CFixedPoint / 100000)
fn num_housing(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let v = p.num(c, "total_housing");
    p.cmp(v.map(|v| if v >= 0.0 { v.floor() } else { -(-v).floor() }), e, ctx)
}

/// the carrier's deposits' resources of a research (CDepositHolder::GetNumResources)
fn deposit_resource(p: &P, sc: Option<&Scope>, res: &str) -> R<Option<f64>> {
    let (planet, _) = p.planet_obj(sc);
    if planet.is_none() {
        return Ok(None);
    }
    let deposit_type = p.runtime("deposit_type")?;
    let mut n = 0.0;
    for did in p.ids_at(planet, "deposits") {
        let Some(f) = &deposit_type else { continue };
        let Some(key) = vtext(&f.call::<Value>(did)?) else { continue };
        let dd = p.def("common/deposits", Some(&key))?;
        for pb in items(&p.dfield(&dd, "resources")?)? {
            let Value::Table(pb) = pb else { continue };
            let k: Value = pb.get("key")?;
            let Value::Table(k) = k else { continue };
            if !truthy(&pb.get::<Value>("op")?) || !vis(&k.get::<Value>("text")?, "produces") {
                continue;
            }
            let value: Value = pb.get("value")?;
            if matches!(value, Value::Table(_)) {
                if let Some(v) = vnum(&p.dfield(&value, res)?) {
                    n += v;
                }
            }
        }
    }
    Ok(Some(n))
}

fn research(sx: &Sx, e: &Stmt, ctx: &Ctx, res: &str) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let v = deposit_resource(&p, sx.this(ctx)?.as_ref(), res)?;
    p.cmp(v, e, ctx)
}

/// num_physics <op> n (CNumPhysicsTrigger)
fn num_physics(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    research(sx, e, ctx, "physics_research")
}

/// num_society <op> n
fn num_society(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    research(sx, e, ctx, "society_research")
}

/// num_engineering <op> n
fn num_engineering(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    research(sx, e, ctx, "engineering_research")
}

/// planet_garrison_strength <op> n (CPlanetGarrisonStrengthTrigger): CColony::CalcArmyPowerFor the
/// carrier's controller: its armies' power on the colony (health x damage [I the formula: the
/// planet view's army power])
fn planet_garrison_strength(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, pid) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    if c.is_none() {
        return Ok(false);
    }
    let planet = p.obj("planet", pid);
    let ctl = p.id_at(planet, "controller").or_else(|| p.id_at(planet, "owner"));
    let mut n = 0.0;
    for aid in p.ids_at(c, "army") {
        let a = p.obj("army", Some(aid));
        if a.is_some() && p.id_at(a, "owner") == ctl {
            let ad = p.def("common/armies", p.text(a, "type").as_deref())?;
            let dmg = vnum(&p.dfield(&ad, "damage")?).unwrap_or(1.0);
            n += p.num(a, "health").unwrap_or(0.0) * dmg / 100.0 * p.num(a, "morale").unwrap_or(100.0) / 100.0;
        }
    }
    p.cmp(Some(n), e, ctx)
}

/// a pop group has happiness (CPopGroup::HasHappiness: its category's `has_happiness` [I]; the
/// save keeps `happiness` for those that have it)
fn has_happiness(p: &P, g: Block) -> bool {
    p.field(Some(g), "happiness").is_some()
}

/// the size-weighted happiness of the colony's pop groups that have one (0 without)
fn avg_happiness(p: &P, pid: f64) -> R<f64> {
    let (mut total, mut sum) = (0.0, 0.0);
    for gid in p.pop_groups(pid)? {
        if let Some(g) = p.obj("pop_groups", Some(gid)) {
            if has_happiness(p, g) {
                let size = p.num(Some(g), "size").unwrap_or(0.0);
                total += size;
                sum += size * p.num(Some(g), "happiness").unwrap_or(0.0);
            }
        }
    }
    Ok(sum / lua_max(1.0, total))
}

/// happiness_planet <op> f (CPlanetHappinessTrigger): the size-weighted happiness of the colony's
/// pop groups that have one (0 without)
fn happiness_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, pid) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let (Some(_), Some(pid)) = (c, pid) else { return Ok(false) };
    let v = avg_happiness(&p, pid)?;
    p.cmp(Some(v), e, ctx)
}

/// planet_happiness_above_threshold = { threshold limit value } (a planet: its happiness less the
/// threshold; a system: the sum over its colonies (those passing `limit`) of
/// max(0, happiness - threshold))
fn planet_happiness_above_threshold(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let th = match param(e, "threshold") {
        Some(x) => p.value(x, ctx)?,
        None => 0.0,
    };
    let v = if p.kind_is(&sc, "planet") {
        let (Some(_), Some(pid)) = (p.colony_obj(Some(&sc))?.0, p.id(&sc)) else { return Ok(false) };
        avg_happiness(&p, pid)? - th
    } else if p.kind_is(&sc, "system") {
        let mut v = 0.0;
        for pid in p.colonies_under(&sc)? {
            let holds = match param(e, "limit") {
                None => true,
                Some(limit) => {
                    let c = sx.push(ctx, Some(p.scope("planet", pid)?));
                    sx.trigger_val(&limit.value, &c)?
                }
            };
            if holds {
                v += lua_max(0.0, avg_happiness(&p, pid)? - th);
            }
        }
        v
    } else {
        return Ok(false);
    };
    p.cmp_param(Some(v), param(e, "value"), ctx)
}

/// pop_group_crime <op> f (CPopGroupCrimeTrigger): a pop group's `crime`; a planet: its pop
/// groups' sum
fn pop_group_crime(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    if p.kind_is(&sc, "pop_group") {
        let g = p.obj("pop_groups", p.id(&sc));
        return p.cmp(Some(p.num(g, "crime").unwrap_or(0.0)), e, ctx);
    }
    if let Some(pid) = p.id_if(&sc, "planet") {
        let mut n = 0.0;
        for gid in p.pop_groups(pid)? {
            n += p.num(p.obj("pop_groups", Some(gid)), "crime").unwrap_or(0.0);
        }
        return p.cmp(Some(n), e, ctx);
    }
    Ok(false)
}

/// pop_group_has_happiness = yes/no (CPopGroupHasHappinessTrigger)
fn pop_group_has_happiness(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "pop_group") {
        return Ok(false);
    }
    sx.sync()?;
    let g = p.obj("pop_groups", p.id(&sc));
    Ok(g.is_some_and(|g| has_happiness(&p, g)) == yes(e))
}

fn is_civilian_cat(p: &P, cat: &str) -> R<bool> {
    let cd = p.def("common/pop_categories", Some(cat))?;
    Ok(vis(&p.dfield(&cd, "is_civilian")?, "yes") || vis(&p.dfield(&cd, "is_unemployment")?, "yes"))
}

/// has_civilian_job_category = yes/no (CHasCivilianJobCategory, a pop group or a job): the
/// category's `is_civilian` (pop_categories) [I key]; neither: true iff `= no`
fn has_civilian_job_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    sx.sync()?;
    let mut cat = None;
    if !sc.is_none() && p.kind_is(&sc, "pop_group") {
        let g = p.obj("pop_groups", p.id(&sc));
        cat = p.text(p.blk(g, "key"), "category");
    } else if !sc.is_none() && p.kind_is(&sc, "job") {
        if let Some(j) = p.obj("pop_jobs", p.id(&sc)) {
            cat = job_category(&p, p.text(Some(j), "type").as_deref())?;
        }
    }
    match cat {
        None => Ok(!yes(e)),
        Some(cat) => Ok(is_civilian_cat(&p, &cat)? == yes(e)),
    }
}

/// `pcall(require, "engine.fleets.colonize")`, its habitability(species, planet)
fn habitability_of(sx: &Sx, species: f64, planet: Option<f64>) -> R<Option<Value>> {
    let Ok(colonize) = sx.module("engine.fleets.colonize") else { return Ok(None) };
    let f: mlua::Function = colonize.get("habitability")?;
    Ok(Some(f.call((species, planet))?))
}

/// habitability = { who value } (CHabitabilityTrigger): the planet's habitability for the target
/// pop group (its `habitability` on its own planet; else its species') or species
/// (engine.fleets.colonize.habitability)
fn habitability(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, pid) = p.planet_obj(sx.this(ctx)?.as_ref());
    if planet.is_none() {
        return Ok(false);
    }
    let Some(who) = p.param_scope(e, "who", ctx)? else { return Ok(false) };
    let mut v = 0.0;
    if let Some(sp) = p.species_of_scope(&who)? {
        if let Some(h) = habitability_of(sx, sp, pid)? {
            if truthy(&h) {
                v = num(&h)?;
            }
        }
    }
    p.cmp_param(Some(v), param(e, "value"), ctx)
}

/// can_live_on_planet = <planet> (CCanLiveOnPlanetTrigger, a pop, pop group or species):
/// CPlanet::SpeciesCanLive: the species' habitability there above 0 [I]
fn can_live_on_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let Some(t) = p.target(e, ctx)? else { return Ok(false) };
    if !p.kind_is(&t, "planet") {
        return Ok(false);
    }
    let sc = p.this(ctx)?;
    let Some(sp) = p.species_of_scope(&sc)? else { return Ok(false) };
    Ok(match habitability_of(sx, sp, p.id(&t))? {
        Some(h) => num(&h)? > 0.0,
        None => false,
    })
}

/// engine.fleets.stations' colonizable(planet), None when there is none
fn colonizable(sx: &Sx) -> Option<mlua::Function> {
    match sx.module("engine.fleets.stations").ok()?.get::<Value>("colonizable") {
        Ok(Value::Function(f)) => Some(f),
        _ => None,
    }
}

/// can_colonize = { who status } (CCanColonizeTrigger): CPlanet::CanColonize(who): not owned,
/// colonizable, inside the country's borders, a species of it can live there [I the tests:
/// engine.fleets.colonize.check's]
fn can_colonize(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, pid) = p.planet_obj(sx.this(ctx)?.as_ref());
    let who = p.param_scope(e, "who", ctx)?;
    let (Some(_), Some(who)) = (planet, who) else { return Ok(false) };
    let Some(country) = p.id_if(&who, "country") else { return Ok(false) };
    let mut ok = p.id_at(planet, "owner").is_none();
    if ok {
        if let Some(f) = colonizable(sx) {
            ok = truthy(&f.call::<Value>(pid)?);
        }
    }
    let sys = p.num(p.blk(planet, "coordinate"), "origin");
    if ok {
        ok = p.index("system_owner", sys)? == Some(country);
    }
    if ok {
        ok = false;
        if let Some(sp) = p.founder_species(country)? {
            if let Some(h) = habitability_of(sx, sp, pid)? {
                ok = num(&h)? > 0.0;
            }
        }
    }
    let status = param(e, "status").is_none() || param_text(e, "status") != Some("no");
    Ok(ok == status)
}

/// controlled_colonizable <op> n (CColonizableControlled): the planets of the country's controlled
/// systems without a colony that can be colonized
fn controlled_colonizable(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(country) = p.this_id(ctx, "country")? else { return Ok(false) };
    sx.sync()?;
    let test = colonizable(sx);
    let mut n = 0.0;
    // (the controlled systems: engine.world's system_owner)
    let mut systems = Vec::new();
    if let Value::Table(t) = p.lw()?.get::<Value>("system_owner")? {
        for pair in t.pairs::<Value, Value>() {
            let (sys, owner) = pair?;
            if vnum(&owner) == Some(country) {
                if let Some(s) = vnum(&sys) {
                    systems.push(s);
                }
            }
        }
    }
    systems.sort_by(f64::total_cmp);
    for sys in systems {
        let planets = sx.e_call("system_planets", sys)?;
        for pid in super::numbers(&planets)? {
            if p.colony_of_planet(Some(pid))?.is_none() {
                if let Some(f) = &test {
                    if truthy(&f.call::<Value>(pid)?) {
                        n += 1.0;
                    }
                }
            }
        }
    }
    p.cmp(Some(n), e, ctx)
}

/// can_work_specific_job = <job> (CCanWorkSpecificJobTrigger, a pop group): CPopGroup::
/// CanWorkJob: the job's category is one the group's category can fill (`can_fill_<cat>_job`) and
/// the job's possible triggers hold [I: the category test here]
fn can_work_specific_job(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let id = p.this_id(ctx, "pop_group")?;
    let (Some(id), Some(job)) = (id, e.value.text()) else { return Ok(false) };
    sx.sync()?;
    let g = p.obj("pop_groups", Some(id));
    let jd = job_def(&p, Some(job))?;
    if g.is_none() || !truthy(&jd) {
        return Ok(false);
    }
    Ok(match vtext(&p.dfield(&jd, "category")?) {
        Some(cat) => p.is(g, &format!("can_fill_{cat}_job"), "yes"),
        None => false,
    })
}

/// the ethics of a country or pop group; None for another scope
fn ethics_of(p: &P, sc: &Scope) -> Option<Vec<String>> {
    let store = if p.kind_is(sc, "country") {
        "country"
    } else if p.kind_is(sc, "pop_group") {
        "pop_groups"
    } else {
        return None;
    };
    let ethos = p.blk(p.obj(store, p.id(sc)), "ethos");
    Some(p.list(p.field(ethos, "ethics")).iter().map(|v| unquote(v)).collect())
}

/// has_ethos = <target> (a country or pop group: CHasEthosTrigger): every ethic of the target's is
/// the scope's
fn has_ethos(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let this = p.this(ctx)?;
    let mine = if this.is_none() { None } else { ethics_of(&p, &this) };
    let theirs = p.target(e, ctx)?.and_then(|t| ethics_of(&p, &t));
    let (Some(mine), Some(theirs)) = (mine, theirs) else { return Ok(false) };
    Ok(theirs.iter().all(|k| mine.contains(k)))
}

/// `x:gsub("^ethic_fanatic_", "ethic_")`
fn base_ethic(x: &str) -> String {
    match x.strip_prefix("ethic_fanatic_") {
        Some(rest) => format!("ethic_{rest}"),
        None => x.to_string(),
    }
}

/// ethos (deprecated; pop_ethics_divergence) <op> f (CPopEthicsDivergenceTrigger): the share of
/// the colony's pops (by their ethos' pop counts) not of the owner's ethics; no pops: false
fn ethos(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let this = sx.this(ctx)?;
    let (planet, pid) = p.planet_obj(this.as_ref());
    let Some(pid) = pid else { return Ok(false) };
    if planet.is_none() || p.colony_obj(this.as_ref())?.0.is_none() {
        return Ok(false);
    }
    let mut own = Vec::new();
    if let Some(owner) = p.id_at(planet, "owner") {
        let sc = p.scope("country", owner)?;
        own = ethics_of(&p, &sc).unwrap_or_default().iter().map(|k| base_ethic(k)).collect();
    }
    let (mut total, mut matched) = (0.0, 0.0);
    for gid in p.pop_groups(pid)? {
        let Some(g) = p.obj("pop_groups", Some(gid)) else { continue };
        total += p.num(Some(g), "size").unwrap_or(0.0);
        let ethos = p.blk(Some(g), "ethos");
        let names = p.list(p.field(ethos, "ethics"));
        let counts = p.list(p.field(ethos, "pops"));
        for (i, nm) in names.iter().enumerate() {
            if own.contains(&base_ethic(&unquote(nm))) {
                matched += counts.get(i).and_then(|c| crate::world::lua_tonumber(c.as_bytes())).unwrap_or(0.0);
            }
        }
    }
    if total <= 0.0 {
        return Ok(false);
    }
    p.cmp(Some((total - matched) / total), e, ctx)
}

/// has_holding = { holding owner } (CHasHoldingTrigger): the colony has a building of the type
/// owned by `owner` (any / none: any holding of it) (a holding: a building with `owner`)
fn has_holding(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let who = p.param_country(e, "owner", ctx)?;
    let (Some(c), Some(who)) = (c, who) else { return Ok(false) };
    let h = p.holdings(c, who);
    let want = param_text(e, "holding").unwrap_or("any");
    Ok(match want {
        "any" => !h.is_empty(),
        "none" => h.is_empty(),
        _ => h.iter().any(|t| t == want),
    })
}

/// branch_office_value = { who value } (CBranchOfficeValueTrigger): CColony::
/// CalcBranchOfficeValue: the colony's pops' share of the value [I: its pops / 100 here]
fn branch_office_value(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let who = p.param_country(e, "who", ctx)?;
    if c.is_none() || who.is_none() {
        return Ok(false);
    }
    p.cmp_param(Some(p.num(c, "num_sapient_pops").unwrap_or(0.0) / 100.0), param(e, "value"), ctx)
}

/// free_branch_office_building_slots <op> n: the branch office's max buildings (the planet's pops:
/// one a 400 [I]) less its owner's buildings there
fn free_branch_office_building_slots(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, pid) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let owner = match pid {
        Some(pid) => p.branch_office_owner(Some(pid))?,
        None => None,
    };
    let (Some(c), Some(owner)) = (c, owner) else { return p.cmp(Some(0.0), e, ctx) };
    let max = (p.num(Some(c), "num_sapient_pops").unwrap_or(0.0) / 400.0).floor();
    p.cmp(Some(max - p.holdings(c, owner).len() as f64), e, ctx)
}

/// `E.relation and E.relation(a, b)`
fn relation(sx: &Sx, a: Option<f64>, b: Option<f64>) -> R<Value> {
    match sx.e_fn("relation")? {
        Some(f) => f.call((a, b)),
        None => Ok(Value::Nil),
    }
}

/// num_taken_planets = { target value } (CNumTakenPlanetsTrigger): the target's relation towards
/// the scope country's `conquered_planets` [I the relation's key]
fn num_taken_planets(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(country) = p.this_id(ctx, "country")? else { return Ok(false) };
    sx.sync()?;
    let Some(t) = p.param_country(e, "target", ctx)? else { return Ok(false) };
    let rel = relation(sx, Some(t), Some(country))?;
    let n = if truthy(&rel) { vnum(&p.call("field", (rel, "conquered_planets"))?).unwrap_or(0.0) } else { 0.0 };
    p.cmp_param(Some(n), param(e, "value"), ctx)
}

/// ai_terraform_plans <op> n (CAITerraformPlans): the AI's terraform plans; the simulation's AI
/// makes none: 0 for an AI country, no value (false) for a player [I]
fn ai_terraform_plans(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(country) = p.this_id(ctx, "country")? else { return Ok(false) };
    let pl = p.meta("player")?;
    if matches!(pl, Value::Table(_) | Value::Other(_)) {
        let blocks = p.call("blocks", pl)?;
        for b in items(&blocks)? {
            if vnum(&p.call("field", (b, "country"))?) == Some(country) {
                return Ok(false);
            }
        }
    }
    p.cmp(Some(0.0), e, ctx)
}

const STORM: [&str; 6] = [
    "building_storm_resistant_mines",
    "building_advanced_storm_resistant_mines",
    "building_storm_resistant_generator",
    "building_advanced_storm_resistant_generator",
    "building_storm_resistant_farm",
    "building_advanced_storm_resistant_farm",
];

/// num_storm_exploitation_buildings <op> n: the storm_resistant_mines / _generator / _farm
/// buildings and their advanced_ variants on the colony (a country: its colonies)
fn num_storm_exploitation_buildings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let pids = if p.kind_is(&sc, "country") { p.colonies_under(&sc)? } else { p.planet_id(Some(&sc)).into_iter().collect() };
    let mut n = 0.0;
    for pid in pids {
        let Some(c) = p.obj("colony", p.colony_of_planet(Some(pid))?) else { continue };
        for b in p.buildings(c) {
            let t = p.text(Some(b.block), "type").unwrap_or_else(|| "nil".to_string());
            if STORM.contains(&&*t) || STORM.contains(&&*format!("building_{t}")) {
                n += 1.0;
            }
        }
    }
    p.cmp(Some(n), e, ctx)
}

/// check_economic_production_modifier_for_job = { job resource species_modifiers_only value }
/// (CCheckEconomicModifierValueTrigger): the colony's job's economic mult modifiers for the
/// resource(s): 1 + the modifier `planet_jobs_<resource>_produces_mult` [I the modifiers read]
fn check_economic_production_modifier_for_job(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let this = p.this(ctx)?;
    let (_, mut cid, _) = p.colony_obj(Some(&this))?;
    if !this.is_none() && p.kind_is(&this, "pop_group") {
        cid = p.id_at(p.obj("pop_groups", p.id(&this)), "planet");
    }
    let Some(cid) = cid else { return Ok(false) };
    let modifier = sx.e_fn("modifier")?;
    let m = |k: &str| -> R<f64> {
        Ok(match &modifier {
            Some(f) => vnum(&f.call::<Value>(("colony", cid, format!("planet_jobs_{k}_produces_mult")))?).unwrap_or(0.0),
            None => 0.0,
        })
    };
    let v = match param(e, "resource") {
        None => None,
        Some(r) => match &r.value {
            Val::Text(t) => Some(1.0 + m(&t.s)?),
            Val::Block(b) => {
                let mut v = 0.0;
                for x in &b.stmts {
                    let per = 1.0 + m(&x.key)?;
                    v += per * x.value.text().and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(0.0);
                }
                Some(v)
            }
        },
    };
    p.cmp_param(v, param(e, "value"), ctx)
}

/// has_picked_auto_mod_habitability = yes/no (a pop group): its species has an auto-mod
/// habitability trait (`trait_auto_hab_*`) [I]
fn has_picked_auto_mod_habitability(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "pop_group") {
        return Ok(false);
    }
    sx.sync()?;
    let s = p.obj("species", p.e_species_of(&sc)?);
    let traits = p.blk(s, "traits");
    let got = p.fields_text(traits, "trait").iter().any(|t| t.starts_with("trait_auto_mod_"));
    Ok(got == yes(e))
}

/// `E.species_right(country, species, key)`, None when E has no species_right
fn species_right(sx: &Sx, country: Option<f64>, species: f64, key: &str) -> R<Option<Value>> {
    match sx.e_fn("species_right")? {
        Some(f) => Ok(Some(f.call((country, species, key))?)),
        None => Ok(None),
    }
}

/// has_colonization_control = { type country } (a pop group, leader or species): the country's
/// species rights for the species: `type = <x>` the current colonization_control is it; a bool:
/// the species cannot colonize (colonization_control_yes)
fn has_colonization_control(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let sp = p.species_of_scope(&sc)?;
    let c = if param_text(e, "country").is_some() { p.param_country(e, "country", ctx)? } else { p.owner_country(ctx)? };
    let (Some(sp), Some(c)) = (sp, c) else { return Ok(false) };
    let Some(cur) = species_right(sx, Some(c), sp, "colonization_control")? else { return Ok(false) };
    Ok(match param_text(e, "type") {
        Some(v @ ("yes" | "no")) => vis(&cur, "colonization_control_yes") == (v == "yes"),
        Some(v) => vis(&cur, v),
        None => cur.is_nil(),
    })
}

/// former_colonization_control_type = <type> (a pop group): the owner's species rights' former
/// colonization control (`former_colonization_control`)
fn former_colonization_control_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    let Some(want) = e.value.text() else { return Ok(false) };
    if sc.is_none() || !p.kind_is(&sc, "pop_group") {
        return Ok(false);
    }
    sx.sync()?;
    let sp = p.species_of_scope(&sc)?;
    let o = p.resolved("owner", ctx, None)?;
    let (Some(sp), Some(o)) = (sp, o) else { return Ok(false) };
    Ok(match species_right(sx, p.id(&o), sp, "former_colonization_control")? {
        Some(v) => vis(&v, want),
        None => false,
    })
}

/// has_background_job = <job> | yes (a leader: CHasBackgroundJobTrigger): the leader's background
/// job (`job`, the leader's save key for it) is the job; yes: any
fn has_background_job(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let id = p.this_id(ctx, "leader")?;
    let (Some(id), Some(want)) = (id, e.value.text()) else { return Ok(false) };
    sx.sync()?;
    let j = p.text(p.obj("leader", Some(id)), "job");
    if want == "yes" {
        return Ok(j.is_some());
    }
    Ok(j.as_deref() == Some(want))
}

/// is_background_planet = <planet | colony> (a leader): its background_planet's colony is the
/// target's
fn is_background_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(id) = p.this_id(ctx, "leader")? else { return Ok(false) };
    sx.sync()?;
    let t = p.target(e, ctx)?;
    let bp = p.carrier_ref(p.blk(p.obj("leader", Some(id)), "background_planet"));
    let (Some(t), Some(bp)) = (t, bp) else { return Ok(false) };
    if !p.kind_is(&t, "planet") {
        return Ok(false);
    }
    let (c1, c2) = (p.colony_of_planet(Some(bp))?, p.colony_of_planet(p.id(&t))?);
    Ok(c1.is_some() && c1 == c2)
}

/// is_last_building_changed_capital = yes/no (a colony): its last changed building
/// (`last_building_changed` [I key]) is a capital building; none: false
fn is_last_building_changed_capital(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (c, _, _) = p.colony_obj(sx.this(ctx)?.as_ref())?;
    let Some(t) = p.text(c, "last_building_changed") else { return Ok(false) };
    let d = p.def("common/buildings", Some(&t))?;
    Ok(vis(&p.dfield(&d, "capital")?, "yes") == yes(e))
}

/// whether the `{ type id }` block names the scope
fn located_at(p: &P, loc: Option<Block>, sc: &Scope) -> bool {
    let id = p.id(sc);
    loc.is_some() && p.text(loc, "type").as_deref() == Some(&*p.data(sc).kind) && id.is_some() && p.id_at(loc, "id") == id
}

/// is_custom_capital_location = yes/no (a planet, ship, fleet or system): the owner's (a ship's,
/// fleet's: controller's) `custom_capital_location = { type id }` is the scope [I key]
fn is_custom_capital_location(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let link = if p.kind_is(&sc, "planet") { "owner" } else { "controller" };
    let mut o = p.resolved(link, ctx, None)?;
    if p.kind_is(&sc, "system") {
        let so = p.index("system_owner", p.id(&sc))?;
        o = p.scope_opt("country", so)?.filter(|s| !s.is_none());
    }
    let Some(o) = o else { return Ok(false) };
    let loc = p.blk(p.obj("country", p.id(&o)), "custom_capital_location");
    Ok(located_at(&p, loc, &sc) == yes(e))
}

/// has_point_of_interest = { poi } (CHasPointOfInterestedTrigger): the scope's country has a point
/// of interest of the id
fn has_point_of_interest(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    sx.sync()?;
    let c = p.scope_country(ctx)?;
    let (Some(c), Some(id)) = (c, param_text(e, "poi")) else { return Ok(false) };
    Ok(p.pois(Some(c)).into_iter().any(|b| p.text(Some(b), "id").as_deref() == Some(id)))
}

/// is_point_of_interest = { owner id event_chain } (CIsPointOfInterestedTrigger): a point of
/// interest of the owner (matching id and event chain when given) located at the scope
fn is_point_of_interest(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let Some(o) = p.param_country(e, "owner", ctx)? else { return Ok(false) };
    let id = param_text(e, "id");
    let chain = param_text(e, "event_chain");
    for b in p.pois(Some(o)) {
        let loc = p.blk(Some(b), "location");
        if (id.is_none() || p.text(Some(b), "id").as_deref() == id)
            && (chain.is_none() || p.text(Some(b), "event_chain").as_deref() == chain)
            && located_at(&p, loc, &sc)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// is_being_surveyed = { who } (CIsBeingSurveyedTrigger): another fleet of the fleet's controller
/// has a survey order on the planet (`survey_planet_order` [I key])
fn is_being_surveyed(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "planet") {
        return Ok(false);
    }
    sx.sync()?;
    let Some(who) = p.param_scope(e, "who", ctx)? else { return Ok(false) };
    let Some(who) = p.id_if(&who, "fleet") else { return Ok(false) };
    let owners: Option<Table> = match p.lw()?.get::<Value>("fleet_owner")? {
        Value::Table(t) => Some(t),
        _ => None,
    };
    let Some(owners) = owners else { return Ok(false) };
    let owner = vnum(&owners.get::<Value>(who)?);
    let planet = p.id(&sc);
    for fid in p.w.all("fleet") {
        let fid = fid as f64;
        if fid != who && vnum(&owners.get::<Value>(fid)?) == owner {
            let f = p.obj("fleet", Some(fid));
            let orders = p.field(f, "fleet_actions").or_else(|| p.field(f, "orders"));
            for ob in p.blocks(orders) {
                let sv = p.blk(Some(ob), "survey_planet_order");
                if sv.is_some() && p.id_at(sv, "planet") == planet {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// is_capitals_connected_through_relay_network = <country>: the relation's capitals connected by
/// hyper relays (the relation's `relay_network = yes` [I key])
fn is_capitals_connected_through_relay_network(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(country) = p.this_id(ctx, "country")? else { return Ok(false) };
    sx.sync()?;
    let Some(t) = p.target(e, ctx)? else { return Ok(false) };
    let Some(t) = p.id_if(&t, "country") else { return Ok(false) };
    let rel = relation(sx, Some(country), Some(t))?;
    if rel.is_nil() {
        return Ok(false);
    }
    Ok(vis(&p.call("field", (rel, "relay_network"))?, "yes"))
}

/// is_in_sensor_range_of_country = <country> (CInSensorRangeOfCountryTrigger): the planet's or
/// system's system in the country's sensor range (a system it owns or has a station in [I]); a
/// fleet or ship: in such a system
fn is_in_sensor_range_of_country(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let Some(t) = p.target(e, ctx)? else { return Ok(false) };
    let Some(t) = p.id_if(&t, "country") else { return Ok(false) };
    let sys = if p.kind_is(&sc, "system") { p.id(&sc) } else { p.system_of(&p.data(&sc).kind, p.id(&sc))? };
    let Some(sys) = sys else { return Ok(false) };
    let Some(f) = sx.e_fn("systems_within_border")? else { return Ok(false) };
    Ok(super::numbers(&f.call::<Value>(t)?)?.contains(&sys))
}

/// valid_planet_killer_target = <planet> (a fleet: CDestroyPlanetFleetOrder::IsPossible): the
/// fleet has a planet killer weapon and the planet is not a star [I the tests]
fn valid_planet_killer_target(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(fleet) = p.this_id(ctx, "fleet")? else { return Ok(false) };
    sx.sync()?;
    let Some(t) = p.target(e, ctx)? else { return Ok(false) };
    let Some(t) = p.id_if(&t, "planet") else { return Ok(false) };
    if let Some(f) = p.runtime("planet_class_flag")? {
        if truthy(&f.call::<Value>((t, "star"))?) {
            return Ok(false);
        }
    }
    let Some(fleet_ships) = p.runtime("fleet_ships")? else {
        return crate::script::core::err("attempt to call field 'fleet_ships' (a nil value)");
    };
    for sh in super::numbers(&fleet_ships.call::<Value>(fleet)?)? {
        let s = p.obj("ships", Some(sh));
        if s.is_none() {
            continue;
        }
        let d = p.obj("ship_design", p.id_at(s, "ship_design"));
        for sec in p.blocks(p.field(d, "section")) {
            for cmp in p.blocks(p.field(Some(sec), "component")) {
                if p.text(Some(cmp), "template").is_some_and(|t| t.contains("PLANET_KILLER")) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// built_on_planet = yes/no (a megastructure: its `planet` set)
fn built_on_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "megastructure") {
        return Ok(false);
    }
    sx.sync()?;
    let m = p.obj("megastructures", p.id(&sc));
    Ok(p.id_at(m, "planet").is_some() == yes(e))
}

pub(super) fn register(b: &mut Builder) {
    b.trigger("colony_age", colony_age);
    b.trigger("colony_age_years", colony_age_years);
    b.trigger("colony_type", colony_type);
    b.trigger("is_planet", is_planet);
    b.trigger("num_deposits", num_deposits);
    b.trigger("num_moons", num_moons);
    b.trigger("is_primary_star", is_primary_star);
    b.trigger("is_ideal", is_ideal);
    b.trigger("has_planet_class", has_planet_class);
    b.trigger("planet_stability", planet_stability);
    b.trigger("planet_crime", planet_crime);
    b.trigger("is_occupied_flag", is_occupied_flag);
    b.trigger("has_job_category", has_job_category);
    b.trigger("is_job_of_pop_category", is_job_of_pop_category);
    b.trigger("num_pops_assigned_to_job", num_pops_assigned_to_job);
    b.trigger("free_jobs_of_type", free_jobs_of_type);
    b.trigger("total_workforce_with_job_tag", total_workforce_with_job_tag);
    b.trigger("total_country_workforce_with_job_tag", total_country_workforce_with_job_tag);
    b.trigger("is_paused", never);
    b.trigger("is_on_galaxy_map", never);
    b.trigger("is_scope_set", is_scope_set);
    b.trigger("is_valid", is_valid);
    b.trigger("has_ring", has_ring);
    b.trigger("is_terraformed", is_terraformed);
    b.trigger("terraformed_by", terraformed_by);
    b.trigger("is_scripted_terraforming", is_scripted_terraforming);
    b.trigger("is_in_cluster", is_in_cluster);
    b.trigger("free_building_slots", free_building_slots);
    b.trigger("has_building_construction", has_building_construction);
    b.trigger("num_unemployed", num_unemployed);
    b.trigger("num_housing", num_housing);
    b.trigger("num_physics", num_physics);
    b.trigger("num_society", num_society);
    b.trigger("num_engineering", num_engineering);
    b.trigger("planet_garrison_strength", planet_garrison_strength);
    b.trigger("happiness_planet", happiness_planet);
    b.trigger("planet_happiness_above_threshold", planet_happiness_above_threshold);
    b.trigger("pop_group_crime", pop_group_crime);
    b.trigger("pop_group_has_happiness", pop_group_has_happiness);
    b.trigger("has_civilian_job_category", has_civilian_job_category);
    b.trigger("habitability", habitability);
    b.trigger("can_live_on_planet", can_live_on_planet);
    b.trigger("can_colonize", can_colonize);
    b.trigger("controlled_colonizable", controlled_colonizable);
    b.trigger("can_work_specific_job", can_work_specific_job);
    b.trigger("has_ethos", has_ethos);
    b.trigger("ethos", ethos);
    b.trigger("has_holding", has_holding);
    b.trigger("branch_office_value", branch_office_value);
    b.trigger("free_branch_office_building_slots", free_branch_office_building_slots);
    b.trigger("num_taken_planets", num_taken_planets);
    b.trigger("ai_terraform_plans", ai_terraform_plans);
    b.trigger("num_storm_exploitation_buildings", num_storm_exploitation_buildings);
    b.trigger("check_economic_production_modifier_for_job", check_economic_production_modifier_for_job);
    b.trigger("has_picked_auto_mod_habitability", has_picked_auto_mod_habitability);
    b.trigger("has_colonization_control", has_colonization_control);
    b.trigger("former_colonization_control_type", former_colonization_control_type);
    b.trigger("has_background_job", has_background_job);
    b.trigger("is_background_planet", is_background_planet);
    b.trigger("is_last_building_changed_capital", is_last_building_changed_capital);
    b.trigger("is_custom_capital_location", is_custom_capital_location);
    b.trigger("has_point_of_interest", has_point_of_interest);
    b.trigger("is_point_of_interest", is_point_of_interest);
    b.trigger("is_being_surveyed", is_being_surveyed);
    b.trigger("is_capitals_connected_through_relay_network", is_capitals_connected_through_relay_network);
    b.trigger("is_in_sensor_range_of_country", is_in_sensor_range_of_country);
    b.trigger("valid_planet_killer_target", valid_planet_killer_target);
    b.trigger("built_on_planet", built_on_planet);
}

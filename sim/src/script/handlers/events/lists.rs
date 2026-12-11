//! The area's lists (every_, random_, ordered_, any_, count_ of each) and scope links
//! (`events.lua`'s first two sections).

use super::{rf, tostr, Ex};
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;

pub fn register(b: &mut Builder) {
    b.list("astral_rift", astral_rifts);
    b.list("cosmic_storm", cosmic_storms);
    b.list("cosmic_storm_start_position", storm_free_systems);
    b.list("cosmic_storm_end_position", storm_free_systems);
    b.list("exhibit", exhibits);
    b.list("first_contact", first_contacts);
    b.list("issued_mission", issued_missions);
    b.list("owned_mission", owned_missions);
    b.list("system_in_cosmic_storm_influence_field", field_systems);
    b.list("targeting_situation", targeting_situations);

    b.link("astral_rift", astral_rift);
    b.link("excavator_fleet", excavator_fleet);
    b.link("explorer", explorer);
    b.link("issuer", issuer);
    b.link("last_created_cosmic_storm", last_created_cosmic_storm);
    b.link("last_created_cosmic_storm_influence_field", last_created_field);
}

// ---------------------------------------------------------------------------------------------
// lists

/// every astral rift (CAstralRiftListBuilder [I])
fn astral_rifts(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    x.scopes("astral_rift", &x.all_of("astral_rift")?)
}

/// every cosmic storm in the galaxy (CCosmicStormManager::GetStorms [V])
fn cosmic_storms(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    x.scopes("cosmic_storm", &x.all_of("cosmic_storm")?)
}

/// the systems a storm can start or end in: the galaxy's systems without a storm of their own and
/// outside every storm's influence [I: the list builders' conditions not read]
fn storm_free_systems(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    let mut out = Vec::new();
    for id in x.all("system")? {
        let g = x.object("system", id)?;
        if g.truthy() && x.fref(&g, "storm")?.is_none() {
            out.push(x.scope("system", id)?);
        }
    }
    Ok(out)
}

/// a country's collected exhibits (CExhibitListBuilder: CGrandArchiveCountryModule::
/// GetCollectedExhibits [V]; the module's `exhibits = { ids }`)
fn exhibits(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.country_of(sc)? else { return Ok(Vec::new()) };
    if !c.truthy() {
        return Ok(Vec::new());
    }
    let ga = x.archive(&c, false)?;
    if !ga.truthy() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for id in x.id_list(&ga, "exhibits")? {
        let e = x.object("exhibit", id)?;
        if e.truthy() && x.field(&e, "specimen")?.truthy() {
            out.push(x.scope("exhibit", id)?);
        }
    }
    Ok(out)
}

/// the first contacts a country is engaging in, active and complete (the contacts it owns)
pub(super) fn first_contacts(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    let Some((cid, _)) = x.country_of(sc)? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for id in x.all("first_contact")? {
        let fc = x.object("first_contact", id)?;
        if fc.truthy() && x.fref(&fc, "owner")? == Some(cid) {
            out.push(x.scope("first_contact", id)?);
        }
    }
    Ok(out)
}

/// the missions a country issued (CMission `issuer`) and the ones it has (`operator` [I])
fn missions_by(sx: &Sx, sc: Option<&Scope>, field: &str) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    let Some((cid, _)) = x.country_of(sc)? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for id in x.all_of("mission")? {
        let m = x.object("mission", id)?;
        if x.fref(&m, field)? == Some(cid) {
            out.push(x.scope("mission", id)?);
        }
    }
    Ok(out)
}

fn issued_missions(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    missions_by(sx, sc, "issuer")
}

fn owned_missions(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    missions_by(sx, sc, "operator")
}

/// the systems an influence field covers: its center's system and the systems within its radius
/// of it [I: CCosmicStormInfluenceField's influence_groups are not read]
fn field_systems(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    let f = x.obj(sc, "cosmic_storm_influence_field")?;
    if !f.truthy() {
        return Ok(Vec::new());
    }
    x.scopes("system", &x.field_systems(&f)?)
}

/// the situations targeting a colony carrier (a planet or a ship: CTargetingSituationListBuilder
/// [V]: the situations whose `target` is it)
fn targeting_situations(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Ex::new(sx)?;
    let Some(sc) = sc else { return Ok(Vec::new()) };
    let ty = if x.kind_is(sc, "planet") {
        "planet"
    } else if x.kind_is(sc, "ship") {
        "ship"
    } else {
        return Ok(Vec::new());
    };
    let want = x.id(sc);
    let mut out = Vec::new();
    for id in x.all_of("situation")? {
        let s = x.object("situation", id)?;
        let tg = x.field(&s, "target")?;
        if tg.is_block() && tostr(&x.field(&tg, "type")?).as_deref() == Some(ty) && x.fnum(&tg, "id")?.is_some_and(|n| Some(n) == want) {
            out.push(x.scope("situation", id)?);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// links

/// astral_rift: the astral rift in a system (its coordinate's origin), or the one a leader is
/// exploring (the rift's `leader`) [I]
pub(super) fn astral_rift(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let x = Ex::new(sx)?;
    let Some(cur) = cur else { return Ok(None) };
    if cur.is_none() {
        return Ok(None);
    }
    let sys = x.kind_is(cur, "system");
    let leader = x.kind_is(cur, "leader");
    let id = x.id(cur);
    for rid in x.all_of("astral_rift")? {
        let r = x.object("astral_rift", rid)?;
        if (sys && id.is_some() && x.origin_of(&r, "coordinate")? == id) || (leader && id.is_some() && x.fref(&r, "leader")? == id) {
            return Ok(Some(x.scope("astral_rift", rid)?));
        }
    }
    Ok(None)
}

/// `(id and world.object(kind, id)) and S(kind, id) or nil`
fn linked(x: &Ex, kind: &str, id: Option<f64>) -> R<Option<Scope>> {
    match id {
        Some(id) if x.object(kind, id)?.truthy() => Ok(Some(x.scope(kind, id)?)),
        _ => Ok(None),
    }
}

/// excavator_fleet: the fleet excavating an arc site (`excavator_fleet`)
fn excavator_fleet(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let x = Ex::new(sx)?;
    let s = x.obj(cur, "archaeological_site")?;
    let f = if s.truthy() { x.fref(&s, "excavator_fleet")? } else { None };
    linked(&x, "fleet", f)
}

/// explorer: the country whose leader is exploring, or explored, an astral rift (`explorer`)
fn explorer(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let x = Ex::new(sx)?;
    let r = x.obj(cur, "astral_rift")?;
    let c = if r.truthy() { x.fref(&r, "explorer")? } else { None };
    linked(&x, "country", c)
}

/// issuer: a mission's issuer (`issuer`)
fn issuer(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let x = Ex::new(sx)?;
    let m = x.obj(cur, "mission")?;
    let c = if m.truthy() { x.fref(&m, "issuer")? } else { None };
    linked(&x, "country", c)
}

/// last_created_cosmic_storm / _influence_field: the save's `last_created_cosmic_storm` (the
/// game's last created; the effects set it)
fn last_created_cosmic_storm(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let x = Ex::new(sx)?;
    let id = rf(&x.meta("last_created_cosmic_storm")?);
    linked(&x, "cosmic_storm", id)
}

fn last_created_field(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let x = Ex::new(sx)?;
    let id = rf(&x.meta("last_created_cosmic_storm_influence_field")?);
    linked(&x, "cosmic_storm_influence_field", id)
}


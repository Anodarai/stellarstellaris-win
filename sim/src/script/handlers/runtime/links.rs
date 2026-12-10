//! The scope links and lists.

use mlua::Value;

use super::base::*;
use crate::script::core::{err, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;

/// The scope a link or list is asked of.
fn cur(sx: &Sx, sc: Option<&Scope>) -> R<This> {
    match sc {
        Some(s) => Ok(of(sx, s)),
        None => err("attempt to index local 'cur' (a nil value)"),
    }
}

fn country(sx: &Sx, id: &Value) -> R<Option<Scope>> {
    Ok(if truthy(id) { Some(scope(sx, "country", id)?) } else { None })
}

/// The scope of an object that exists: `(id and r.obj(kind, id)) and S(kind, id) or nil`
fn existing(sx: &Sx, r: &Rt, kind: &str, id: Value) -> R<Option<Scope>> {
    if truthy(&id) && r.b("obj", (kind, id.clone()))? {
        return Ok(Some(scope(sx, kind, &id)?));
    }
    Ok(None)
}

fn system_of(sx: &Sx, r: &Rt, t: &This) -> R<Value> {
    let (k, id) = sx.kind_id(&t.sc)?;
    r.v("system_of", (k, id))
}

/// space_owner (CEventTarget::GetScope 0x353390, token 16535): the owner of the system the scope
/// is in: a country itself; a system's; a planet's, colony's, megastructure's, starbase's,
/// archaeological site's system's; a fleet's (its movement coordinate, else the last jump's
/// origin); a ship's fleet's; a spy network's own owner
fn space_owner_of(sx: &Sx, t: &This) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    if t.none() {
        return Ok(None);
    }
    sx.sync()?;
    if t.is("country") {
        return Ok(Some(t.sc.clone()));
    }
    let sid = if t.is("spy_network") {
        let o = r.v("spy_network_owner", t.id(sx)?)?;
        return country(sx, &o);
    } else if t.is("fleet") || t.is("ship") {
        let fid = if t.is("fleet") { t.id(sx)? } else { r.v("ship_fleet", t.id(sx)?)? };
        if truthy(&fid) {
            let s = r.v("system_of", ("fleet", fid.clone()))?;
            if truthy(&s) {
                s
            } else {
                r.v("last_jump_origin", fid)?
            }
        } else {
            fid
        }
    } else if t.is("archaeological_site") {
        r.v("site_system", t.id(sx)?)?
    } else {
        system_of(sx, &r, t)?
    };
    if !truthy(&sid) {
        return Ok(None);
    }
    let o = r.v("system_owner", sid)?;
    country(sx, &o)
}

fn space_owner(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let t = cur(sx, sc)?;
    space_owner_of(sx, &t)
}

/// owner_or_space_owner (token 16536): the `owner` link when it gives a country, else space_owner
fn owner_or_space_owner(sx: &Sx, sc: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    if let Value::Function(f) = sx.links.raw_get::<Value>("owner")? {
        let o: Value = f.call((sx.scope_value(&sc.cloned()), sx.twin(ctx)?))?;
        if let Some(o) = sx.scope_of(&o)? {
            if !o.is_none() && sx.kind_is(&o, "country") {
                return Ok(Some(o));
            }
        }
    }
    let t = cur(sx, sc)?;
    space_owner_of(sx, &t)
}

/// orbital_defence (token 16303): a planet's `orbital_defence` fleet (a colony's planet carrier's)
fn orbital_defence(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    sx.sync()?;
    let t = cur(sx, sc)?;
    let (mut kind, mut id) = sx.kind_id(&t.sc)?;
    if t.is("colony") {
        (kind, id) = r.v2("carrier_of", ("colony", id))?;
    }
    if !is_str(&kind, "planet") {
        return Ok(None);
    }
    let f = r.v("ref", r.v("planet_field", (id, "orbital_defence"))?)?;
    existing(sx, &r, "fleet", f)
}

/// sector (token 13120): a system's `sector`; a sector itself; any object in a system: its
/// system's (leaders, countries and other scopes: none)
fn sector(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = cur(sx, sc)?;
    if t.none() {
        return Ok(None);
    }
    if t.is("sector") {
        return Ok(Some(t.sc));
    }
    if t.among(&["country", "leader", "species"]) {
        return Ok(None);
    }
    sx.sync()?;
    let sid = system_of(sx, &r, &t)?;
    if !truthy(&sid) {
        return Ok(None);
    }
    let sec = r.v("ref", r.v("system_field", (sid, "sector"))?)?;
    existing(sx, &r, "sector", sec)
}

/// archaeological_site (token 15661): the site at the scope's spatial object
fn archaeological_site(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = cur(sx, sc)?;
    if t.none() {
        return Ok(None);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    let s = r.v("site_at", (k, id))?;
    Ok(if truthy(&s) { Some(scope(sx, "archaeological_site", &s)?) } else { None })
}

/// carrier (token 17903): a colony's carrier (a planet or a ship)
fn carrier(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = cur(sx, sc)?;
    if !t.is("colony") {
        return Ok(None);
    }
    sx.sync()?;
    let (kind, id) = r.v2("carrier_of", ("colony", t.id(sx)?))?;
    match kind {
        Value::String(k) => Ok(Some(scope(sx, &k.to_string_lossy(), &id)?)),
        _ => Ok(None),
    }
}

/// fleet (token 11350): a fleet itself; a ship's fleet; a starbase's station's fleet; a colony
/// carried by a ship: that ship's fleet
fn fleet(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = cur(sx, sc)?;
    if t.none() {
        return Ok(None);
    }
    if t.is("fleet") {
        return Ok(Some(t.sc));
    }
    sx.sync()?;
    let mut ship = Value::Nil;
    if t.is("ship") {
        ship = t.id(sx)?;
    } else if t.is("starbase") {
        ship = r.v("ref", r.v("starbase_field", (t.id(sx)?, "station"))?)?;
    } else if t.is("colony") {
        let (kind, id) = r.v2("carrier_of", ("colony", t.id(sx)?))?;
        if is_str(&kind, "ship") {
            ship = id;
        }
    }
    let f = if truthy(&ship) { r.v("ship_fleet", ship)? } else { ship };
    existing(sx, &r, "fleet", f)
}

/// starbase (token 14911): a starbase itself; a system's primary starbase (the first of its
/// `starbases`; none when that one does not exist); a planet's or colony's system's; a starbase
/// fleet's (shipclass_starbase): the starbase of its first ship; a ship of class
/// shipclass_starbase: the starbase it is the station of
fn starbase(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(None) };
    let t = cur(sx, sc)?;
    if t.none() {
        return Ok(None);
    }
    if t.is("starbase") {
        return Ok(Some(t.sc));
    }
    sx.sync()?;
    let mut sb = Value::Nil;
    if t.is("system") {
        sb = r.v("primary_starbase", t.id(sx)?)?;
    } else if t.is("planet") || t.is("colony") {
        let sid = system_of(sx, &r, &t)?;
        if truthy(&sid) {
            sb = r.v("primary_starbase", sid)?;
        }
    } else if t.is("fleet") {
        if is_str(&r.v("fleet_field", (t.id(sx)?, "ship_class"))?, "shipclass_starbase") {
            let s1 = r.l("fleet_ships", t.id(sx)?)?.into_iter().next().unwrap_or(Value::Nil);
            if truthy(&s1) {
                sb = r.v("starbase_of_station", s1)?;
            }
        }
    } else if t.is("ship") {
        let size = r.v("ship_size_of", t.id(sx)?)?;
        if is_str(&r.v("ship_size_field", (size, "class"))?, "shipclass_starbase") {
            sb = r.v("starbase_of_station", t.id(sx)?)?;
        }
    }
    Ok(if truthy(&sb) { Some(scope(sx, "starbase", &sb)?) } else { None })
}

// ---------------------------------------------------------------------------------------------
// lists

/// `S(kind, id)` of each id
pub fn scopes(sx: &Sx, kind: &str, ids: &[Value]) -> R<Vec<Scope>> {
    ids.iter().map(|id| scope(sx, kind, id)).collect()
}

/// The ids whose object exists, as scopes.
fn existing_scopes(sx: &Sx, r: &Rt, kind: &str, ids: Vec<Value>) -> R<Vec<Scope>> {
    let mut out = Vec::new();
    for id in ids {
        if r.b("obj", (kind, id.clone()))? {
            out.push(scope(sx, kind, &id)?);
        }
    }
    Ok(out)
}

/// A list of one scope kind's ids read by `reader(sc.id)`.
fn of_kind(sx: &Sx, sc: Option<&Scope>, from: &str, reader: &str, kind: &str) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    let t = cur(sx, sc)?;
    if !t.is(from) {
        return Ok(Vec::new());
    }
    sx.sync()?;
    scopes(sx, kind, &r.l(reader, t.id(sx)?)?)
}

/// neighbor_system (CNeighborSystemListBuilder 0x18174c0, a system): its hyperlanes' systems, in
/// order, not deduplicated
fn neighbor_system(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    of_kind(sx, sc, "system", "hyperlanes", "system")
}

/// owned_fleet (COwnedFleetListBuilder 0x1813f40, a country): every owned fleet entry
fn owned_fleet(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    of_kind(sx, sc, "country", "owned_fleets", "fleet")
}

/// controlled_fleet (CControlledFleetListBuilder, a country): the fleets it controls
fn controlled_fleet(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    of_kind(sx, sc, "country", "controlled_fleets", "fleet")
}

/// owned_ship / controlled_ship (COwnedShipListBuilder 0x1815c00, CControlledShipListBuilder
/// 0x1815ea0, a country or fleet): the alive ships of its owned (controlled) fleets, a fleet's own
fn fleets_ships(sx: &Sx, sc: Option<&Scope>, fleets_of: &str) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    sx.sync()?;
    let t = cur(sx, sc)?;
    if t.is("fleet") {
        let one = sx.lua()?.create_sequence_from([t.id(sx)?])?;
        return scopes(sx, "ship", &r.l("alive_ships", one)?);
    }
    if !t.is("country") {
        return Ok(Vec::new());
    }
    let fleets = r.v(fleets_of, t.id(sx)?)?;
    scopes(sx, "ship", &r.l("alive_ships", fleets)?)
}

/// A system's entries of a list of ids whose object exists.
fn system_entries(sx: &Sx, sc: Option<&Scope>, list: &str, kind: &str) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    let t = cur(sx, sc)?;
    if !t.is("system") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let ids = r.l("system_list", (t.id(sx)?, list))?;
    existing_scopes(sx, &r, kind, ids)
}

/// fleet_in_system (CFleetSystemListBuilder, a system): its fleet presence (`fleet_presence`,
/// CGalacticObject +0x1038; the fleet movement keeps it)
fn fleet_in_system(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    system_entries(sx, sc, "fleet_presence", "fleet")
}

/// system_megastructure (CSystemMegaStructureListBuilder, a system): its `megastructures`
fn system_megastructure(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    system_entries(sx, sc, "megastructures", "megastructure")
}

/// Every object of a kind.
fn all_of(sx: &Sx, kind: &str) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    sx.sync()?;
    scopes(sx, kind, &r.l("all", kind)?)
}

/// spynetwork (CSpyNetworkListBuilder 0x1813890): a country's espionage_manager.spy_networks; from
/// any other scope, every spy network
fn spynetwork(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    sx.sync()?;
    let t = cur(sx, sc)?;
    if t.is("country") {
        return scopes(sx, "spy_network", &r.l("country_spy_networks", t.id(sx)?)?);
    }
    scopes(sx, "spy_network", &r.l("all", "spy_network")?)
}

pub fn register(b: &mut Builder) {
    b.link("space_owner", space_owner);
    b.link("owner_or_space_owner", owner_or_space_owner);
    b.link("orbital_defence", orbital_defence);
    b.link("sector", sector);
    b.link("archaeological_site", archaeological_site);
    b.link("carrier", carrier);
    b.link("fleet", fleet);
    b.link("starbase", starbase);
    b.list("neighbor_system", neighbor_system);
    b.list("owned_fleet", owned_fleet);
    b.list("controlled_fleet", controlled_fleet);
    b.list("owned_ship", |sx, sc, _| fleets_ships(sx, sc, "owned_fleets"));
    b.list("controlled_ship", |sx, sc, _| fleets_ships(sx, sc, "controlled_fleets"));
    b.list("fleet_in_system", fleet_in_system);
    b.list("system_megastructure", system_megastructure);
    // system (CSystemListBuilder 0x1817340): every system of the galaxy
    b.list("system", |sx, _, _| all_of(sx, "system"));
    // archaeological_site (CArchaeologicalSiteListBuilder 0x1812560): every site
    b.list("archaeological_site", |sx, _, _| all_of(sx, "archaeological_site"));
    b.list("spynetwork", spynetwork);
}

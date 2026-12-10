//! The fleet package's iterator lists (every_ / random_ / ordered_ / any_ / count_) and scope
//! links (`simscript/handlers/fleet.lua`).

use mlua::Value as Lv;

use super::{lua_ids, Fx};
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::{Ctx, F};
use crate::script::handlers::Builder;
use crate::script::scope::Scope;

fn need<'a>(sc: Option<&'a Scope>) -> R<&'a Scope> {
    match sc {
        Some(s) => Ok(s),
        None => err("attempt to index local 'sc' (a nil value)"),
    }
}

impl Fx<'_> {
    /// The scopes of the ids that name an object.
    fn existing(&self, kind: &str, store: &str, ids: impl IntoIterator<Item = f64>) -> R<Vec<Scope>> {
        ids.into_iter().filter(|&id| self.object(store, id).is_some()).map(|id| self.scope(kind, id)).collect()
    }
}

// -----------------------------------------------------------------------------------------
// lists (every_ / random_ / ordered_ / any_ / count_)

/// combatant_fleet (a fleet): the fleets in its combat list (`combat.in_combat_with`,
/// engine.fleets.combat) [I]
fn combatant_fleet(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let sc = need(sc)?;
    if !sx.kind_is(sc, "fleet") {
        return Ok(Vec::new());
    }
    let x = Fx::synced(sx)?;
    let l = x.fleet(x.id(sc)).and_then(|f| x.w.path(f, &["combat", "in_combat_with"]));
    let ids: Vec<f64> = x.blocks_of(l).into_iter().filter_map(|b| x.field_ref(b, "fleet")).collect();
    x.existing("fleet", "fleet", ids)
}

/// fleet_in_orbit (a planet, starbase, megastructure; a ship colony's ship): the fleets whose
/// orbitable it is [I]
fn fleet_in_orbit(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let sc = need(sc)?;
    let Some(kind) = ["planet", "starbase", "megastructure"].into_iter().find(|k| sx.kind_is(sc, k)) else {
        return Ok(Vec::new());
    };
    let x = Fx::synced(sx)?;
    let want = x.id(sc);
    let mut out = Vec::new();
    for fid in x.w.all("fleet") {
        let fid = fid as f64;
        if x.orbitable(fid) == Some((kind, want)) {
            out.push(x.scope("fleet", fid)?);
        }
    }
    Ok(out)
}

/// galaxy_fleet: every fleet of the game
fn galaxy_fleet(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Fx::synced(sx)?;
    let ids = x.w.all("fleet");
    x.existing("fleet", "fleet", ids.into_iter().map(|f| f as f64))
}

/// ground_combat_attacker / ground_combat_defender (a planet or ship colony): the armies of its
/// colony's ground combat (`colony.ground_combat` -> `ground_combat = { attackers defenders }`)
fn ground_side(sx: &Sx, sc: Option<&Scope>, side: &str) -> R<Vec<Scope>> {
    let x = Fx::new(sx)?;
    let Some(cid) = x.colony_of(sc)? else { return Ok(Vec::new()) };
    sx.sync()?;
    let c = x.object("colony", cid);
    let g = c.and_then(|c| x.field_ref(c, "ground_combat"));
    let Some(gc) = g.and_then(|g| x.object("ground_combat", g)) else { return Ok(Vec::new()) };
    let ids = x.ids_in(Some(gc), side);
    x.existing("army", "army", ids)
}

fn ground_combat_attacker(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    ground_side(sx, sc, "attackers")
}

fn ground_combat_defender(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    ground_side(sx, sc, "defenders")
}

/// orbital_station (a country, a system): the orbital station fleets (mining, research and
/// observation stations) the country owns, or in the system
fn orbital_station(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Fx::synced(sx)?;
    let sc = need(sc)?;
    let ids = if sx.kind_is(sc, "country") {
        lua_ids(x.rt("owned_fleets", x.id(sc))?)?
    } else if sx.kind_is(sc, "system") {
        lua_ids(x.rt("system_list", (x.id(sc), "fleet_presence"))?)?
    } else {
        Vec::new()
    };
    ids.into_iter().filter(|&f| x.is_station(f)).map(|f| x.scope("fleet", f)).collect()
}

/// owned_army (a country): `owned_armies`
fn owned_army(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let sc = need(sc)?;
    if !sx.kind_is(sc, "country") {
        return Ok(Vec::new());
    }
    let x = Fx::synced(sx)?;
    let ids = x.ids_in(x.object("country", x.id(sc)), "owned_armies");
    x.existing("army", "army", ids)
}

/// owned_design (a country): `ship_design_collection.ship_design`
fn owned_design(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let sc = need(sc)?;
    if !sx.kind_is(sc, "country") {
        return Ok(Vec::new());
    }
    let x = Fx::synced(sx)?;
    let ids = x.owned_designs(x.id(sc));
    x.existing("ship_design", "ship_design", ids)
}

/// planet_army (a planet or ship colony): its colony's armies (`colony.army`) not in a ground
/// combat, whoever owns them
fn planet_army(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let x = Fx::new(sx)?;
    let Some(cid) = x.colony_of(sc)? else { return Ok(Vec::new()) };
    sx.sync()?;
    let mut out = Vec::new();
    for aid in x.ids_in(x.object("colony", cid), "army") {
        if x.army(aid).is_some_and(|a| x.field_ref(a, "ground_combat").is_none()) {
            out.push(x.scope("army", aid)?);
        }
    }
    Ok(out)
}

/// ship_in_system (a system): the ships of the fleets present (`fleet_presence`)
fn ship_in_system(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let sc = need(sc)?;
    if !sx.kind_is(sc, "system") {
        return Ok(Vec::new());
    }
    let x = Fx::synced(sx)?;
    let mut out = Vec::new();
    for fid in lua_ids(x.rt("system_list", (x.id(sc), "fleet_presence"))?)? {
        for sid in x.fleet_ships(fid) {
            if x.ship(sid).is_some() {
                out.push(x.scope("ship", sid)?);
            }
        }
    }
    Ok(out)
}

/// system_ship_colony (a system): the colonies carried by a ship (`carrier = { type = ship }`)
/// in it, as their ships
fn system_ship_colony(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let sc = need(sc)?;
    if !sx.kind_is(sc, "system") {
        return Ok(Vec::new());
    }
    let x = Fx::synced(sx)?;
    let system = x.id(sc);
    let mut out = Vec::new();
    for cid in x.w.all("colony") {
        let Some(car) = x.object("colony", cid as f64).and_then(|c| x.field_block(c, "carrier")) else { continue };
        if x.field_unq(car, "type").as_deref() != Some("ship") {
            continue;
        }
        let Some(sid) = x.field_ref(car, "reference") else { continue };
        if x.ship_fleet(sid).and_then(|f| x.system_of_fleet(f)) == Some(system) {
            out.push(x.scope("ship", sid)?);
        }
    }
    Ok(out)
}

// -----------------------------------------------------------------------------------------
// scope links

/// last_created_fleet / _ship / _army / _design: the game state's last created object
/// (CGameState +0x920 fleet, +0x924 ship, +0x930 design [V, handlers/objects.lua]); the
/// context's own, else the game's (eval.last_created)
fn last_created(sx: &Sx, ctx: &Ctx, k: &str) -> R<Option<Scope>> {
    let Lv::Table(created) = sx.field(ctx, F::Created)? else { return Ok(None) };
    let h: Lv = created.get(k)?;
    if !truthy(&h) {
        return Ok(None);
    }
    sx.sync()?;
    let id = sx.e_call("resolve", h)?;
    if !truthy(&id) {
        return Ok(None);
    }
    let kind = match sx.created_kind.raw_get::<Lv>(k)? {
        Lv::String(s) => s.to_string_lossy().to_string(),
        _ if k == "design" => "ship_design".to_string(),
        _ => k.to_string(),
    };
    Ok(Some(sx.sc(&kind, &id)?))
}

fn last_created_fleet(sx: &Sx, _: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    last_created(sx, ctx, "fleet")
}
fn last_created_ship(sx: &Sx, _: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    last_created(sx, ctx, "ship")
}
fn last_created_army(sx: &Sx, _: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    last_created(sx, ctx, "army")
}
fn last_created_design(sx: &Sx, _: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    last_created(sx, ctx, "design")
}

/// design (a ship): its design (`ship_design_implementation.design`)
fn design(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let cur = need(cur)?;
    if cur.is_none() || !sx.kind_is(cur, "ship") {
        return Ok(None);
    }
    let x = Fx::synced(sx)?;
    match x.ship(x.id(cur)).and_then(|s| x.path_ref(s, &["ship_design_implementation", "design"])) {
        Some(d) => Ok(Some(x.scope("ship_design", d)?)),
        None => Ok(None),
    }
}

/// ship_growth_stage (a ship): its design's current growth stage
fn ship_growth_stage(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let cur = need(cur)?;
    if cur.is_none() || !sx.kind_is(cur, "ship") {
        return Ok(None);
    }
    let x = Fx::synced(sx)?;
    let Some(sdi) = x.ship(x.id(cur)).and_then(|s| x.field_block(s, "ship_design_implementation")) else { return Ok(None) };
    let Some(d) = x.field_ref(sdi, "design") else { return Ok(None) };
    let id = format!("{}/{}", crate::world::lua_tostring(d), crate::world::lua_tostring(x.field_num(sdi, "growth_stage").unwrap_or(0.0)));
    let id = Lv::String(sx.lua()?.create_string(&id)?);
    Ok(Some(sx.sc("ship_growth_stage", &id)?))
}

/// orbit: the planet the object orbits: a fleet's orbitable planet (a ship's, an army's
/// transport's, a starbase's station's fleet's), a planet's own `orbit` (a moon's planet) [I]
fn orbit(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let cur = need(cur)?;
    if cur.is_none() {
        return Ok(None);
    }
    let x = Fx::synced(sx)?;
    let id = x.id(cur);
    let fid = match &*x.kind(cur) {
        "fleet" => Some(id),
        "ship" => x.ship_fleet(id),
        "army" => {
            let a = x.army(id);
            match a.and_then(|a| x.field_ref(a, "ship")) {
                Some(sid) => x.ship_fleet(sid),
                None => {
                    let pid = match a.and_then(|a| x.field_ref(a, "colony")) {
                        Some(cid) => x.world_map("colony_planet", cid)?,
                        None => None,
                    };
                    return pid.map(|p| x.scope("planet", p)).transpose();
                }
            }
        }
        "starbase" => x.object("starbases", id).and_then(|sb| x.field_ref(sb, "station")).and_then(|st| x.ship_fleet(st)),
        "planet" => {
            let o = x.object("planet", id).and_then(|p| x.field_ref(p, "orbit"));
            return o.filter(|&o| x.object("planet", o).is_some()).map(|o| x.scope("planet", o)).transpose();
        }
        _ => None,
    };
    match fid.and_then(|f| x.orbitable(f)) {
        Some(("planet", p)) => Ok(Some(x.scope("planet", p)?)),
        _ => Ok(None),
    }
}

/// orbital_station / orbital_defence (a planet or ship colony): the planet's
/// `shipclass_orbital_station` / `orbital_defence` fleet
fn planet_fleet(sx: &Sx, cur: Option<&Scope>, key: &str) -> R<Option<Scope>> {
    let cur = need(cur)?;
    if cur.is_none() || !sx.kind_is(cur, "planet") {
        return Ok(None);
    }
    let x = Fx::synced(sx)?;
    let f = x.object("planet", x.id(cur)).and_then(|p| x.field_ref(p, key));
    f.filter(|&f| x.fleet(f).is_some()).map(|f| x.scope("fleet", f)).transpose()
}

fn orbital_station_link(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    planet_fleet(sx, cur, "shipclass_orbital_station")
}

fn orbital_defence(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    planet_fleet(sx, cur, "orbital_defence")
}

/// army_leader (a planet): the leader of its colony's armies (the first army with one) [I]
fn army_leader(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let cur = need(cur)?;
    if cur.is_none() {
        return Ok(None);
    }
    let x = Fx::new(sx)?;
    let Some(cid) = x.colony_of(Some(cur))? else { return Ok(None) };
    sx.sync()?;
    for aid in x.ids_in(x.object("colony", cid), "army") {
        let l = x.army(aid).and_then(|a| x.field_ref(a, "leader"));
        if let Some(l) = l.filter(|&l| x.object("leaders", l).is_some()) {
            return Ok(Some(x.scope("leader", l)?));
        }
    }
    Ok(None)
}

/// first_ / second_ / third_damaging_country (a fleet): the countries that dealt it the most
/// damage, ranked (recorded with the fleet setting record_damaging_country: the fleet's
/// `damaging_countries = { { country damage } ... }` [I]); nil without a record
fn damaging(sx: &Sx, cur: Option<&Scope>, rank: usize) -> R<Option<Scope>> {
    let cur = need(cur)?;
    if cur.is_none() || !sx.kind_is(cur, "fleet") {
        return Ok(None);
    }
    let x = Fx::synced(sx)?;
    let Some(l) = x.fleet(x.id(cur)).and_then(|f| x.field_block(f, "damaging_countries")) else { return Ok(None) };
    let mut rows: Vec<(f64, f64)> = x
        .w
        .blocks(l)
        .into_iter()
        .filter_map(|b| x.field_ref(b, "country").map(|c| (c, x.field_num(b, "damage").unwrap_or(0.0))))
        .collect();
    // (LuaJIT's table.sort: equal damages come out in its order)
    stellar_luasort::sort_by(&mut rows, |a, b| a.1 > b.1).map_err(|_| mlua::Error::RuntimeError("invalid order function for sorting".into()))?;
    match rows.get(rank - 1) {
        Some(&(c, _)) if x.object("country", c).is_some() => Ok(Some(x.scope("country", c)?)),
        _ => Ok(None),
    }
}

fn first_damaging_country(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    damaging(sx, cur, 1)
}
fn second_damaging_country(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    damaging(sx, cur, 2)
}
fn third_damaging_country(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    damaging(sx, cur, 3)
}

pub(super) fn register(b: &mut Builder) {
    b.list("combatant_fleet", combatant_fleet);
    b.list("fleet_in_orbit", fleet_in_orbit);
    b.list("galaxy_fleet", galaxy_fleet);
    b.list("ground_combat_attacker", ground_combat_attacker);
    b.list("ground_combat_defender", ground_combat_defender);
    b.list("orbital_station", orbital_station);
    b.list("owned_army", owned_army);
    b.list("owned_design", owned_design);
    b.list("planet_army", planet_army);
    b.list("ship_in_system", ship_in_system);
    b.list("system_ship_colony", system_ship_colony);
    b.link("last_created_fleet", last_created_fleet);
    b.link("last_created_ship", last_created_ship);
    b.link("last_created_army", last_created_army);
    b.link("last_created_design", last_created_design);
    b.link("design", design);
    b.link("ship_growth_stage", ship_growth_stage);
    b.link("orbit", orbit);
    b.link("orbital_station", orbital_station_link);
    b.link("orbital_defence", orbital_defence);
    b.link("army_leader", army_leader);
    b.link("first_damaging_country", first_damaging_country);
    b.link("second_damaging_country", second_damaging_country);
    b.link("third_damaging_country", third_damaging_country);
}

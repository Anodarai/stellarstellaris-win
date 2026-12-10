//! The planet package's effects (`simscript/handlers/planet_effects.lua`, and the two of
//! `planet.lua`). Each writes the world in its scope's colony or planet, as the effect class's
//! Execute does in the 4.5.2 Linux binary ([V] read there, [I] inferred).
//!
//! Writes go through `engine.world`'s writers. A block an effect makes is a Lua table in
//! pdxscript's form, as in the Lua: once a writer has put it into the store, `engine.world` writes
//! the store's through it. (The Lua file's `written` count, which nothing reads, is not kept.)

use std::collections::HashMap;

use mlua::{Function, IntoLua, MultiValue, Table, Value};

use super::{days_of, items, numbers, param, param_text, unquote, vis, vnum, vtext, yes, Building, NO_ID, P};
use crate::script::core::{err, num, truthy, Skip, Sx, R, ITER_PARAMS};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Stmt, Val};
use crate::script::value::{lua_max, lua_min, lua_mod};
use crate::world::{lua_tonumber, lua_tostring, Block};

// ---------------------------------------------------------------------------------------------
// the Lua the effects call

fn new_table(p: &P) -> R<Table> {
    p.sx.lua()?.create_table()
}

/// `world.append(block, key, value[, quoted])`
fn append(p: &P, block: impl IntoLua, key: &str, value: impl IntoLua) -> R<()> {
    p.call("append", (block, key, value))?;
    Ok(())
}

fn append_quoted(p: &P, block: impl IntoLua, key: &str, value: impl IntoLua) -> R<()> {
    p.call("append", (block, key, value, true))?;
    Ok(())
}

/// `world.field(v, key)` of a Lua value (a handle, or a block the effect made)
fn lfield(p: &P, v: &Value, key: &str) -> R<Value> {
    p.call("field", (v.clone(), key))
}

/// `world.set(v, key, value[, quoted])` of a Lua value
fn lset(p: &P, v: &Value, key: &str, value: impl IntoLua) -> R<()> {
    p.call("set", (v.clone(), key, value))?;
    Ok(())
}

/// `'"' .. s .. '"'`
fn quoted(s: &str) -> String {
    format!("\"{s}\"")
}

fn replace_empty(p: &P, block: Block) -> R<()> {
    let h = p.h(block)?;
    p.call("replace", (h, new_table(p)?))?;
    Ok(())
}

/// an engine effect queued (as handlers/objects.lua's push: counted, E.push)
fn push_effect(p: &P, t: Table) -> R<()> {
    let n = num(&p.sx.stats.get::<Value>("engine")?)?;
    p.sx.stats.set("engine", n + 1.0)?;
    p.sx.e_call("push", t)?;
    Ok(())
}

/// `{ type = t, kind = kind, id = id, [key] = value }`
fn engine_effect(p: &P, t: &str, kind: &str, id: Option<f64>, key: &str, value: Option<&str>) -> R<()> {
    let e = new_table(p)?;
    e.set("type", t)?;
    e.set("kind", kind)?;
    e.set("id", id)?;
    e.set(key, value)?;
    push_effect(p, e)
}

fn objects(p: &P) -> R<Table> {
    p.sx.module("engine.script.objects")
}

/// one draw of the game's generator (objects.draw: the script objects' stream)
fn draw(p: &P) -> R<f64> {
    if let Value::Function(f) = objects(p)?.get::<Value>("draw")? {
        let v: Value = f.call(())?;
        if truthy(&v) {
            return num(&v);
        }
    }
    num(&p.sx.e_call("rand", ())?)
}

/// `eval.scope_draw and eval.scope_draw(ctx) or draw()`
fn scope_draw(p: &P, ctx: &Ctx) -> R<f64> {
    if let Value::Function(f) = p.sx.m.get::<Value>("scope_draw")? {
        let v: Value = f.call(p.sx.ctx_value(ctx)?)?;
        if truthy(&v) {
            return num(&v);
        }
    }
    draw(p)
}

/// `pcall(objects.on_action, name, ...)`
fn on_action(p: &P, name: &str, scopes: &[Value]) -> R<()> {
    if let Value::Function(f) = objects(p)?.get::<Value>("on_action")? {
        let mut args = vec![Value::String(p.sx.lua()?.create_string(name)?)];
        args.extend_from_slice(scopes);
        let _ = f.call::<MultiValue>(MultiValue::from_vec(args));
    }
    Ok(())
}

/// the scope (kind, id)'s Lua table
fn scope_table(p: &P, kind: &str, id: f64) -> R<Value> {
    Ok(p.table(&p.scope(kind, id)?))
}

/// the scope of a country, or nil
fn country_table(p: &P, id: Option<f64>) -> R<Value> {
    match id {
        Some(c) => scope_table(p, "country", c),
        None => Ok(Value::Nil),
    }
}

/// objects.colony or engine.script.objects_colony
fn colony_module(p: &P) -> R<Table> {
    match objects(p)?.get::<Value>("colony")? {
        Value::Table(t) => Ok(t),
        _ => p.sx.module("engine.script.objects_colony"),
    }
}

/// a function of a module, which the Lua calls without asking whether there is one
fn module_fn(p: &P, module: &'static str, name: &str) -> R<Function> {
    p.sx.module(module)?.get(name)
}

/// `objects.create(store, block)`: the new object's id
fn create(p: &P, store: &str, block: Table) -> R<Value> {
    objects(p)?.get::<Function>("create")?.call((store, block))
}

fn set_planet_owner_controller(p: &P, planet: Option<f64>, country: f64) -> R<()> {
    module_fn(p, "engine.script.objects_countries", "set_planet_owner")?.call::<()>((planet, country))?;
    module_fn(p, "engine.script.objects_countries", "set_planet_controller")?.call::<()>((planet, country))?;
    Ok(())
}

/// eval.new_ctx(this, from, nil, file)
fn new_ctx(p: &P, this: Value, from: Value, file: Value) -> R<Ctx> {
    let f: Function = p.sx.m.get("new_ctx")?;
    Ok(Ctx::from_lua(f.call((this, from, Value::Nil, file))?))
}

fn planet_ctx(p: &P, pid: Option<f64>, from: Value) -> R<Ctx> {
    let this = match pid {
        Some(i) => scope_table(p, "planet", i)?,
        None => p.table(&Scope::NONE),
    };
    new_ctx(p, this, from, Value::Nil)
}

/// eval.trigger(block, ctx) of a definition's block
fn eval_trigger(p: &P, block: &Value, ctx: &Ctx) -> R<bool> {
    if let Value::Table(t) = block {
        let b = p.sx.block(t)?;
        return p.sx.trigger(&b, ctx, Skip::None);
    }
    let f: Function = p.sx.m.get("trigger")?;
    Ok(truthy(&f.call::<Value>((block.clone(), p.sx.ctx_value(ctx)?))?))
}

/// eval.effect(block, ctx) of a definition's block
fn eval_effect(p: &P, block: &Value, ctx: &Ctx) -> R<()> {
    if let Value::Table(t) = block {
        let b = p.sx.block(t)?;
        return p.sx.effect(&b, ctx, Skip::None);
    }
    let f: Function = p.sx.m.get("effect")?;
    f.call::<()>((block.clone(), p.sx.ctx_value(ctx)?))
}

/// eval.weight(block, ctx, 0)
fn eval_weight(p: &P, block: &Table, ctx: &Ctx) -> R<f64> {
    let b = p.sx.block(block)?;
    p.sx.weight(&b, ctx, Some(0.0))
}

/// a statement's value (`pr.<key>.value.text`) without quotes: `unq(...)`
fn param_unq(e: &Stmt, key: &str) -> Option<String> {
    param_text(e, key).map(unquote)
}

/// the scope's planet and colony (sync first: what earlier statements pushed is applied)
fn scope_colony(p: &P, ctx: &Ctx) -> R<(Option<Block>, Option<f64>, Option<f64>)> {
    p.sx.sync()?;
    p.colony_obj(p.sx.this(ctx)?.as_ref())
}

fn scope_planet(p: &P, ctx: &Ctx) -> R<(Option<Block>, Option<f64>)> {
    p.sx.sync()?;
    Ok(p.planet_obj(p.sx.this(ctx)?.as_ref()))
}

/// `ctx.this.kind == kind`
fn this_is(p: &P, ctx: &Ctx, kind: &str) -> R<bool> {
    let sc = p.this(ctx)?;
    Ok(!sc.is_none() && p.kind_is(&sc, kind))
}

/// the country `x`'s value names: a country, or the owner of what it names
fn target_country(p: &P, x: Option<&Stmt>, ctx: &Ctx) -> R<Option<f64>> {
    let Some(x) = x else { return Ok(None) };
    let Some(t) = x.value.text() else { return Ok(None) };
    let Some(t) = p.resolved(t, ctx, Some(x))? else { return Ok(None) };
    if p.kind_is(&t, "country") {
        return Ok(p.id(&t));
    }
    let inner = p.sx.push(ctx, Some(t));
    p.owner_country(&inner)
}

fn target_country_param(p: &P, e: &Stmt, key: &str, ctx: &Ctx) -> R<Option<f64>> {
    target_country(p, param(e, key).map(|x| &**x), ctx)
}

/// `pr.species`' species: the species it names, or that scope's
fn species_param(p: &P, e: &Stmt, ctx: &Ctx) -> R<Option<f64>> {
    match p.param_scope(e, "species", ctx)? {
        Some(s) => p.species_of_scope(&s),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------------------------
// buildings

/// a building out of its zone and the store, the zone's positions renumbered
fn remove_building(p: &P, b: &Building) -> R<()> {
    if let Some(zone) = b.zone {
        if let Some(bl) = p.blk(Some(zone), "buildings") {
            p.remove_value(bl, b.id)?;
            for (i, x) in p.ids(Some(crate::world::Value::Block(bl))).into_iter().enumerate() {
                if let Some(xb) = p.obj("buildings", Some(x)) {
                    p.set(xb, "position", i as f64, false)?;
                }
            }
        }
    }
    p.remove("buildings", b.id)
}

fn is_capital_building(p: &P, btype: Option<&str>) -> R<bool> {
    let d = p.def("common/buildings", btype)?;
    Ok(vis(&p.dfield(&d, "capital")?, "yes"))
}

/// the colony's cache rebuilt after a change
fn done(p: &P, c: Block) -> R<()> {
    let h = p.h(c)?;
    colony_module(p)?.get::<Function>("rebuild_cache")?.call::<()>(h)
}

/// remove_all_buildings = yes (CRemoveAllBuildingsEffect): every building of the colony
fn remove_all_buildings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let Some(c) = scope_colony(&p, ctx)?.0 else { return Ok(()) };
    for b in p.buildings(c) {
        remove_building(&p, &b)?;
    }
    done(&p, c)
}

/// remove_random_building = yes (CRemoveLastBuiltBuildingEffect, a planet: CColony::
/// RemoveRandomBuilding): one of the colony's non-capital buildings (weight 1 each, a capital 0),
/// picked with a draw of the game's generator [V]
fn remove_random_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    if !yes(e) || !p.kind_is(&p.this(ctx)?, "planet") {
        return Ok(());
    }
    let Some(c) = scope_colony(&p, ctx)?.0 else { return Ok(()) };
    let mut cands = Vec::new();
    for b in p.buildings(c) {
        if !is_capital_building(&p, p.text(Some(b.block), "type").as_deref())? {
            cands.push(b);
        }
    }
    if cands.is_empty() {
        return Ok(());
    }
    let r = lua_mod(draw(&p)?, cands.len() as f64);
    remove_building(&p, &cands[r as usize])?;
    done(&p, c)
}

/// the colony's first building of a type that passes
fn building_of_type(p: &P, c: Block, btype: &str, pred: impl Fn(&Building) -> bool) -> Option<Building> {
    p.buildings(c).into_iter().find(|b| p.text(Some(b.block), "type").as_deref() == Some(btype) && pred(b))
}

/// disable_building = <type> (CDisableBuildingEffect): one enabled building of the type disabled
/// (`disabled = yes`)
fn disable_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let (Some(c), Some(t)) = (c, e.value.text()) else { return Ok(()) };
    let Some(b) = building_of_type(&p, c, t, |x| !p.is(Some(x.block), "disabled", "yes")) else { return Ok(()) };
    p.set(b.block, "disabled", "yes", false)?;
    done(&p, c)
}

/// ruin_building = <type> | random_no_capital (CRuinBuildingEffect): one building ruined
/// (`ruined = yes`); random_no_capital: one of the non-capital ones, picked with a draw
fn ruin_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let (Some(c), Some(v)) = (c, e.value.text()) else { return Ok(()) };
    let b = if v == "random_no_capital" {
        let mut cands = Vec::new();
        for x in p.buildings(c) {
            if !p.is(Some(x.block), "ruined", "yes") && !is_capital_building(&p, p.text(Some(x.block), "type").as_deref())? {
                cands.push(x);
            }
        }
        if cands.is_empty() {
            return Ok(());
        }
        // (SRuinBuildingImpl::GetRandomBuilding: the scope's own random state) [V]
        let r = lua_mod(scope_draw(&p, ctx)?, cands.len() as f64);
        Some(cands.swap_remove(r as usize))
    } else {
        building_of_type(&p, c, v, |x| !p.is(Some(x.block), "ruined", "yes"))
    };
    let Some(b) = b else { return Ok(()) };
    p.set(b.block, "ruined", "yes", false)?;
    done(&p, c)
}

fn repair(p: &P, b: &Building) -> R<()> {
    p.remove_key(b.block, "ruined")?;
    Ok(())
}

/// repair_building = <type> (CRepairBuildingEffect): one ruined building of the type repaired
/// (CColony::RepairBuildingType: SetRuined(false), the type's OnRepaired, two draws [V])
fn repair_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let (Some(c), Some(t)) = (c, e.value.text()) else { return Ok(()) };
    let Some(b) = building_of_type(&p, c, t, |x| p.is(Some(x.block), "ruined", "yes")) else { return Ok(()) };
    repair(&p, &b)?;
    draw(&p)?;
    draw(&p)?;
    done(&p, c)
}

/// repair_all_buildings = yes: every ruined building repaired
fn repair_all_buildings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let Some(c) = scope_colony(&p, ctx)?.0 else { return Ok(()) };
    let mut any = false;
    for b in p.buildings(c) {
        if p.is(Some(b.block), "ruined", "yes") {
            repair(&p, &b)?;
            draw(&p)?;
            any = true;
        }
    }
    if any {
        done(&p, c)?;
    }
    Ok(())
}

/// a definitions folder (name -> definition) and its names in order
fn folder_names(p: &P, name: &str) -> R<(Option<Table>, Vec<String>)> {
    let f: Function = p.defs()?.get("folder")?;
    let Value::Table(t) = f.call::<Value>(name)? else { return Ok((None, Vec::new())) };
    let mut names = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        if let (Value::String(k), _) = pair? {
            names.push(k.to_string_lossy());
        }
    }
    names.sort();
    Ok((Some(t), names))
}

/// the building a type upgrades from (the one listing it in `upgrades`)
struct Predecessors(HashMap<String, String>);

fn predecessor(p: &P, btype: Option<&str>) -> R<Option<String>> {
    let lua = p.sx.lua()?;
    if lua.app_data_ref::<Predecessors>().is_none() {
        let mut from = HashMap::new();
        let (t, names) = folder_names(p, "common/buildings")?;
        if let Some(t) = t {
            for name in names {
                let d: Table = t.get(name.as_str())?;
                for u in p.def_names(&d.get::<Value>("block")?, "upgrades")? {
                    from.entry(u).or_insert_with(|| name.clone());
                }
            }
        }
        lua.set_app_data(Predecessors(from));
    }
    let Some(btype) = btype else { return Ok(None) };
    let cache = lua.app_data_ref::<Predecessors>();
    Ok(cache.and_then(|c| c.0.get(btype).cloned()))
}

/// the colonies of a planet or a country scope (a country: its colonies), each with its planet
fn scope_colonies(p: &P, ctx: &Ctx) -> R<Vec<(Block, f64)>> {
    p.sx.sync()?;
    let sc = p.this(ctx)?;
    let mut out = Vec::new();
    if !sc.is_none() {
        for pid in p.colonies_under(&sc)? {
            if let Some(c) = p.obj("colony", p.colony_of_planet(Some(pid))?) {
                out.push((c, pid));
            }
        }
    }
    Ok(out)
}

/// CColony::DowngradeBuilding: the lower tier in its place (ReplaceBuilding; the refund [I] not
/// ported), two draws, on_building_downgraded (this = the colony's planet) [V]
fn downgrade(p: &P, pid: f64, b: &Building, prev: &str) -> R<()> {
    p.set(b.block, "type", quoted(prev), false)?;
    draw(p)?;
    draw(p)?;
    on_action(p, "on_building_downgraded", &[scope_table(p, "planet", pid)?])
}

fn downgrade_where(p: &P, ctx: &Ctx, want: Option<&str>) -> R<()> {
    for (c, pid) in scope_colonies(p, ctx)? {
        let mut any = false;
        for b in p.buildings(c) {
            let t = p.text(Some(b.block), "type");
            let Some(prev) = predecessor(p, t.as_deref())? else { continue };
            if (want.is_none() || t.as_deref() == want) && !is_capital_building(p, t.as_deref())? {
                downgrade(p, pid, &b, &prev)?;
                any = true;
            }
        }
        if any {
            done(p, c)?;
        }
    }
    Ok(())
}

/// downgrade_all_buildings = yes (a planet or a country: CDowngradeAllBuildingsEffect): every
/// non-capital building with a predecessor becomes it (tier 1 buildings stay)
fn downgrade_all_buildings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    downgrade_where(&P::new(sx)?, ctx, None)
}

/// downgrade_buildings_of_type = <type> (CDowngradeBuildingsOfTypeEffect: only the buildings of
/// the given type [V]; the docs' `= yes` names no type, so nothing)
fn downgrade_buildings_of_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(want) = e.value.text() else { return Ok(()) };
    downgrade_where(&P::new(sx)?, ctx, Some(want))
}

// ---------------------------------------------------------------------------------------------
// districts and zones

fn zones(p: &P) -> R<Table> {
    p.sx.module("engine.zones")
}

fn uses_slots(p: &P, district: Option<Block>) -> R<bool> {
    let Some(d) = district else { return Ok(false) };
    let h = p.h(d)?;
    Ok(truthy(&zones(p)?.get::<Function>("uses_slots")?.call::<Value>(h)?))
}

fn remove_zone_buildings(p: &P, zone: Option<Block>) -> R<()> {
    for b in p.ids_at(zone, "buildings") {
        p.remove("buildings", b)?;
    }
    Ok(())
}

/// the colony's districts removed, with their zones and their buildings
fn remove_districts(p: &P, c: Block) -> R<()> {
    for did in p.ids_at(Some(c), "districts") {
        let d = p.obj("districts", Some(did));
        for z in p.district_zones(d) {
            remove_zone_buildings(p, p.obj("zones", Some(z)))?;
            p.remove("zones", z)?;
        }
        if uses_slots(p, d)? {
            if let Some(d) = d {
                let h = p.h(d)?;
                zones(p)?.get::<Function>("remove_slots")?.call::<()>(h)?;
            }
        }
        p.remove("districts", did)?;
    }
    Ok(())
}

/// remove_all_districts = yes (CRemoveAllDistrictsEffect): every district with its zones and their
/// buildings
fn remove_all_districts(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let Some(c) = scope_colony(&p, ctx)?.0 else { return Ok(()) };
    let dl = p.blk(Some(c), "districts");
    remove_districts(&p, c)?;
    if let Some(dl) = dl {
        replace_empty(&p, dl)?;
    }
    done(&p, c)
}

/// remove_random_district = yes (CRemoveRandomDistrictEffect): one level of a district, the type
/// picked with a draw weighted by its level ("bigger district is more likely") [I the weights];
/// remove_district's applier removes it
fn remove_random_district(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (c, _, pid) = scope_colony(&p, ctx)?;
    let Some(c) = c else { return Ok(()) };
    let mut cands = Vec::new();
    let mut total = 0.0;
    for did in p.ids_at(Some(c), "districts") {
        let d = p.obj("districts", Some(did));
        let lvl = p.num(d, "level").unwrap_or(0.0);
        if lvl > 0.0 {
            cands.push((p.text(d, "type"), lvl));
            total += lvl;
        }
    }
    if total == 0.0 {
        return Ok(());
    }
    let mut r = lua_mod(draw(&p)?, total);
    let mut pick = None;
    for (t, lvl) in &cands {
        if r < *lvl {
            pick = t.clone();
            break;
        }
        r -= lvl;
    }
    let pick = pick.or_else(|| cands.last().and_then(|x| x.0.clone()));
    engine_effect(&p, "remove_district", "planet", pid, "district", pick.as_deref())?;
    sx.sync()
}

/// remove_zone = { district zone zone_slot all } (CRemoveZoneEffect): the district (a type, or a
/// slot index of the colony's districts), the zone in its slot (or, all = yes, every zone of the
/// type) taken out with its buildings, the slot left empty (4294967295)
fn remove_zone(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let Some(c) = scope_colony(&p, ctx)?.0 else { return Ok(()) };
    let dsel = param_text(e, "district");
    let ztype = param_unq(e, "zone");
    let slot = match param(e, "zone_slot") {
        Some(x) => Some(p.value(x, ctx)?),
        None => None,
    };
    let all = param_text(e, "all") == Some("yes");
    let dlist = p.ids_at(Some(c), "districts");
    let mut targets = Vec::new();
    if let Some(n) = dsel.and_then(|d| lua_tonumber(d.as_bytes())) {
        if n >= 0.0 && n.fract() == 0.0 {
            targets.extend(dlist.get(n as usize).copied());
        }
    } else {
        for &did in &dlist {
            let d = p.obj("districts", Some(did));
            if d.is_some() && (dsel.is_none() || p.text(d, "type").as_deref() == dsel) {
                targets.push(did);
            }
        }
    }
    let mut any = false;
    for did in targets {
        let d = p.obj("districts", Some(did));
        let hit = |zb: Option<Block>, i: usize| {
            zb.is_some() && (ztype.is_none() || p.text(zb, "type") == ztype) && (all || slot.is_none() || slot == Some(i as f64))
        };
        if let Some(district) = d {
            if uses_slots(&p, d)? {
                // (4.6: the slot objects, engine/zones.lua)
                for (i, zid) in p.district_zones(d).into_iter().enumerate() {
                    let zb = p.obj("zones", Some(zid));
                    if hit(zb, i) {
                        remove_zone_buildings(&p, zb)?;
                        p.remove("zones", zid)?;
                        let h = p.h(district)?;
                        zones(&p)?.get::<Function>("set")?.call::<()>((h, i as f64, Value::Nil))?;
                        any = true;
                        if !all {
                            break;
                        }
                    }
                }
            }
        }
        if let Some(zl) = p.blk(d, "zones") {
            let slots: Vec<Option<f64>> = p
                .w
                .entries(zl)
                .map(|x| {
                    if p.w.key_of(x).is_some() {
                        return None;
                    }
                    p.w.text(x).and_then(|t| lua_tonumber(t.as_bytes())).filter(|&n| n != NO_ID)
                })
                .collect();
            for (i, zid) in slots.into_iter().enumerate() {
                let zb = p.obj("zones", zid);
                if let Some(zid) = zid.filter(|_| hit(zb, i)) {
                    remove_zone_buildings(&p, zb)?;
                    p.remove("zones", zid)?;
                    let h = p.h(zl)?;
                    p.call("set_text", (h, i + 1, lua_tostring(NO_ID)))?;
                    any = true;
                    if !all {
                        break;
                    }
                }
            }
        }
        if any && !all {
            break;
        }
    }
    if any {
        done(&p, c)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// validating

/// the definition's `potential` holds on the planet (an error in it: it holds)
fn holds(p: &P, block: &Value, pid: Option<f64>) -> R<bool> {
    let t = p.dfield(block, "potential")?;
    if !matches!(t, Value::Table(_)) {
        return Ok(true);
    }
    let ctx = planet_ctx(p, pid, Value::Nil)?;
    Ok(eval_trigger(p, &t, &ctx).unwrap_or(true))
}

fn validate(p: &P, c: Block, pid: Option<f64>) -> R<bool> {
    let mut any = false;
    for b in p.buildings(c) {
        let bd = p.def("common/buildings", p.text(Some(b.block), "type").as_deref())?;
        if truthy(&bd) && !holds(p, &bd, pid)? {
            remove_building(p, &b)?;
            any = true;
        }
    }
    for did in p.ids_at(Some(c), "districts") {
        let d = p.obj("districts", Some(did));
        let dd = p.def("common/districts", p.text(d, "type").as_deref())?;
        if truthy(&dd) && !holds(p, &dd, pid)? {
            engine_effect(p, "remove_district", "planet", pid, "district", p.text(d, "type").as_deref())?;
            any = true;
        }
    }
    p.sx.sync()?;
    Ok(any)
}

/// validate_planet_buildings_and_districts = yes (CValidatePlanetBuildingsAndDistrictsEffect):
/// buildings and districts whose `potential` no longer holds removed (a building with a
/// `convert_to` that holds converted [I: removed here])
fn validate_planet_buildings_and_districts(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (c, _, pid) = scope_colony(&p, ctx)?;
    if let Some(c) = c {
        if validate(&p, c, pid)? {
            done(&p, c)?;
        }
    }
    Ok(())
}

/// validate_and_repair_...: then every ruined building repaired
fn validate_and_repair_planet_buildings_and_districts(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (c, _, pid) = scope_colony(&p, ctx)?;
    let Some(c) = c else { return Ok(()) };
    validate(&p, c, pid)?;
    for b in p.buildings(c) {
        if p.is(Some(b.block), "ruined", "yes") {
            repair(&p, &b)?;
        }
    }
    done(&p, c)
}

// ---------------------------------------------------------------------------------------------
// the planet

/// `"%d.%02d.%02d"` of days since 1.1.1
fn date_text(days: f64) -> String {
    let y = (days / 360.0).floor();
    let r = lua_mod(days, 360.0);
    format!("{}.{:02}.{:02}", y as i64, (r / 30.0).floor() as i64 + 1, lua_mod(r, 30.0) as i64 + 1)
}

/// a bit of the planet's flags set or cleared; whether it changed
fn set_bit(p: &P, planet: Block, bit: i32, on: bool) -> R<bool> {
    if p.planet_bit(planet, bit) == on {
        return Ok(false);
    }
    let f = p.num(Some(planet), "binary_flags").unwrap_or(0.0);
    let m = 2f64.powi(bit);
    p.set(planet, "binary_flags", if on { f + m } else { f - m }, false)?;
    Ok(true)
}

/// set_planet_name = "name" (CSetPlanetNameEffect, a planet): the planet's `name`
fn set_planet_name(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let Some(planet) = scope_planet(&p, ctx)?.0 else { return Ok(()) };
    let Some(name) = e.value.text() else { return Ok(()) };
    if !this_is(&p, ctx, "planet")? {
        return Ok(());
    }
    let nb = match p.blk(Some(planet), "name") {
        Some(b) => p.h(b)?,
        None => {
            p.remove_key(planet, "name")?;
            let h = p.h(planet)?;
            p.call("child", (h, "name"))?
        }
    };
    p.call("replace", (nb.clone(), new_table(&p)?))?;
    append_quoted(&p, nb, "key", unquote(name))
}

/// set_planet_size = n (CSetPlanetSizeEffect): `planet_size`, no clamp, nothing recalculated
fn set_planet_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let Some(planet) = scope_planet(&p, ctx)?.0 else { return Ok(()) };
    let n = p.value(e, ctx)?.floor();
    p.set(planet, "planet_size", n, false)
}

/// set_ring = yes/no (CSetRingEffect): bit 8 of the planet's flags
fn set_ring(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    if let Some(planet) = scope_planet(&p, ctx)?.0 {
        set_bit(&p, planet, 8, yes(e))?;
    }
    Ok(())
}

/// the keyed entries of a block: (position from 1, key, value text)
fn keyed(p: &P, b: Block) -> Vec<(usize, String, Option<String>)> {
    p.w.entries(b)
        .enumerate()
        .filter_map(|(i, x)| {
            let k = p.w.key_of(x)?;
            Some((i + 1, p.w.str(k).into_owned(), p.w.text(x).map(|t| t.into_owned())))
        })
        .collect()
}

fn remove_at(p: &P, b: Block, pos: usize) -> R<()> {
    let h = p.h(b)?;
    p.call("remove_at", (h, pos))?;
    Ok(())
}

/// the planet's modifiers (`planet_modifier`) and their timed items gone
fn clear_modifiers(p: &P, planet: Block, pid: Option<f64>) -> R<()> {
    let mut names = Vec::new();
    for (pos, key, value) in keyed(p, planet).into_iter().rev() {
        if key == "planet_modifier" {
            names.extend(value.map(|v| unquote(&v)));
            remove_at(p, planet, pos)?;
        }
    }
    for n in names {
        let effects: Table = p.sx.module("engine.systems")?.get("effects")?;
        if let Value::Function(f) = effects.get::<Value>("remove_timed_modifier")? {
            let t = new_table(p)?;
            t.set("kind", "planet")?;
            t.set("id", pid)?;
            t.set("modifier", n)?;
            let _ = f.call::<MultiValue>(t);
        }
    }
    Ok(())
}

/// clear_planet_modifiers = yes (CClearPlanetModifiersEffect)
fn clear_planet_modifiers(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    if let Some(planet) = planet {
        clear_modifiers(&p, planet, pid)?;
    }
    Ok(())
}

/// the first of the weighted candidates that `r` (below their total) falls into, else the last
fn weighted(cands: &[(String, f64)], mut r: f64) -> Option<&str> {
    for (name, w) in cands {
        if r < *w {
            return Some(name);
        }
        r -= w;
    }
    cands.last().map(|x| x.0.as_str())
}

/// reroll_planet_modifiers = yes (CRerollPlanetModifiersEffect: CPlanet::RebuildPlanetModifiers):
/// cleared, then RandomizePlanetModifiers: a weighted pick among the planet modifiers whose
/// potential holds (their spawn_chance in the planet's scope), again while the pick is not
/// pm_null, at most three [I the loop's bound]
fn reroll_planet_modifiers(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    clear_modifiers(&p, planet, pid)?;
    let sc = planet_ctx(&p, pid, Value::Nil)?;
    for _ in 0..3 {
        let mut cands = Vec::new();
        let mut total = 0.0;
        let (t, names) = folder_names(&p, "common/planet_modifiers")?;
        for name in names {
            let Some(t) = &t else { break };
            let block: Value = t.get::<Table>(name.as_str())?.get("block")?;
            let pot = p.dfield(&block, "potential")?;
            let ok = !matches!(pot, Value::Table(_)) || eval_trigger(&p, &pot, &sc)?;
            let sp = p.dfield(&block, "spawn_chance")?;
            if let (true, Value::Table(sp)) = (ok, sp) {
                let w = lua_max(0.0, eval_weight(&p, &sp, &sc)?);
                if w > 0.0 {
                    cands.push((name, w));
                    total += w;
                }
            }
        }
        if total <= 0.0 {
            break;
        }
        let r = lua_mod(draw(&p)?, 1000000.0) / 1000000.0 * total;
        let Some(pick) = weighted(&cands, r) else { break };
        if pick == "pm_null" {
            break;
        }
        let h = p.h(planet)?;
        append_quoted(&p, h, "planet_modifier", pick)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// deposits

fn is_blocker_def(p: &P, block: &Value) -> R<bool> {
    let cat = vtext(&p.dfield(block, "category")?);
    let cd = p.def("common/deposit_categories", cat.as_deref())?;
    Ok(vis(&p.dfield(&cd, "blocker")?, "yes"))
}

/// the deposit types that are not blockers (of the category, when one is given) whose potential
/// holds, weighted by their drop_weight in the planet's scope
fn deposit_candidates(p: &P, pid: Option<f64>, category: Option<&str>) -> R<(Vec<(String, f64)>, f64)> {
    let sc = planet_ctx(p, pid, Value::Nil)?;
    let mut out = Vec::new();
    let mut total = 0.0;
    let (t, names) = folder_names(p, "common/deposits")?;
    let Some(t) = t else { return Ok((out, total)) };
    for name in names {
        let block: Value = t.get::<Table>(name.as_str())?.get("block")?;
        if let Some(cat) = category {
            if vtext(&p.dfield(&block, "category")?).as_deref() != Some(cat) {
                continue;
            }
        }
        if is_blocker_def(p, &block)? {
            continue;
        }
        let pot = p.dfield(&block, "potential")?;
        if matches!(pot, Value::Table(_)) && !eval_trigger(p, &pot, &sc)? {
            continue;
        }
        let w = match p.dfield(&block, "drop_weight")? {
            Value::Table(dw) => eval_weight(p, &dw, &sc)?,
            _ => 0.0,
        };
        if w > 0.0 {
            out.push((name, w));
            total += w;
        }
    }
    Ok((out, total))
}

fn pick_weighted<'a>(p: &P, cands: &'a [(String, f64)], total: f64) -> R<Option<&'a str>> {
    if total <= 0.0 {
        return Ok(None);
    }
    let r = lua_mod(draw(p)?, 1000000.0) / 1000000.0 * total;
    Ok(weighted(cands, r))
}

fn add_one_deposit(p: &P, pid: Option<f64>, category: Option<&str>) -> R<()> {
    let (cands, total) = deposit_candidates(p, pid, category)?;
    let Some(t) = pick_weighted(p, &cands, total)? else { return Ok(()) };
    engine_effect(p, "add_deposit", "planet", pid, "deposit", Some(t))?;
    p.sx.sync()
}

/// add_deposit_category_effect = <category> (CAddDepositCategoryEffect, a planet): a random
/// non-blocker deposit of the category (a draw of the game's generator), add_deposit's applier
fn add_deposit_category_effect(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let (Some(_), Some(cat)) = (planet, e.value.text()) else { return Ok(()) };
    add_one_deposit(&p, pid, Some(cat))
}

/// add_random_non_blocker_deposit = yes (a planet): one non-blocker deposit type whose potential
/// holds, by drop_weight (a draw of the game's generator), add_deposit's applier
fn add_random_non_blocker_deposit(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    if !yes(e) || !this_is(&p, ctx, "planet")? {
        return Ok(());
    }
    let (planet, pid) = scope_planet(&p, ctx)?;
    if planet.is_none() {
        return Ok(());
    }
    add_one_deposit(&p, pid, None)
}

/// can_add_random_non_blocker_deposit = yes: there is one to add
fn can_add_random_non_blocker_deposit(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let want = yes(e);
    if !this_is(&p, ctx, "planet")? {
        return Ok(!want);
    }
    let (planet, pid) = scope_planet(&p, ctx)?;
    if planet.is_none() {
        return Ok(!want);
    }
    let (_, total) = deposit_candidates(&p, pid, None)?;
    Ok((total > 0.0) == want)
}

struct Deposit {
    id: f64,
    block: Block,
    kind: Option<String>,
    def: Value,
}

/// the deposit scope's object, type and definition
fn deposit_of(p: &P, ctx: &Ctx) -> R<Option<Deposit>> {
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "deposit") {
        return Ok(None);
    }
    p.sx.sync()?;
    let Some(id) = p.id(&sc) else { return Ok(None) };
    let Some(block) = p.obj("deposit", Some(id)) else { return Ok(None) };
    let kind = p.text(Some(block), "type");
    let def = p.def("common/deposits", kind.as_deref())?;
    Ok(Some(Deposit { id, block, kind, def }))
}

/// is_blocker = yes/no (a deposit): its type's category is a blocker category (`blocker = yes`)
fn is_blocker(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = P::new(sx)?;
    let Some(d) = deposit_of(&p, ctx)? else { return Ok(false) };
    Ok((truthy(&d.def) && is_blocker_def(&p, &d.def)?) == yes(e))
}

/// clear_blocker = yes (a deposit): a blocker's on_cleared run (this = its planet, from = the
/// planet's owner [I the scopes]), then the deposit removed (remove_deposit's applier)
fn clear_blocker(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let Some(d) = deposit_of(&p, ctx)? else { return Ok(()) };
    if !truthy(&d.def) || !is_blocker_def(&p, &d.def)? {
        return Ok(());
    }
    let h = p.blk(Some(d.block), "deposit_holder");
    let pid = if p.num(h, "type") == Some(0.0) { p.num(h, "id") } else { None };
    let oc = p.dfield(&d.def, "on_cleared")?;
    if let (Some(pid), Value::Table(_)) = (pid, &oc) {
        let owner = p.id_at(p.obj("planet", Some(pid)), "owner");
        let c = planet_ctx(&p, Some(pid), country_table(&p, owner)?)?;
        eval_effect(&p, &oc, &c)?;
    }
    engine_effect(&p, "remove_deposit", "deposit", Some(d.id), "deposit", d.kind.as_deref())?;
    sx.sync()
}

/// reroll_deposits = yes (CRerollDepositsEffect: CColonyCarrier::RandomizeDeposits): the planet's
/// deposits gone, then COLONY_DEPOSITS_FIXED_BASE (5) + size x 0.2 picks among the deposit types
/// (non-blockers first, by drop_weight) [I: the game's rolls per category and district caps are
/// simplified]
fn reroll_deposits(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    let dl = p.blk(Some(planet), "deposits");
    for did in p.ids_at(Some(planet), "deposits") {
        p.remove("deposit", did)?;
    }
    if let Some(dl) = dl {
        replace_empty(&p, dl)?;
    }
    let n = 5.0 + (p.num(Some(planet), "planet_size").unwrap_or(0.0) * 0.2).floor();
    let (cands, total) = deposit_candidates(&p, pid, None)?;
    let mut i = 1.0;
    while i <= n {
        if let Some(t) = pick_weighted(&p, &cands, total)? {
            engine_effect(&p, "add_deposit", "planet", pid, "deposit", Some(t))?;
        }
        i += 1.0;
    }
    sx.sync()
}

// ---------------------------------------------------------------------------------------------
// planets made and destroyed

/// remove_planet = yes (CRemovePlanetEffect: CPlanet::SetToBeKilled): its colony destroyed, the
/// planet out of its system and the store [I: the game makes a dead planet in its place]
fn remove_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let (Some(planet), Some(pid)) = (planet, pid) else { return Ok(()) };
    if p.colony_of_planet(Some(pid))?.is_some() {
        destroy(&p, pid, false)?;
    }
    let sys = p.num(p.blk(Some(planet), "coordinate"), "origin");
    if let Some(g) = p.obj("galactic_object", sys) {
        for (pos, key, value) in keyed(&p, g).into_iter().rev() {
            if key == "planet" && value.and_then(|v| lua_tonumber(v.as_bytes())) == Some(pid) {
                remove_at(&p, g, pos)?;
            }
        }
    }
    p.remove("planet", pid)
}

/// a number, or `{ min = a max = b }` drawn between
fn interval(p: &P, ctx: &Ctx, x: Option<&std::rc::Rc<Stmt>>, default: f64) -> R<f64> {
    let Some(x) = x else { return Ok(default) };
    let Val::Block(b) = &x.value else { return p.value(x, ctx) };
    let (mut lo, mut hi) = (0.0, 0.0);
    for y in &b.stmts {
        if &*y.key == "min" {
            lo = p.value(y, ctx)?;
        }
        if &*y.key == "max" {
            hi = p.value(y, ctx)?;
        }
    }
    Ok(lo + (hi - lo) * lua_mod(draw(p)?, 1000.0) / 1000.0)
}

/// spawn_planet = { class location orbit_distance orbit_angle size init_effect name }
/// (CSpawnPlanetEffect, a system): a new planet of the class in the system, at the location's orbit
/// (orbit_distance and orbit_angle from it), its size, its init effect run on it [I the
/// coordinates' rules; the name: the class's]
fn spawn_planet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "system") {
        return Ok(());
    }
    sx.sync()?;
    let Some(class) = param_unq(e, "class") else { return Ok(()) };
    let cdef = p.def("common/planet_classes", Some(&class))?;
    if !truthy(&cdef) {
        return Ok(());
    }
    let system = p.id(&sc);
    let Some(g) = p.obj("galactic_object", system) else { return Ok(()) };
    let dist = interval(&p, ctx, param(e, "orbit_distance"), 30.0)?;
    let angle = interval(&p, ctx, param(e, "orbit_angle"), 0.0)?;
    let scale = vnum(&p.dfield(&cdef, "entity_scale")?).unwrap_or(10.0);
    let size = interval(&p, ctx, param(e, "size"), scale)?.floor();
    let (mut cx, mut cy) = (0.0, 0.0);
    if let Some(loc) = p.param_scope(e, "location", ctx)? {
        if p.kind_is(&loc, "planet") {
            let at = p.blk(p.obj("planet", p.id(&loc)), "coordinate");
            cx = p.num(at, "x").unwrap_or(0.0);
            cy = p.num(at, "y").unwrap_or(0.0);
        }
    }
    let a = angle.to_radians();
    let coord = new_table(&p)?;
    append(&p, coord.clone(), "x", cx + dist * a.cos())?;
    append(&p, coord.clone(), "y", cy + dist * a.sin())?;
    append(&p, coord.clone(), "origin", system)?;
    let name = new_table(&p)?;
    append_quoted(&p, name.clone(), "key", param_unq(e, "name").unwrap_or_else(|| class.clone()))?;
    let blk = new_table(&p)?;
    append(&p, blk.clone(), "name", name)?;
    append_quoted(&p, blk.clone(), "planet_class", class.as_str())?;
    append(&p, blk.clone(), "coordinate", coord)?;
    append(&p, blk.clone(), "orbit", dist)?;
    append(&p, blk.clone(), "planet_size", size)?;
    append(&p, blk.clone(), "binary_flags", 64.0)?;
    append(&p, blk.clone(), "deposits", new_table(&p)?)?;
    let pid = create(&p, "planet", blk)?;
    let h = p.h(g)?;
    append(&p, h, "planet", pid.clone())?;
    if let Some(init) = param(e, "init_effect") {
        if let Val::Block(b) = &init.value {
            let sc = sx.sc("planet", &pid)?;
            let c = sx.push(ctx, Some(sc));
            sx.effect(b, &c, Skip::None)?;
        }
    }
    let t = sx.twin(ctx)?;
    if !truthy(&t.get::<Value>("created")?) {
        t.set("created", new_table(&p)?)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// the colony

/// set_colony_type = <type> (CSetColonyTypeEffect: SetManualDesignation): the colony's manual
/// `designation`
fn set_colony_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let (Some(c), Some(t)) = (c, e.value.text()) else { return Ok(()) };
    if !truthy(&p.def("common/colony_types", Some(t))?) {
        return Ok(());
    }
    p.set(c, "designation", t, true)
}

/// set_planet_purge_type = <type>: the colony's purge type (CColony +0x118, `purge_type` [I key])
fn set_planet_purge_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let (Some(c), Some(t)) = (c, e.value.text()) else { return Ok(()) };
    p.set(c, "purge_type", t, false)
}

/// clear_planet_purge_type = yes
fn clear_planet_purge_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    if let Some(c) = scope_colony(&p, ctx)?.0 {
        p.remove_key(c, "purge_type")?;
    }
    Ok(())
}

/// change_colony_foundation_date = n (a planet): `colonize_date` + n days; a date after today:
/// nothing (logged)
fn change_colony_foundation_date(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let Some(planet) = scope_planet(&p, ctx)?.0 else { return Ok(()) };
    if !this_is(&p, ctx, "planet")? {
        return Ok(());
    }
    let Some(d0) = p.text(Some(planet), "colonize_date").and_then(|t| days_of(&t)) else { return Ok(()) };
    let d1 = d0 + p.value(e, ctx)?.floor();
    if d1 > p.today()?.unwrap_or(0.0) {
        return Ok(());
    }
    p.set(planet, "colonize_date", quoted(&date_text(d1)), false)
}

/// check_planet_employment = yes (CCheckPlanetEmploymentEffect: CColony::UpdatePopJobs)
fn check_planet_employment(sx: &Sx, _: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (c, cid, _) = scope_colony(&p, ctx)?;
    if c.is_none() {
        return Ok(());
    }
    if let Ok(jobs) = sx.module("engine.jobs") {
        if let Value::Function(update) = jobs.get::<Value>("update")? {
            let list = new_table(&p)?;
            list.set(1, cid)?;
            let _ = update.call::<MultiValue>(list);
        }
    }
    Ok(())
}

/// calculate_modifier = yes (CCalculateModifierEffect, a planet or a country): the modifiers
/// invalidated and recalculated (engine.economy's next read rebuilds them)
fn calculate_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    let kind = if sc.is_none() {
        return Ok(());
    } else if p.kind_is(&sc, "planet") {
        "colony"
    } else if p.kind_is(&sc, "country") {
        "country"
    } else {
        return Ok(());
    };
    sx.sync()?;
    if let Ok(creation) = sx.module("engine.script.creation") {
        creation.set("modifiers_changed", true)?;
    }
    if let Ok(economy) = sx.module("engine.economy") {
        if let Value::Function(invalidate) = economy.get::<Value>("invalidate")? {
            let _ = invalidate.call::<MultiValue>((kind, p.id(&sc)));
        }
    }
    Ok(())
}

/// start_colony = { owner species ethos } (CCreateOrStartColonyEffect<SStartColony>): the carrier
/// owned and controlled by the owner (not if another owns it), colonizing the species (else the
/// owner's founder species), its anomaly gone
fn start_colony(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    let Some(owner) = target_country_param(&p, e, "owner", ctx)? else { return Ok(()) };
    if p.id_at(Some(planet), "owner").is_some_and(|cur| cur != owner) {
        return Ok(());
    }
    let sp = match species_param(&p, e, ctx)? {
        Some(s) => Some(s),
        None => p.founder_species(owner)?,
    };
    set_planet_owner_controller(&p, pid, owner)?;
    let c = p.obj("colony", p.colony_of_planet(pid)?);
    if let (Some(c), Some(sp)) = (c, sp) {
        p.set(c, "colonizing_species", sp, false)?;
    }
    p.remove_key(planet, "anomaly")?;
    Ok(())
}

/// add_colony_progress = f (CAddColonyProgressEffect, a planet): f x COLONY_POPS_REQUIRED (100)
/// pops of the colonizing species added (a colony being colonized); the colonization's end is the
/// monthly update's
fn add_colony_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (c, cid, _) = scope_colony(&p, ctx)?;
    if c.is_none() || !this_is(&p, ctx, "planet")? {
        return Ok(());
    }
    let Some(sp) = p.id_at(c, "colonizing_species") else { return Ok(()) };
    let n = (p.value(e, ctx)? * 100.0).floor();
    if n <= 0.0 {
        return Ok(());
    }
    colony_module(&p)?.get::<Function>("add_pops")?.call::<()>((cid, sp, n, Value::Nil, Value::Nil))
}

/// `world.<index>[key] = nil`, when there is the index
fn unindex(p: &P, index: &str, key: f64) -> R<()> {
    if let Value::Table(t) = p.lw()?.get::<Value>(index)? {
        t.set(key, Value::Nil)?;
    }
    Ok(())
}

/// CPlanet::DestroyColony: on_colony_destroyed (this = the planet; `fire`), then the colony gone:
/// its pop groups, districts, zones, buildings and armies; the planet without owner and
/// controller; the countries' lists and indexes. Whether there was one.
fn destroy(p: &P, pid: f64, fire: bool) -> R<bool> {
    let cid = p.colony_of_planet(Some(pid))?;
    let c = p.obj("colony", cid);
    let planet = p.obj("planet", Some(pid));
    let (Some(cid), Some(c), Some(planet)) = (cid, c, planet) else { return Ok(false) };
    if fire {
        on_action(p, "on_colony_destroyed", &[scope_table(p, "planet", pid)?])?;
    }
    for g in p.ids_at(Some(c), "pop_groups") {
        p.remove("pop_groups", g)?;
    }
    remove_districts(p, c)?;
    for a in p.ids_at(Some(c), "army") {
        p.remove("army", a)?;
    }
    for k in ["owner", "controller"] {
        let who = p.id_at(Some(planet), k);
        let oc = p.obj("country", who);
        if let (Some(who), Some(oc)) = (who, oc) {
            for l in ["owned_planets", "controlled_colonies"] {
                if let Some(lb) = p.blk(Some(oc), l) {
                    p.remove_value(lb, cid)?;
                }
            }
            if let Some(cp) = p.blk(Some(oc), "controlled_planets") {
                p.remove_value(cp, pid)?;
            }
            if let Value::Table(of) = p.lw()?.get::<Value>("planets_of")? {
                if let Value::Table(list) = of.get::<Value>(who)? {
                    let remove: Function = p.sx.lua()?.globals().get::<Table>("table")?.get("remove")?;
                    for i in (1..=list.raw_len()).rev() {
                        if vnum(&list.get::<Value>(i)?) == Some(pid) {
                            remove.call::<()>((list.clone(), i))?;
                        }
                    }
                }
            }
        }
        p.remove_key(planet, k)?;
    }
    p.remove_key(planet, "colony")?;
    p.remove("colony", cid)?;
    unindex(p, "planet_colony", pid)?;
    unindex(p, "colony_planet", cid)?;
    unindex(p, "pop_groups_of", pid)?;
    Ok(true)
}

/// destroy_colony = yes (CDestroyColonyEffect)
fn destroy_colony(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    if let Some(pid) = scope_colony(&p, ctx)?.2 {
        destroy(&p, pid, true)?;
    }
    Ok(())
}

/// conquer = <country> (CConquerEffect, a planet): owner then controller the country
fn conquer(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    if planet.is_none() || !this_is(&p, ctx, "planet")? {
        return Ok(());
    }
    let Some(c) = target_country(&p, Some(e), ctx)? else { return Ok(()) };
    set_planet_owner_controller(&p, pid, c)
}

/// the values of the `name = v` statements of `pr.<key>`'s block, as a Lua list
fn named_values(p: &P, e: &Stmt, key: &str, name: &str) -> R<Option<Table>> {
    let Some(Val::Block(b)) = param(e, key).map(|x| &x.value) else { return Ok(None) };
    let t = new_table(p)?;
    for x in &b.stmts {
        if &*x.key == name {
            if let Some(v) = x.value.text() {
                t.raw_push(unquote(v))?;
            }
        }
    }
    Ok(Some(t))
}

/// create_rebels = { name authority civics species ethos effect } (CCreateRebelsEffect): a new
/// country (engine countries.create), the colony its capital and its own, rebelling against the old
/// owner; its `effect` run in it; on_country_created [I: the techs, designs, contacts and opinions
/// the game copies are not]
fn create_rebels(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (c, cid, pid) = scope_colony(&p, ctx)?;
    if c.is_none() {
        return Ok(());
    }
    let Some(old) = p.id_at(p.obj("planet", pid), "owner") else { return Ok(()) };
    let sp = match species_param(&p, e, ctx)? {
        Some(s) => Some(s),
        None => p.founder_species(old)?,
    };
    let spec = new_table(&p)?;
    spec.set("ctype", "default")?;
    spec.set("species", sp)?;
    spec.set("name", param_unq(e, "name").unwrap_or_else(|| "random".to_string()))?;
    spec.set("authority", param_unq(e, "authority").unwrap_or_else(|| "random".to_string()))?;
    match named_values(&p, e, "ethos", "ethic")? {
        Some(t) => spec.set("ethos", t)?,
        None => spec.set("ethos", "random")?,
    }
    spec.set("civics", named_values(&p, e, "civics", "civic")?)?;
    let id: Value = module_fn(&p, "engine.script.objects_countries", "create")?.call(spec)?;
    let Some(new) = vnum(&id) else { return Ok(()) };
    let nc = p.obj("country", Some(new));
    set_planet_owner_controller(&p, pid, new)?;
    let Some(nc) = nc else { return err("create_rebels: the new country is not in the store") };
    p.set(nc, "capital", cid, false)?;
    p.set(nc, "rebelling_against", old, false)?;
    if let Some(Val::Block(b)) = param(e, "effect").map(|x| &x.value) {
        let c = sx.push(ctx, Some(p.scope("country", new)?));
        sx.effect(b, &c, Skip::None)?;
    }
    on_action(&p, "on_country_created", &[scope_table(&p, "country", new)?])
}

/// select_decision = { name } (CSelectPlanetDecisionEffect): a decision whose potential holds on
/// the colony, enacted later as the command does it (engine/construction_planet: queued as a
/// decision item when it has an enactment time, else its effect run) [V: posted, not run at once]
fn select_decision(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (c, cid, pid) = scope_colony(&p, ctx)?;
    if c.is_none() {
        return Ok(());
    }
    let Some(name) = param_unq(e, "name") else { return Ok(()) };
    let Value::Table(dd) = p.def_entry("common/decisions", Some(&name))? else { return Ok(()) };
    let d: Value = dd.get("block")?;
    if !truthy(&d) {
        return Ok(());
    }
    // (the decision's file: its own @variables)
    let file: Value = dd.get("file")?;
    let owner = p.id_at(p.obj("planet", pid), "owner");
    let dctx = || -> R<Ctx> {
        let this = match pid {
            Some(i) => scope_table(&p, "planet", i)?,
            None => p.table(&Scope::NONE),
        };
        new_ctx(&p, this, country_table(&p, owner)?, file.clone())
    };
    let pot = p.dfield(&d, "potential")?;
    if matches!(pot, Value::Table(_)) && !eval_trigger(&p, &pot, &dctx()?)? {
        return Ok(());
    }
    let time = vnum(&p.dfield(&d, "enactment_time")?).unwrap_or(0.0);
    let queue = p.id_at(p.obj("planet", pid), "build_queue");
    match queue {
        Some(queue) if time > 0.0 => {
            let lua = sx.lua()?;
            let order = new_table(&p)?;
            order.set("country", owner)?;
            order.set("colony", cid)?;
            order.set("queue", queue)?;
            order.set("kind", "decision")?;
            let decision = lua.create_table()?;
            decision.raw_push("decision")?;
            decision.raw_push(name.as_str())?;
            decision.raw_push(true)?;
            let planet = lua.create_table()?;
            planet.raw_push("planet")?;
            planet.raw_push(cid)?;
            let fields = lua.create_table()?;
            fields.raw_push(decision)?;
            fields.raw_push(planet)?;
            order.set("fields", fields)?;
            order.set("cost", lua.create_table()?)?;
            order.set("cost_order", lua.create_table()?)?;
            order.set("build_time", time)?;
            module_fn(&p, "engine.ai.economy.orders", "add")?.call::<()>(order)?;
        }
        _ => {
            let eff = p.dfield(&d, "effect")?;
            if matches!(eff, Value::Table(_)) {
                eval_effect(&p, &eff, &dctx()?)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// terraforming (engine/construction_planet.lua's process on the planet: `terraform_process =
// { terraform_type progress total player_started_terraform scripted }`; the game's timed and
// scripted processes)

fn process(p: &P, planet: Block) -> Option<Block> {
    p.blk(Some(planet), "terraform_process")
}

/// `cp.cancel_terraform(planet)`
fn cancel_terraform(p: &P, pid: Option<f64>) -> R<()> {
    module_fn(p, "engine.construction_planet", "cancel_terraform")?.call::<()>(pid)
}

fn start_terraform(p: &P, pid: Option<f64>, class: &str, days: f64) -> R<()> {
    module_fn(p, "engine.construction_planet", "start_terraform")?.call::<()>((pid, class, days))
}

/// the class a start effect names: `class`, a random list (a draw of the scope's random state), a
/// target planet's class, else the scope species' ideal class
fn target_class(p: &P, e: &Stmt, ctx: &Ctx) -> R<Option<String>> {
    let v = match e.value.text() {
        Some(t) => Some(t.to_string()),
        None => match param(e, "class").map(|x| &x.value) {
            Some(Val::Text(t)) => Some(t.s.to_string()),
            Some(Val::Block(b)) => {
                // (the bare values are not statements: read from the Lua's table)
                let mut opts = Vec::new();
                for x in items(&Value::Table(p.sx.lh(&b.lua)?))? {
                    if let Value::Table(x) = x {
                        opts.extend(vtext(&x.get::<Value>("text")?));
                    }
                }
                if opts.is_empty() {
                    None
                } else {
                    let r = lua_mod(scope_draw(p, ctx)?, opts.len() as f64);
                    Some(opts.swap_remove(r as usize))
                }
            }
            None => None,
        },
    };
    let Some(v) = v else { return Ok(None) };
    let class = unquote(&v);
    if truthy(&p.def("common/planet_classes", Some(&class))?) {
        return Ok(Some(class));
    }
    if let Some(t) = p.resolved(&v, ctx, Some(e))? {
        if p.kind_is(&t, "planet") {
            return Ok(p.text(p.obj("planet", p.id(&t)), "planet_class"));
        }
    }
    Ok(None)
}

/// the terraform links (common/terraform: every `terraform_link`, all of one name, in file order;
/// render.windows.planet's reader, which the simulation does not load): a Lua list of
/// `{ block, file }`, made once
const LINKS_LUA: &str = r#"
local source, fs = require("stellar.script.source"), ...
local out = {}
-- the file's own `@name = value` variables put in place (the costs and durations use them), in a
-- copy: the parsed tree is shared (stellar.script.source's parse cache)
local function copy(t)
    local c = {}
    for k, x in pairs(t) do c[k] = x end
    return c
end
local function subst(b, vars)
    local out = copy(b)
    for i, y in ipairs(b) do
        local v = y.op and y.value
        if v and v.text and v.text:sub(1, 1) == "@" and vars[v.text:sub(2)] then
            local c, cv = copy(y), copy(v)
            cv.text = vars[v.text:sub(2)]
            c.value = cv
            out[i] = c
        elseif type(v) == "table" and v.text == nil then
            local c = copy(y)
            c.value = subst(v, vars)
            out[i] = c
        end
    end
    return out
end
for _, short in ipairs(fs and source.files(fs, "common/terraform", "txt") or {}) do
    local tree = source.parse(fs, short) or {}
    local vars = {}
    for _, x in ipairs(tree) do
        if x.op and x.key and x.key.text:sub(1, 1) == "@" and x.value and x.value.text then
            vars[x.key.text:sub(2)] = x.value.text
        end
    end
    for _, x in ipairs(tree) do
        if x.op == "=" and x.key and x.key.text == "terraform_link" and type(x.value) == "table" then
            local ok, v = pcall(source.expand, fs, x.value, nil, 0, "file: " .. short)
            v = ok and v or x.value
            out[#out + 1] = { block = subst(v, vars), file = short }
        end
    end
end
return out
"#;

const LINKS_KEY: &str = "script.planet.terraform_links";

fn terraform_links(p: &P) -> R<Table> {
    let lua = p.sx.lua()?;
    if let Value::Table(t) = lua.named_registry_value::<Value>(LINKS_KEY)? {
        return Ok(t);
    }
    let fs: Value = p.defs()?.get("fs")?;
    let t: Table = lua.load(LINKS_LUA).set_name("=script.planet terraform links").call(fs)?;
    lua.set_named_registry_value(LINKS_KEY, t.clone())?;
    Ok(t)
}

/// the link from a class to another: its block (from, to, duration, resources) and its file
fn link_of(p: &P, from: Option<&str>, to: &str) -> R<Option<(Value, Value)>> {
    for l in items(&Value::Table(terraform_links(p)?))? {
        let Value::Table(l) = l else { continue };
        let block: Value = l.get("block")?;
        if vtext(&p.dfield(&block, "from")?).as_deref() == from && vtext(&p.dfield(&block, "to")?).as_deref() == Some(to) {
            return Ok(Some((block, l.get("file")?)));
        }
    }
    Ok(None)
}

fn country_of_planet(p: &P, planet: Block) -> R<Option<f64>> {
    if let Some(o) = p.id_at(Some(planet), "owner") {
        return Ok(Some(o));
    }
    let sys = p.num(p.blk(Some(planet), "coordinate"), "origin");
    p.index("system_owner", sys)
}

/// the process finished (Finish + FinishTerraformation): the class (change_pc), the planet
/// terraformed (bit 11, terraformed_by), on_terraforming_complete (two draws) with a country
fn finish_process(p: &P, pid: Option<f64>, planet: Block, process: Block, who: Option<f64>) -> R<()> {
    let to = p.text(Some(process), "terraform_type");
    cancel_terraform(p, pid)?;
    if let Some(to) = to {
        let effects: Table = p.sx.module("engine.systems")?.get("effects")?;
        if let Value::Function(f) = effects.get::<Value>("change_pc")? {
            let t = new_table(p)?;
            t.set("kind", "planet")?;
            t.set("id", pid)?;
            t.set("class", to)?;
            let _ = f.call::<MultiValue>(t);
        }
    }
    set_bit(p, planet, 11, true)?;
    if let (Some(who), Some(pid)) = (who, pid) {
        p.set(planet, "terraformed_by", who, false)?;
        on_action(p, "on_terraforming_complete", &[scope_table(p, "planet", pid)?, scope_table(p, "country", who)?])?;
    }
    Ok(())
}

/// The link's cost (its resources' cost blocks, their triggers in the planet's scope, with the
/// colony's cost modifiers: engine.economy, as render.windows.planet.def_cost) taken from the
/// country's stockpile.
fn charge(p: &P, link: &Value, file: &Value, pid: Option<f64>, who: Option<f64>) -> R<()> {
    let Ok(econ) = p.sx.module("engine.economy") else { return Ok(()) };
    let rb = p.dfield(link, "resources")?;
    let init: Value = econ.get("init")?;
    let (true, Value::Function(init)) = (truthy(&rb), init) else { return Ok(()) };
    init.call::<()>(())?;
    let file = if truthy(file) { file.clone() } else { Value::String(p.sx.lua()?.create_string("")?) };
    let t: Value = econ.get::<Function>("template")?.call((rb, file))?;
    let (Value::Table(t), Some(who)) = (t, who) else { return Ok(()) };
    let this = match pid {
        Some(i) => scope_table(p, "planet", i)?,
        None => p.table(&Scope::NONE),
    };
    let cctx = new_ctx(p, this, scope_table(p, "country", who)?, Value::Nil)?;
    let value_of: Function = econ.get("value_of")?;
    let mut cost = new_table(p)?;
    for b in items(&t.get::<Value>("cost")?)? {
        let Value::Table(b) = b else { continue };
        let trigger: Value = b.get("trigger")?;
        if truthy(&trigger) && !eval_trigger(p, &trigger, &cctx)? {
            continue;
        }
        let mult: Value = b.get("mult")?;
        let mut m = 1.0;
        if truthy(&mult) {
            let v: Value = value_of.call((mult, p.sx.ctx_value(&cctx)?))?;
            if truthy(&v) {
                m = num(&v)?;
            }
        }
        for rv in items(&b.get::<Value>("values")?)? {
            let Value::Table(rv) = rv else { continue };
            let resource: Value = rv.get(1)?;
            let v: Value = value_of.call((rv.get::<Value>(2)?, p.sx.ctx_value(&cctx)?))?;
            let v = if truthy(&v) { num(&v)? } else { 0.0 };
            let had = vnum(&cost.get::<Value>(resource.clone())?).unwrap_or(0.0);
            cost.set(resource, had + v * m)?;
        }
    }
    let cid = p.colony_of_planet(pid)?;
    let modifiers: Value = match cid {
        Some(cid) => econ.get::<Function>("modifiers")?.call(("colony", cid))?,
        None => Value::Nil,
    };
    let modifiers = if truthy(&modifiers) { modifiers } else { Value::Table(new_table(p)?) };
    let category: Value = t.get("category")?;
    let category = if truthy(&category) { category } else { Value::String(p.sx.lua()?.create_string("terraforming")?) };
    if let Value::Function(apply) = econ.get::<Value>("apply")? {
        if let Ok(Value::Table(applied)) = apply.call::<Value>((category, "cost", cost.clone(), 1.0, modifiers, p.sx.ctx_value(&cctx)?)) {
            cost = applied;
        }
    }
    let module = p.blk(p.blk(p.obj("country", Some(who)), "modules"), "standard_economy_module");
    let Some(stock) = p.blk(module, "resources") else { return Ok(()) };
    let mut resources = Vec::new();
    for pair in cost.pairs::<Value, Value>() {
        let (r, v) = pair?;
        if let Some(r) = vtext(&r) {
            resources.push((r, num(&v)?));
        }
    }
    resources.sort_by(|a, b| a.0.cmp(&b.0));
    for (r, v) in resources {
        if v != 0.0 {
            let had = p.num(Some(stock), &r).unwrap_or(0.0);
            p.set(stock, &r, had - v, false)?;
        }
    }
    Ok(())
}

fn begun(p: &P, pid: Option<f64>, who: Option<f64>) -> R<()> {
    let Some(pid) = pid else { return Ok(()) };
    on_action(p, "on_terraforming_begun", &[scope_table(p, "planet", pid)?, country_table(p, who)?])
}

/// start_terraform_process = <class> | { class inherit_entity } (CStartTerraformProcessEffect):
/// the link from the planet's class to the target; without one nothing; the link's cost charged to
/// the owner (else the system's owner), a timed process of its duration, on_terraforming_begun
fn start_terraform_process(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    let to = target_class(&p, e, ctx)?;
    let from = p.text(Some(planet), "planet_class");
    let Some(to) = to else { return Ok(()) };
    let Some((link, file)) = link_of(&p, from.as_deref(), &to)? else { return Ok(()) };
    let who = country_of_planet(&p, planet)?;
    if process(&p, planet).is_some() {
        cancel_terraform(&p, pid)?;
    }
    charge(&p, &link, &file, pid, who)?;
    let days = vnum(&p.dfield(&link, "duration")?).unwrap_or(1.0);
    start_terraform(&p, pid, &to, days)?;
    begun(&p, pid, who)
}

/// start_terraform_progress = <class> (CStartScriptedTerraformProcessEffect): a scripted process
/// (no link, no cost; any existing one cancelled), its total 1 (the progress effects' fractions)
/// [I the total], on_terraforming_begun
fn start_terraform_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    let Some(to) = target_class(&p, e, ctx)? else { return Ok(()) };
    if process(&p, planet).is_some() {
        cancel_terraform(&p, pid)?;
    }
    start_terraform(&p, pid, &to, 1.0)?;
    if let Some(b) = process(&p, planet) {
        let h = p.h(b)?;
        append(&p, h, "scripted", "yes")?;
    }
    let who = country_of_planet(&p, planet)?;
    begun(&p, pid, who)
}

/// stop_terraform_process = <target> (CStopTerraformProcessEffect): the process deleted, no refund
fn stop_terraform_process(sx: &Sx, _: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    if planet.is_some_and(|b| process(&p, b).is_some()) {
        cancel_terraform(&p, pid)?;
    }
    Ok(())
}

/// cancel_terraformation = yes (CCancelTerraformEffect): the same while terraforming
fn cancel_terraformation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    stop_terraform_process(sx, e, ctx)
}

/// the progress plus (or set to) f; at the total the process finishes (on_terraforming_complete
/// with a country, when the progress is above 0)
fn terraform_progress(sx: &Sx, e: &Stmt, ctx: &Ctx, set: bool) -> R<()> {
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    let Some(b) = process(&p, planet) else { return Ok(()) };
    let v = p.value(e, ctx)?;
    let prog = if set { v } else { p.num(Some(b), "progress").unwrap_or(0.0) + v };
    p.set(b, "progress", prog, false)?;
    if prog >= p.num(Some(b), "total").unwrap_or(1.0) {
        let who = if prog > 0.0 { country_of_planet(&p, planet)? } else { None };
        finish_process(&p, pid, planet, b, who)?;
    }
    Ok(())
}

/// add_terraform_progress = f (CAddScriptedTerraformProcessEffect)
fn add_terraform_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    terraform_progress(sx, e, ctx, false)
}

/// set_terraform_progress = f (CSetScriptedTerraformProcessEffect)
fn set_terraform_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    terraform_progress(sx, e, ctx, true)
}

/// finish_terraformation = yes (CFinishTerraformationEffect): the process finished now
fn finish_terraformation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let (planet, pid) = scope_planet(&p, ctx)?;
    let Some(planet) = planet else { return Ok(()) };
    let Some(b) = process(&p, planet) else { return Ok(()) };
    let who = country_of_planet(&p, planet)?;
    finish_process(&p, pid, planet, b, who)
}

/// add_terraformation_total_time_mult = f (CAddTerraformationTimeEffect): a timed process's
/// multiplier + f, its total the initial days x the multiplier (no completion check)
fn add_terraformation_total_time_mult(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let (planet, _) = scope_planet(&p, ctx)?;
    let Some(b) = planet.and_then(|x| process(&p, x)) else { return Ok(()) };
    if p.is(Some(b), "scripted", "yes") {
        return Ok(());
    }
    let initial = p.num(Some(b), "initial_total").or_else(|| p.num(Some(b), "total")).unwrap_or(0.0);
    if p.field(Some(b), "initial_total").is_none() {
        let h = p.h(b)?;
        append(&p, h, "initial_total", initial)?;
    }
    let mult = p.num(Some(b), "total_days_mult").unwrap_or(1.0) + p.value(e, ctx)?;
    p.set(b, "total_days_mult", mult, false)?;
    p.set(b, "total", initial * mult, false)
}

// ---------------------------------------------------------------------------------------------
// pops

/// n pops of the group (with `random`, one draw of the scope's random state in [n - r, n + r],
/// made even at 0), clamped to its size; the group out of its colony when emptied; a sacrifice
/// fires on_pop_sacrificed (even at 0)
fn kill_pops(sx: &Sx, e: &Stmt, ctx: &Ctx, sacrifice: bool) -> R<()> {
    let p = P::new(sx)?;
    let Some(x) = param(e, "pop_group") else { return Ok(()) };
    let Some(text) = x.value.text() else { return Ok(()) };
    sx.sync()?;
    let Some(g) = p.resolved(text, ctx, Some(x))? else { return Ok(()) };
    let Some(gid) = p.id_if(&g, "pop_group") else { return Ok(()) };
    let Some(gb) = p.obj("pop_groups", Some(gid)) else { return Ok(()) };
    let size = p.num(Some(gb), "size").unwrap_or(0.0);
    let mut n = if let Some(a) = param(e, "amount") {
        p.value(a, ctx)?
    } else if let Some(pc) = param(e, "percentage") {
        p.value(pc, ctx)? * size
    } else {
        0.0
    };
    if let Some(random) = param(e, "random") {
        let r = p.value(random, ctx)?;
        let d = scope_draw(&p, ctx)?;
        n = (n - r) + (2.0 * r) * (lua_mod(d, 100000.0) / 100000.0);
    }
    n = lua_max(0.0, lua_min(size, n)).floor();
    let cid = p.id_at(Some(gb), "planet");
    let pops = sx.module("engine.pops")?;
    let cat = param_unq(e, "growth_category").unwrap_or_else(|| "GROWTH_CAT_OTHER".to_string());
    if n > 0.0 {
        if let Value::Function(add_size) = pops.get::<Value>("add_size")? {
            add_size.call::<()>((gid, cid, -n, cat))?;
            if p.num(Some(gb), "size").unwrap_or(0.0) <= 0.0 {
                if let Some(l) = p.blk(p.obj("colony", cid), "pop_groups") {
                    p.remove_value(l, gid)?;
                }
                p.set(gb, "killed", "yes", false)?;
            }
        }
    }
    if sacrifice {
        draw(&p)?;
        draw(&p)?;
        draw(&p)?;
        on_action(&p, "on_pop_sacrificed", &[scope_table(&p, "pop_group", gid)?])?;
    }
    Ok(())
}

/// kill_pop_group = { pop_group amount | percentage random growth_category } (CKillPopGroupEffect)
fn kill_pop_group(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    kill_pops(sx, e, ctx, false)
}

/// sacrifice_pop_group (CSacrificePopGroupEffect)
fn sacrifice_pop_group(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    kill_pops(sx, e, ctx, true)
}

/// weighted_random_owned_pop_group = { limit effects } (CWeightedRandomOwnedPopGroupEffect [I]):
/// one owned pop group, each weighted by its size
fn weighted_random_owned_pop_group(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Val::Block(body) = &e.value else { return Ok(()) };
    let p = P::new(sx)?;
    let f: Value = sx.lists.raw_get("owned_pop_group")?;
    let list = sx.call_list(&f, sx.this(ctx)?.as_ref(), ctx)?;
    let mut chosen = Vec::new();
    let mut total = 0.0;
    for s in list {
        if let Some(limit) = param(e, "limit") {
            let c = sx.push(ctx, Some(s.clone()));
            if !sx.trigger_val(&limit.value, &c)? {
                continue;
            }
        }
        let size = p.num(p.obj("pop_groups", p.id(&s)), "size").unwrap_or(0.0);
        if size > 0.0 {
            chosen.push((s, size));
            total += size;
        }
    }
    if total <= 0.0 {
        return Ok(());
    }
    let sr: Option<Table> = match sx.m.get::<Value>("scope_iter")? {
        Value::Table(t) => Some(t),
        _ => None,
    };
    let mut iter = Value::Nil;
    if let Some(sr) = &sr {
        iter = sr.get::<Function>("begin")?.call(sx.ctx_value(ctx)?)?;
    }
    let mut drawn = Value::Nil;
    if let (true, Some(sr)) = (truthy(&iter), &sr) {
        drawn = sr.get::<Function>("draw")?.call(iter.clone())?;
    }
    let drawn = if truthy(&drawn) { num(&drawn)? } else { num(&sx.e_call("rand", ())?)? };
    let mut r = lua_mod(drawn, total);
    let mut pick = None;
    for (i, (_, w)) in chosen.iter().enumerate() {
        if r < *w {
            pick = Some(i);
            break;
        }
        r -= w;
    }
    let (s, _) = chosen.swap_remove(pick.unwrap_or(chosen.len() - 1));
    let c = sx.push(ctx, Some(s));
    if let (true, Some(sr)) = (truthy(&iter), &sr) {
        sr.get::<Function>("element")?.call::<()>((iter, sx.ctx_value(&c)?, "random"))?;
    }
    sx.effect(body, &c, Skip::Static(ITER_PARAMS))
}

/// owned_planet_list_tooltip = { limit } (a tooltip only: the matching colonies listed; no effect
/// on the game) [I]
fn owned_planet_list_tooltip(_: &Sx, _: &Stmt, _: &Ctx) -> R<()> {
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// holdings and branch offices: the colony's `externally_owned_buildings = { { owner_type
// building_owner buildings = { ids } } }` (the block E.branch_office_owner reads) [I the layout]

/// the owner's block of that type (a handle, or the table just made), made when `create`
fn external(p: &P, c: Block, owner_type: &str, owner: f64, create: bool) -> R<Option<Value>> {
    let mut list = p.blk(Some(c), "externally_owned_buildings");
    for b in p.blocks(list.map(crate::world::Value::Block)) {
        if p.text(Some(b), "owner_type").as_deref() == Some(owner_type) && p.id_at(Some(b), "building_owner") == Some(owner) {
            return Ok(Some(p.h(b)?));
        }
    }
    if !create {
        return Ok(None);
    }
    if list.is_none() {
        let h = p.h(c)?;
        append(p, h, "externally_owned_buildings", new_table(p)?)?;
        list = p.blk(Some(c), "externally_owned_buildings");
    }
    let Some(list) = list else { return err("externally_owned_buildings is not a block") };
    let b = new_table(p)?;
    append(p, b.clone(), "owner_type", owner_type)?;
    append(p, b.clone(), "building_owner", owner)?;
    append(p, b.clone(), "buildings", new_table(p)?)?;
    let h = p.h(list)?;
    p.call("push", (h, b.clone()))?;
    Ok(Some(Value::Table(b)))
}

/// add_holding = { holding owner } (CAddHoldingEffect): a building of the type owned by the country
/// (CColony::AddBuilding with an owner), in the colony's holdings
fn add_holding(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let t = param_unq(e, "holding");
    let owner = target_country_param(&p, e, "owner", ctx)?;
    let (Some(c), Some(t), Some(owner)) = (c, t, owner) else { return Ok(()) };
    if !truthy(&p.def("common/buildings", Some(&t))?) {
        return Ok(());
    }
    let bb = new_table(&p)?;
    append_quoted(&p, bb.clone(), "type", t)?;
    append(&p, bb.clone(), "owner", owner)?;
    let bid = create(&p, "buildings", bb)?;
    let Some(b) = external(&p, c, "holding", owner, true)? else { return Ok(()) };
    let list = p.call("child", (b, "buildings"))?;
    p.call("append_value", (list, bid))?;
    Ok(())
}

/// remove_holding = { holding owner } (CRemoveHoldingEffect: RemoveBuildingType(type, owner))
fn remove_holding(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let t = param_unq(e, "holding");
    let owner = target_country_param(&p, e, "owner", ctx)?;
    let (Some(c), Some(t), Some(owner)) = (c, t, owner) else { return Ok(()) };
    let Some(b) = external(&p, c, "holding", owner, false)? else { return Ok(()) };
    let l = lfield(&p, &b, "buildings")?;
    for bid in numbers(&p.call("list", l.clone())?)? {
        if bid == NO_ID {
            continue;
        }
        let bb = p.obj("buildings", Some(bid));
        if bb.is_some() && p.text(bb, "type").as_deref() == Some(&*t) {
            p.call("remove_value", (l, lua_tostring(bid)))?;
            return p.remove("buildings", bid);
        }
    }
    Ok(())
}

/// establish_branch_office = <country> (CEstablishBranchOfficeEffect): the colony's branch office
/// of the country (owner_type corporate)
fn establish_branch_office(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let Some(c) = scope_colony(&p, ctx)?.0 else { return Ok(()) };
    let Some(owner) = target_country(&p, Some(e), ctx)? else { return Ok(()) };
    if let Some(f) = sx.e_fn("branch_office_owner")? {
        let pid = p.planet_id(sx.this(ctx)?.as_ref());
        if truthy(&f.call::<Value>(("planet", pid))?) {
            return Ok(());
        }
    }
    external(&p, c, "corporate", owner, true)?;
    Ok(())
}

/// close_branch_office = yes (CCloseBranchOfficeEffect): the branch office and its buildings gone
fn close_branch_office(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if !yes(e) {
        return Ok(());
    }
    let p = P::new(sx)?;
    let c = scope_colony(&p, ctx)?.0;
    let Some(list) = p.blk(c, "externally_owned_buildings") else { return Ok(()) };
    for b in p.blocks(Some(crate::world::Value::Block(list))) {
        if p.text(Some(b), "owner_type").as_deref() == Some("corporate") {
            for bid in p.ids_at(Some(b), "buildings") {
                p.remove("buildings", bid)?;
            }
            let (l, h) = (p.h(list)?, p.h(b)?);
            p.call("remove_entry", (l, h))?;
            return Ok(());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// countries, species, leaders

/// create_point_of_interest = { id name desc event_chain location } (CCreatePointOfInterest
/// Effect): a point of interest of the scope's country (`points_of_interest` [I key]), located at
/// `location` (else the scope)
fn create_point_of_interest(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    sx.sync()?;
    let c = p.scope_country(ctx)?;
    let (Some(c), Some(id)) = (c, param_unq(e, "id")) else { return Ok(()) };
    let mut loc = p.this(ctx)?;
    if let Some(t) = p.param_scope(e, "location", ctx)? {
        loc = t;
    }
    let Some(oc) = p.obj("country", Some(c)) else { return err("create_point_of_interest: no such country") };
    let mut list = p.blk(Some(oc), "points_of_interest");
    if list.is_none() {
        let h = p.h(oc)?;
        append(&p, h, "points_of_interest", new_table(&p)?)?;
        list = p.blk(Some(oc), "points_of_interest");
    }
    let Some(list) = list else { return err("points_of_interest is not a block") };
    let b = new_table(&p)?;
    append_quoted(&p, b.clone(), "id", id)?;
    for k in ["name", "desc", "event_chain"] {
        if param(e, k).is_some() {
            append_quoted(&p, b.clone(), k, param_unq(e, k))?;
        }
    }
    let lb = new_table(&p)?;
    let (kind, lid) = sx.kind_id(&loc)?;
    append(&p, lb.clone(), "type", kind)?;
    append(&p, lb.clone(), "id", lid)?;
    append(&p, b.clone(), "location", lb)?;
    let h = p.h(list)?;
    p.call("push", (h, b))?;
    Ok(())
}

/// remove_point_of_interest = <id> (a planet or a country): the scope's country's point of interest
/// of the id
fn remove_point_of_interest(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    sx.sync()?;
    let c = p.scope_country(ctx)?;
    let (Some(c), Some(id)) = (c, e.value.text()) else { return Ok(()) };
    let Some(list) = p.blk(p.obj("country", Some(c)), "points_of_interest") else { return Ok(()) };
    for b in p.blocks(Some(crate::world::Value::Block(list))) {
        if p.text(Some(b), "id").as_deref() == Some(id) {
            let (l, h) = (p.h(list)?, p.h(b)?);
            p.call("remove_entry", (l, h))?;
            return Ok(());
        }
    }
    Ok(())
}

/// set_custom_capital_location = <target> (a country): `custom_capital_location = { type id }`
fn set_custom_capital_location(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "country") {
        return Ok(());
    }
    sx.sync()?;
    let Some(t) = p.target(e, ctx)? else { return Ok(()) };
    let Some(country) = p.obj("country", p.id(&sc)) else { return err("set_custom_capital_location: no such country") };
    let h = p.h(country)?;
    let b = p.call("child", (h, "custom_capital_location"))?;
    p.call("replace", (b.clone(), new_table(&p)?))?;
    let (kind, id) = sx.kind_id(&t)?;
    append(&p, b.clone(), "type", kind)?;
    append(&p, b, "id", id)
}

/// set_colonization_controls = { country type cooldown } (CSetSpeciesRightsEffect<
/// SSetColonizationControl>): the country's species rights for the species:
/// colonization_control_yes / _no, the old one kept as former_colonization_control; with cooldown
/// the change's date
fn set_colonization_controls(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(());
    }
    sx.sync()?;
    let sp = p.species_of_scope(&sc)?;
    let mut c = target_country_param(&p, e, "country", ctx)?;
    if c.is_none() {
        c = p.owner_country(ctx)?;
    }
    let (Some(sp), Some(c)) = (sp, c) else { return Ok(()) };
    let Some(val) = param_text(e, "type") else { return Ok(()) };
    let val = if val == "yes" || val == "no" { format!("colonization_control_{val}") } else { val.to_string() };
    let modules = p.blk(p.obj("country", Some(c)), "modules");
    let Some(module) = p.blk(modules, "standard_species_rights_module") else { return Ok(()) };
    let is_species = |b: Block| p.num(Some(b), "species_index") == Some(sp);
    let mut found = None;
    for x in p.w.entries(module) {
        if p.w.key_of(x).is_none() {
            continue;
        }
        let Some(v) = p.w.block_of(x) else { continue };
        if is_species(v) {
            found = Some(v);
        }
        for b in p.blocks(Some(crate::world::Value::Block(v))) {
            if is_species(b) {
                found = Some(b);
            }
        }
    }
    let rights = match found {
        Some(b) => p.h(b)?,
        None => {
            let mut list = p.blk(Some(module), "species_rights");
            if list.is_none() {
                let h = p.h(module)?;
                append(&p, h, "species_rights", new_table(&p)?)?;
                list = p.blk(Some(module), "species_rights");
            }
            let Some(list) = list else { return err("species_rights is not a block") };
            let rights = new_table(&p)?;
            append(&p, rights.clone(), "species_index", sp)?;
            let h = p.h(list)?;
            p.call("push", (h, rights.clone()))?;
            Value::Table(rights)
        }
    };
    let old = vtext(&lfield(&p, &rights, "colonization_control")?);
    if old.as_deref() == Some(&*val) {
        return Ok(());
    }
    lset(&p, &rights, "colonization_control", quoted(&val))?;
    if let Some(old) = old {
        lset(&p, &rights, "former_colonization_control", quoted(&old))?;
    }
    if param_text(e, "cooldown") == Some("yes") {
        let date = vtext(&p.meta("date")?).unwrap_or_default();
        lset(&p, &rights, "last_changed_colonization_control", quoted(&date))?;
    }
    Ok(())
}

/// set_habitability_trait = { trait } (a species: CSetHabitabilityTrait): its planet class
/// preference trait (a trait with a `<class>_habitability` of 1, `trait_pc_*_preference`) removed,
/// the trait added
fn set_habitability_trait(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() || !p.kind_is(&sc, "species") {
        return Ok(());
    }
    sx.sync()?;
    let t = param_unq(e, "trait");
    let s = p.obj("species", p.id(&sc));
    let (Some(t), Some(s)) = (t, s) else { return Ok(()) };
    let Some(traits) = p.blk(Some(s), "traits") else { return Ok(()) };
    for (pos, key, value) in keyed(&p, traits).into_iter().rev() {
        if key != "trait" {
            continue;
        }
        let Some(n) = value.map(|v| unquote(&v)) else { continue };
        if n.strip_prefix("trait_pc_").is_some_and(|r| r.ends_with("_preference")) || n.starts_with("trait_auto_mod_") {
            remove_at(&p, traits, pos)?;
        }
    }
    let h = p.h(traits)?;
    append_quoted(&p, h, "trait", t)
}

/// change_background_job = <job> (a leader: CLeader::SetBackgroundJob): the leader's `job`, not for
/// a gestalt's leader
fn change_background_job(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    let Some(job) = e.value.text() else { return Ok(()) };
    if sc.is_none() || !p.kind_is(&sc, "leader") {
        return Ok(());
    }
    sx.sync()?;
    let Some(l) = p.obj("leader", p.id(&sc)) else { return Ok(()) };
    if p.text(Some(l), "ethic").is_some_and(|t| t.contains("gestalt")) {
        return Ok(());
    }
    p.set(l, "job", quoted(job), false)
}

/// export_modifier_duration_to_variable = { modifier variable } (CExportModifierDuration
/// ToVariableEffect): the days left of the scope's timed modifier into the variable (none: 0)
fn export_modifier_duration_to_variable(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let sc = p.this(ctx)?;
    if sc.is_none() {
        return Ok(());
    }
    sx.sync()?;
    let (Some(m), Some(var)) = (param_unq(e, "modifier"), param_unq(e, "variable")) else { return Ok(()) };
    let store = [("planet", "planet"), ("country", "country"), ("pop_group", "pop_groups"), ("fleet", "fleet")]
        .iter()
        .find(|(k, _)| p.kind_is(&sc, k))
        .map(|x| x.1);
    let o = store.and_then(|s| p.obj(s, p.id(&sc)));
    let mut days = 0.0;
    for item in p.blocks(p.field(p.blk(o, "timed_modifier"), "items")) {
        if p.text(Some(item), "modifier").as_deref() == Some(&*m) {
            days = p.num(Some(item), "days").unwrap_or(0.0);
        }
    }
    let setvar: Function = sx.m.get::<Table>("store")?.get("setvar")?;
    setvar.call::<()>((p.table(&sc), var, days))?;
    let n: Value = sx.stats.get("script")?;
    sx.stats.set("script", vnum(&n).unwrap_or(0.0) + 1.0)?;
    Ok(())
}

/// steal_planet_output = { planet who resource max_amount percentage mode ... }
/// (CStealPlanetOutputEffect): the planet's colony's production (its `produces`) x percentage, each
/// resource capped at max_amount and (stealing) at the victim's stockpile; taken from the victim
/// (mode steal), given to the thief country
fn steal_planet_output(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let p = P::new(sx)?;
    let mut pid = p.planet_id(sx.this(ctx)?.as_ref());
    if let Some(t) = p.param_scope(e, "planet", ctx)? {
        if p.kind_is(&t, "planet") {
            pid = p.id(&t);
        }
    }
    sx.sync()?;
    let c = p.obj("colony", p.colony_of_planet(pid)?);
    let thief = target_country_param(&p, e, "who", ctx)?;
    let victim = p.id_at(p.obj("planet", pid), "owner");
    let (Some(c), Some(thief)) = (c, thief) else { return Ok(()) };
    if Some(thief) == victim {
        return Ok(());
    }
    let pct = match param(e, "percentage") {
        Some(x) => p.value(x, ctx)?,
        None => 1.0,
    };
    let max = match param(e, "max_amount") {
        Some(x) => p.value(x, ctx)?,
        None => 0.0,
    };
    let want = param_unq(e, "resource").unwrap_or_else(|| "all".to_string());
    let steal = param(e, "mode").is_none() || param_unq(e, "mode").as_deref() != Some("duplicate");
    let stock = |country: f64| p.blk(p.blk(p.blk(p.obj("country", Some(country)), "modules"), "standard_economy_module"), "resources");
    let vs = victim.and_then(stock);
    let Some(ts) = stock(thief) else { return Ok(()) };
    let Some(produces) = p.blk(Some(c), "produces") else { return Ok(()) };
    let amounts: Vec<(String, Option<f64>)> = p.w.statements(produces).into_iter().map(|(k, x)| (p.w.str(k).into_owned(), p.tonum(p.w.value(x)))).collect();
    for (k, n) in amounts {
        let Some(n) = n else { continue };
        if n > 0.0 && (want == "all" || want == k) {
            let mut amt = n * pct;
            if max > 0.0 {
                amt = lua_min(amt, max);
            }
            if let (true, Some(vs)) = (steal, vs) {
                amt = lua_min(amt, p.num(Some(vs), &k).unwrap_or(0.0));
                let had = p.num(Some(vs), &k).unwrap_or(0.0);
                p.set(vs, &k, had - amt, false)?;
            }
            if amt > 0.0 {
                let had = p.num(Some(ts), &k).unwrap_or(0.0);
                p.set(ts, &k, had + amt, false)?;
            }
        }
    }
    Ok(())
}

pub(super) fn register(b: &mut Builder) {
    b.effect("weighted_random_owned_pop_group", weighted_random_owned_pop_group);
    b.effect("owned_planet_list_tooltip", owned_planet_list_tooltip);

    b.effect("remove_all_buildings", remove_all_buildings);
    b.effect("remove_random_building", remove_random_building);
    b.effect("disable_building", disable_building);
    b.effect("ruin_building", ruin_building);
    b.effect("repair_building", repair_building);
    b.effect("repair_all_buildings", repair_all_buildings);
    b.effect("downgrade_all_buildings", downgrade_all_buildings);
    b.effect("downgrade_buildings_of_type", downgrade_buildings_of_type);
    b.effect("remove_all_districts", remove_all_districts);
    b.effect("remove_random_district", remove_random_district);
    b.effect("remove_zone", remove_zone);
    b.effect("validate_planet_buildings_and_districts", validate_planet_buildings_and_districts);
    b.effect("validate_and_repair_planet_buildings_and_districts", validate_and_repair_planet_buildings_and_districts);

    b.effect("set_planet_name", set_planet_name);
    b.effect("set_planet_size", set_planet_size);
    b.effect("set_ring", set_ring);
    b.effect("clear_planet_modifiers", clear_planet_modifiers);
    b.effect("reroll_planet_modifiers", reroll_planet_modifiers);
    b.effect("add_deposit_category_effect", add_deposit_category_effect);
    b.effect("add_random_non_blocker_deposit", add_random_non_blocker_deposit);
    b.trigger("can_add_random_non_blocker_deposit", can_add_random_non_blocker_deposit);
    b.trigger("is_blocker", is_blocker);
    b.effect("clear_blocker", clear_blocker);
    b.effect("reroll_deposits", reroll_deposits);
    b.effect("remove_planet", remove_planet);
    b.effect("spawn_planet", spawn_planet);

    b.effect("set_colony_type", set_colony_type);
    b.effect("set_planet_purge_type", set_planet_purge_type);
    b.effect("clear_planet_purge_type", clear_planet_purge_type);
    b.effect("change_colony_foundation_date", change_colony_foundation_date);
    b.effect("check_planet_employment", check_planet_employment);
    b.effect("calculate_modifier", calculate_modifier);
    b.effect("start_colony", start_colony);
    b.effect("add_colony_progress", add_colony_progress);
    b.effect("destroy_colony", destroy_colony);
    b.effect("conquer", conquer);
    b.effect("create_rebels", create_rebels);
    b.effect("select_decision", select_decision);

    b.effect("start_terraform_process", start_terraform_process);
    b.effect("start_terraform_progress", start_terraform_progress);
    b.effect("stop_terraform_process", stop_terraform_process);
    b.effect("cancel_terraformation", cancel_terraformation);
    b.effect("add_terraform_progress", add_terraform_progress);
    b.effect("set_terraform_progress", set_terraform_progress);
    b.effect("finish_terraformation", finish_terraformation);
    b.effect("add_terraformation_total_time_mult", add_terraformation_total_time_mult);

    b.effect("kill_pop_group", kill_pop_group);
    b.effect("sacrifice_pop_group", sacrifice_pop_group);

    b.effect("add_holding", add_holding);
    b.effect("remove_holding", remove_holding);
    b.effect("establish_branch_office", establish_branch_office);
    b.effect("close_branch_office", close_branch_office);

    b.effect("create_point_of_interest", create_point_of_interest);
    b.effect("remove_point_of_interest", remove_point_of_interest);
    b.effect("set_custom_capital_location", set_custom_capital_location);
    b.effect("set_colonization_controls", set_colonization_controls);
    b.effect("set_habitability_trait", set_habitability_trait);
    b.effect("change_background_job", change_background_job);
    b.effect("export_modifier_duration_to_variable", export_modifier_duration_to_variable);
    b.effect("steal_planet_output", steal_planet_output);
}

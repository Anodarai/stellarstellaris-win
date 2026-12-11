//! The fleet package's effects that make or change fleets, ships, armies and designs
//! (`simscript/handlers/fleet_create.lua`). Fleets and ships are made through the objects module's
//! engine effects (create_fleet, create_ship, set_fleet_owner: engine/script/objects_fleets.lua),
//! armies and designs through engine/fleets/script.lua; each sets the last_created_* it makes.
//! [I] unless marked.

use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Table, Value as Lv};

use super::{entry, lua_id, lua_ids, nx, param, quoted, text_of, unq, yes, Entries, Fx, Node, NO_ID};
use crate::script::core::{tonumber, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;
use crate::script::value::{lua_max, lua_mod};
use crate::world::{lua_tostring, Block, Value};

// -----------------------------------------------------------------------------------------
// the engine effects (the objects module's, else E's)

fn objects_fn(x: &Fx, name: &str) -> R<Option<Function>> {
    match x.sx.m.raw_get::<Lv>("objects")? {
        Lv::Table(o) => Ok(match o.get::<Lv>(name)? {
            Lv::Function(f) => Some(f),
            _ => None,
        }),
        _ => Ok(None),
    }
}

fn push(x: &Fx, t: Table) -> R<()> {
    match objects_fn(x, "push")? {
        Some(f) => f.call(t),
        None => x.sx.e_call("push", t).map(|_| ()),
    }
}

/// A handle for an object about to be made, the ctx's last_created_<kind>.
fn created(x: &Fx, ctx: &Ctx, kind: &str) -> R<Lv> {
    let h = x.sx.e_call("new_handle", ())?;
    let twin = x.sx.twin(ctx)?;
    match objects_fn(x, "created")? {
        Some(f) => f.call::<()>((twin, kind, h.clone()))?,
        None => twin.get::<Table>("created")?.set(kind, h.clone())?,
    }
    Ok(h)
}

/// E.resolve(handle)
fn made(x: &Fx, h: &Lv) -> R<Option<f64>> {
    Ok(lua_id(&x.sx.e_call("resolve", h.clone())?))
}

/// An engine effect's table, with its `type`.
fn effect_table(x: &Fx, kind: &str) -> R<Table> {
    let t = x.sx.lua()?.create_table()?;
    t.raw_set("type", kind)?;
    Ok(t)
}

/// `{ key = "name" }` as a plain Lua table
fn name_table(x: &Fx, name: &str) -> R<Table> {
    let t = x.sx.lua()?.create_table()?;
    x.call::<()>("engine.world", "append", (&t, "key", name, true))?;
    Ok(t)
}

/// push create_ship { fleet design handle name = "random" }, the ship made for last_created_ship
fn push_ship(x: &Fx, ctx: &Ctx, fleet: f64, design: f64) -> R<Lv> {
    let h = created(x, ctx, "ship")?;
    let t = effect_table(x, "create_ship")?;
    t.raw_set("fleet", fleet)?;
    t.raw_set("design", design)?;
    t.raw_set("handle", h.clone())?;
    t.raw_set("name", "random")?;
    push(x, t)?;
    Ok(h)
}

fn push_owner(x: &Fx, fleet: f64, country: f64) -> R<()> {
    let t = effect_table(x, "set_fleet_owner")?;
    t.raw_set("id", fleet)?;
    t.raw_set("country", country)?;
    push(x, t)
}

// -----------------------------------------------------------------------------------------
// designs

/// `require("engine.script.objects").fleets.designs[name]`, when there are fleets
fn designs_fn(x: &Fx, name: &str) -> R<Option<Function>> {
    match x.module("engine.script.objects")?.get::<Lv>("fleets")? {
        Lv::Table(fleets) => Ok(Some(fleets.get::<Table>("designs")?.get(name)?)),
        _ => Ok(None),
    }
}

fn size_class(x: &Fx, size: Option<&str>) -> R<Option<String>> {
    let Some(size) = size else { return Ok(None) };
    match x.rt::<Lv>("ship_size_field", (size, "class"))? {
        Lv::String(s) => Ok(Some(s.to_string_lossy().to_string())),
        _ => Ok(None),
    }
}

fn size_mult(x: &Fx, did: f64) -> R<f64> {
    let Some(size) = x.design_size(did, 0.0) else { return Ok(1.0) };
    let v: Lv = x.rt("ship_size_field", (size, "size_multiplier"))?;
    Ok(tonumber(&v).unwrap_or(1.0))
}

/// a design named by a key, a target or last_created_design: its id (`e`: the statement the text
/// is in, as eval.resolve takes it)
fn design_named(x: &Fx, text: &str, ctx: &Ctx, e: Lv) -> R<Option<f64>> {
    let (found, sc) = x.resolve_with(text, ctx, e)?;
    if found {
        return Ok(sc.filter(|s| !s.is_none() && x.is_design(s)).map(|s| x.id(&s)));
    }
    match designs_fn(x, "global")? {
        Some(global) => Ok(lua_id(&global.call::<Lv>(unq(text))?)),
        None => Ok(None),
    }
}

/// design_of(x, ctx)
fn design_of(x: &Fx, s: Option<&Stmt>, ctx: &Ctx) -> R<Option<f64>> {
    let Some(s) = s else { return Ok(None) };
    let Some(text) = s.value.text() else { return Ok(None) };
    let e = Lv::Table(x.sx.lh(&s.lua)?);
    design_named(x, text, ctx, e)
}

/// design_of of a bare name (`{ value = { text = name } }`)
fn design_by_name(x: &Fx, name: &str, ctx: &Ctx) -> R<Option<f64>> {
    let lua = x.sx.lua()?;
    let value = lua.create_table()?;
    value.raw_set("text", name)?;
    let e = lua.create_table()?;
    e.raw_set("value", value)?;
    design_named(x, name, ctx, Lv::Table(e))
}

/// the country's military designs (their first stage a designable military size)
fn military_designs(x: &Fx, country: f64) -> R<Vec<f64>> {
    let mut out = Vec::new();
    for did in x.owned_designs(country) {
        let size = x.design_size(did, 0.0);
        if size_class(x, size.as_deref())?.as_deref() == Some("shipclass_military") {
            out.push(did);
        }
    }
    Ok(out)
}

/// the country's `ship_design_collection.ship_design` list, made if it has none
fn collection(x: &Fx, country: f64) -> R<Option<Block>> {
    let Some(c) = x.object("country", country) else { return Ok(None) };
    let col = match x.field(c, "ship_design_collection") {
        Some(Value::Block(b)) => b,
        _ => x.add_block(c, "ship_design_collection", &[])?,
    };
    Ok(Some(match x.field(col, "ship_design") {
        Some(Value::Block(b)) => b,
        _ => x.add_block(col, "ship_design", &[])?,
    }))
}

/// create_ship_design = { design ftl } (any scope): a new design, a copy of the global design,
/// for last_created_design (CCreateShipDesignEffect: the ftl's country's drive, not modelled)
fn create_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(name) = text_of(param(&e.value, "design")) else { return Ok(()) };
    let x = Fx::new(sx)?;
    let h = created(&x, ctx, "design")?;
    let t = effect_table(&x, "create_ship_design")?;
    t.raw_set("design", name)?;
    t.raw_set("handle", h)?;
    push(&x, t)?;
    sx.sync()
}

/// add_ship_design = <design> (a country): its collection gains it
fn add_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(()) };
    sx.sync()?;
    let Some(did) = design_of(&x, Some(e), ctx)? else { return Ok(()) };
    let Some(list) = collection(&x, c)? else { return Ok(()) };
    if x.id_list(Some(Value::Block(list))).contains(&did) {
        return Ok(());
    }
    x.w.push_text(list, &lua_tostring(did), false)?;
    Ok(())
}

/// remove_ship_design = <design> (a country): its collection loses it
fn remove_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(()) };
    sx.sync()?;
    let Some(did) = design_of(&x, Some(e), ctx)? else { return Ok(()) };
    if let Some(list) = collection(&x, c)? {
        x.w.remove_value(list, &lua_tostring(did));
    }
    Ok(())
}

/// the game's global designs (`ship_designs.global_ship_design = { { name ship_design } }`).
/// None without a `ship_designs` (every save has one; the Lua then wrote a table that is not
/// saved).
fn globals(x: &Fx) -> R<Option<Block>> {
    let Some(Value::Block(sd)) = x.w.meta("ship_designs") else { return Ok(None) };
    Ok(Some(match x.field(sd, "global_ship_design") {
        Some(Value::Block(b)) => b,
        _ => x.add_block(sd, "global_ship_design", &[])?,
    }))
}

/// the global entry of a design
fn global_entry(x: &Fx, g: Block, did: f64) -> Option<Block> {
    x.w.blocks(g).into_iter().find(|&b| x.field_ref(b, "ship_design") == Some(did))
}

/// add_global_ship_design = <design> (any scope)
fn add_global_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    let Some(did) = design_of(&x, Some(e), ctx)? else { return Ok(()) };
    let Some(g) = globals(&x)? else { return Ok(()) };
    if global_entry(&x, g, did).is_some() {
        return Ok(());
    }
    let mut b: Entries = Vec::new();
    if let Some(name) = x.design(did).and_then(|d| x.field_block(d, "name")) {
        b.push(entry("name", Node::Copy(name)));
    }
    b.push(entry("ship_design", nx(did)));
    let b = x.build(&b)?;
    x.w.push_block(g, b)?;
    Ok(())
}

/// remove_global_ship_design = <design> (any scope)
fn remove_global_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::synced(sx)?;
    let Some(did) = design_of(&x, Some(e), ctx)? else { return Ok(()) };
    let Some(g) = globals(&x)? else { return Ok(()) };
    if let Some(b) = global_entry(&x, g, did) {
        x.w.remove_block_entry(g, b);
    }
    Ok(())
}

/// set_ship_design = { design random_existing_design } (a ship, a fleet: each ship): the ship's
/// design changed (its hit points the new design's)
fn set_ship_design(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text().is_some() {
        return Ok(());
    }
    let x = Fx::synced(sx)?;
    let mut did = design_of(&x, param(&e.value, "design"), ctx)?;
    let random = param(&e.value, "random_existing_design");
    if did.is_none() && random.is_some() {
        let owner = match x.this_fleet(ctx)? {
            Some(fid) => x.fleet_owner(fid)?,
            None => None,
        };
        if let (Some(owner), Some(find)) = (owner, designs_fn(&x, "find_random")?) {
            did = lua_id(&find.call::<Lv>((owner, text_of(random)))?);
        }
    }
    let Some(did) = did else { return Ok(()) };
    let create = x.module("engine.fleets.create")?;
    for sid in x.this_ships(ctx)? {
        let Some(s) = x.ship(sid) else { continue };
        let Some(sdi) = x.field_block(s, "ship_design_implementation") else { continue };
        x.set_num(sdi, "design", did)?;
        x.set_num(sdi, "upgrade", NO_ID)?;
        x.set_num(sdi, "growth_stage", 0.0)?;
        let owner = x.fleet_owner(x.ship_fleet(sid).unwrap_or(-1.0))?;
        let Lv::Function(hit_points) = create.get::<Lv>("hit_points")? else { continue };
        let (hull, armor, shield): (Lv, Lv, Lv) = hit_points.call((owner, did, 0))?;
        if !truthy(&hull) {
            continue;
        }
        for (key, v) in [("hitpoints", &hull), ("armor_hitpoints", &armor), ("shield_hitpoints", &shield)] {
            // (a nil pool is not in the Lua's table: neither its key nor its max is written)
            if v.is_nil() {
                continue;
            }
            let v = tonumber(v).unwrap_or(0.0);
            x.setn(s, key, v)?;
            x.setn(s, &format!("max_{key}"), v)?;
        }
    }
    Ok(())
}

/// set_auto_upgrade_components = yes/no (a design): `upgrade_ship_components`
fn set_auto_upgrade_components(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() || !x.is_design(&sc) {
        return Ok(());
    }
    sx.sync()?;
    if let Some(d) = x.design(x.id(&sc)) {
        x.set_text(d, "upgrade_ship_components", if yes(e) { "yes" } else { "no" })?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// fleets

/// a fleet made with ships of the designs (owner set first, then the ships), its effect run in
/// its scope (this = the fleet)
fn make_fleet(x: &Fx, ctx: &Ctx, owner: Option<f64>, name: Option<String>, designs: &[f64], effect: Option<&Stmt>) -> R<()> {
    let h = created(x, ctx, "fleet")?;
    let t = effect_table(x, "create_fleet")?;
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        t.raw_set("name", name_table(x, &name)?)?;
    }
    t.raw_set("handle", h.clone())?;
    push(x, t)?;
    x.sx.sync()?;
    let Some(fid) = made(x, &h)? else { return Ok(()) };
    if let Some(owner) = owner {
        push_owner(x, fid, owner)?;
    }
    for &did in designs {
        push_ship(x, ctx, fid, did)?;
    }
    x.sx.sync()?;
    let Some(block) = effect.and_then(|e| e.value.block()) else { return Ok(()) };
    if x.sx.lh(&block.lua)?.raw_len() == 0 {
        return Ok(());
    }
    let c2 = x.sx.push(ctx, Some(x.scope("fleet", fid)?));
    let draw: Lv = x.sx.m.raw_get("scope_draw")?;
    let seed: Lv = x.sx.m.raw_get("seed_scope")?;
    if let (Lv::Function(draw), Lv::Function(seed)) = (draw, seed) {
        let d: Lv = draw.call(x.sx.twin(ctx)?)?;
        seed.call::<()>((x.sx.twin(&c2)?, d))?;
    }
    x.sx.eval_effect(block, &c2, &[])
}

/// An entry of `ship_designs`.
struct Pick {
    did: f64,
    weight: f64,
    min: f64,
    max: Option<f64>,
}

impl Pick {
    fn one(did: f64, weight: f64) -> Pick {
        Pick { did, weight, min: 0.0, max: None }
    }
}

/// the designs listed by `ship_designs = { NAME | { design weight min max } }`, else None
fn listed_designs(x: &Fx, e: &Stmt, ctx: &Ctx) -> R<Option<Vec<Pick>>> {
    let Some(block) = param(&e.value, "ship_designs").and_then(|s| s.value.block()) else { return Ok(None) };
    let items = x.sx.lh(&block.lua)?;
    let mut out = Vec::new();
    for i in 1.. {
        let it: Lv = items.raw_get(i)?;
        let it = match it {
            Lv::Nil => break,
            Lv::Table(t) => t,
            _ => continue,
        };
        if let Lv::String(name) = it.get::<Lv>("text")? {
            if let Some(did) = design_by_name(x, &name.to_string_lossy(), ctx)? {
                out.push(Pick::one(did, 1.0));
            }
            continue;
        }
        let value: Lv = it.get("value")?;
        let key: Lv = it.get("key")?;
        match &value {
            Lv::Table(v) if v.get::<Lv>("text")?.is_nil() && !truthy(&key) => {
                let q = x.sx.block(v)?;
                let get = |name: &str| q.stmts.iter().rev().find(|s| &*s.lk == name).map(|s| &**s);
                if let Some(did) = design_of(x, get("design"), ctx)? {
                    let weight = x.value_or(get("weight"), ctx, 1.0)?;
                    let min = x.value_or(get("min"), ctx, 0.0)?;
                    let max = match get("max") {
                        Some(m) => Some(x.value(m, ctx)?),
                        None => None,
                    };
                    out.push(Pick { did, weight, min, max });
                }
            }
            _ => {
                if let (true, Lv::Table(key)) = (truthy(&it.get::<Lv>("op")?), &key) {
                    let name: String = key.get("text")?;
                    if let Some(did) = design_by_name(x, &name, ctx)? {
                        out.push(Pick::one(did, 1.0));
                    }
                }
            }
        }
    }
    Ok(Some(out))
}

/// the AI's fraction of a design's size (ship_sizes' `ai_ship_data.fraction.base`, 1 without)
fn fraction_of(x: &Fx, did: f64) -> R<f64> {
    let size = x.design_size(did, 0.0);
    let Some(def) = x.size_def(size.as_deref())? else { return Ok(1.0) };
    let Lv::Table(ai) = x.def_field(&def, "ai_ship_data")? else { return Ok(1.0) };
    let fraction = x.def_field(&ai, "fraction")?;
    let base = match &fraction {
        Lv::Table(f) => tonumber(&x.def_field(f, "base")?),
        _ => None,
    };
    Ok(base.or_else(|| tonumber(&fraction)).unwrap_or(1.0))
}

/// ships chosen deterministically: each next ship the design furthest under its share of the
/// naval size so far, until `size` (naval cap) is reached (or passed, with can_overflow)
fn balanced(x: &Fx, picks: &[Pick], size: f64, overflow: bool) -> R<Vec<f64>> {
    let mut out = Vec::new();
    let mut used = 0.0;
    let mut count = vec![0.0; picks.len()];
    let mut total = 0.0;
    for p in picks {
        total += p.weight;
    }
    if total <= 0.0 || picks.is_empty() {
        return Ok(out);
    }
    for _ in 0..1000 {
        if used >= size {
            break;
        }
        let mut best: Option<(usize, f64)> = None;
        for (i, p) in picks.iter().enumerate() {
            let want = p.weight / total * (out.len() + 1) as f64;
            let d = want - count[i];
            if best.is_none_or(|(_, bd)| d > bd) {
                best = Some((i, d));
            }
        }
        let Some((best, _)) = best else { break };
        let m = size_mult(x, picks[best].did)?;
        if used + m > size && !overflow {
            break;
        }
        out.push(picks[best].did);
        count[best] += 1.0;
        used += m;
    }
    Ok(out)
}

fn defaults(x: &Fx, country: f64) -> R<Vec<Pick>> {
    let mut out = Vec::new();
    for did in military_designs(x, country)? {
        out.push(Pick::one(did, fraction_of(x, did)?));
    }
    Ok(out)
}

/// `not p.can_overflow or yes(p.can_overflow)`
fn can_overflow(e: &Stmt) -> bool {
    param(&e.value, "can_overflow").is_none_or(yes)
}

/// create_balanced_fleet = { name size can_overflow ship_designs effect } (a country)
fn create_balanced_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let size = x.value_or(param(&e.value, "size"), ctx, 0.0)?;
    // (without `ship_designs` the Lua set each weight to the design's fraction once more: the
    // defaults have it already)
    let picks = match listed_designs(&x, e, ctx)? {
        Some(picks) => picks,
        None => defaults(&x, c)?,
    };
    let designs = balanced(&x, &picks, size, can_overflow(e))?;
    make_fleet(&x, ctx, None, text_of(param(&e.value, "name")), &designs, param(&e.value, "effect"))
}

/// A draw for a weighted pick: the scope's, else the world's.
fn draw(x: &Fx, ctx: &Ctx) -> R<f64> {
    if let Lv::Function(f) = x.sx.m.raw_get::<Lv>("scope_draw")? {
        let d: Lv = f.call(x.sx.twin(ctx)?)?;
        if let Some(d) = lua_id(&d) {
            return Ok(d);
        }
    }
    let rust: Table = x.sx.lua()?.globals().get("RUST")?;
    rust.get::<Function>("rand")?.call(())
}

/// create_random_fleet = { name size can_overflow ship_designs = { NAME | { design weight min
/// max } } effect } (a country): each entry's min first, then picks weighted at random (one scope
/// draw each) within the max, until size
fn create_random_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let size = x.value_or(param(&e.value, "size"), ctx, 0.0)?;
    let picks = match listed_designs(&x, e, ctx)? {
        Some(picks) => picks,
        None => defaults(&x, c)?,
    };
    let overflow = can_overflow(e);
    let mut out = Vec::new();
    let mut used = 0.0;
    let mut count = vec![0.0; picks.len()];
    for (i, p) in picks.iter().enumerate() {
        let mut k = 1.0;
        while k <= p.min.floor() {
            out.push(p.did);
            count[i] += 1.0;
            used += size_mult(&x, p.did)?;
            k += 1.0;
        }
    }
    for _ in 0..1000 {
        if used >= size {
            break;
        }
        let mut total = 0.0;
        let mut live = Vec::new();
        for (i, p) in picks.iter().enumerate() {
            if p.max.is_none_or(|max| count[i] < max) {
                live.push(i);
                total += p.weight;
            }
        }
        if total <= 0.0 {
            break;
        }
        let mut r = lua_mod(draw(&x, ctx)?, 1000000.0) / 1000000.0 * total;
        let Some(&last) = live.last() else { break };
        let mut pick = last;
        for &i in &live {
            if r < picks[i].weight {
                pick = i;
                break;
            }
            r -= picks[i].weight;
        }
        let m = size_mult(&x, picks[pick].did)?;
        if used + m > size && !overflow {
            break;
        }
        out.push(picks[pick].did);
        count[pick] += 1.0;
        used += m;
    }
    make_fleet(&x, ctx, None, text_of(param(&e.value, "name")), &out, param(&e.value, "effect"))
}

/// `navy.naval_capacity(country) or 0` (engine.ai.navy, if it is there)
fn naval_capacity(x: &Fx, country: f64) -> R<f64> {
    let Ok(navy) = x.module("engine.ai.navy") else { return Ok(0.0) };
    match navy.get::<Lv>("naval_capacity")? {
        Lv::Function(f) => Ok(tonumber(&f.call::<Lv>(country)?).unwrap_or(0.0)),
        _ => Ok(0.0),
    }
}

/// create_fleet_from_naval_cap = <fraction> | { fraction can_overflow ship_owner_type } (a
/// country): a fleet of its military designs, balanced, of that fraction of its naval capacity,
/// owned by it
fn create_fleet_from_naval_cap(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(()) };
    sx.sync()?;
    let (fraction, overflow) = if e.value.text().is_some() {
        (x.value(e, ctx)?, true)
    } else {
        (x.value_or(param(&e.value, "fraction"), ctx, 0.0)?, can_overflow(e))
    };
    let cap = naval_capacity(&x, c)?;
    let designs = balanced(&x, &defaults(&x, c)?, cap * fraction, overflow)?;
    make_fleet(&x, ctx, Some(c), None, &designs, None)
}

/// create_military_fleet = { owner scaled_size effect } (any scope): a fleet of the owner's
/// military designs, balanced, scaled_size x its naval capacity's tenth [I], owned by it
fn create_military_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text().is_some() {
        return Ok(());
    }
    let x = Fx::synced(sx)?;
    let Some(owner) = x.target_of(param(&e.value, "owner"), ctx)?.filter(|o| x.is(o, "country")) else { return Ok(()) };
    let owner = x.id(&owner);
    let scale = x.value_or(param(&e.value, "scaled_size"), ctx, 1.0)?;
    let cap = naval_capacity(&x, owner)?;
    let designs = balanced(&x, &defaults(&x, owner)?, lua_max(1.0, cap * 0.1 * scale), true)?;
    make_fleet(&x, ctx, Some(owner), None, &designs, param(&e.value, "effect"))
}

/// The global designs' `upgrades_to`, read once: a name -> the design that upgrades to it.
fn global_upgrades(x: &Fx) -> R<Rc<HashMap<String, String>>> {
    if let Some(m) = x.cache(|c| c.upgrades_from.clone())? {
        return Ok(m);
    }
    let mut map = HashMap::new();
    let fs: Lv = match x.module("simscript.db") {
        Ok(db) => db.get("fs")?,
        Err(_) => Lv::Nil,
    };
    let source = x.module("stellar.script.source")?;
    if truthy(&fs) {
        let files: Table = source.get::<Function>("files")?.call((fs.clone(), "common/global_ship_designs", "txt"))?;
        let parse: Function = source.get("parse")?;
        for i in 1.. {
            let file: Lv = files.get(i)?;
            if file.is_nil() {
                break;
            }
            let Lv::Table(tree) = parse.call::<Lv>((fs.clone(), file))? else { continue };
            for j in 1.. {
                let stmt: Lv = tree.get(j)?;
                let stmt = match stmt {
                    Lv::Nil => break,
                    Lv::Table(t) => t,
                    _ => continue,
                };
                let (Lv::Table(key), true) = (stmt.get::<Lv>("key")?, truthy(&stmt.get::<Lv>("op")?)) else { continue };
                if !matches!(key.get::<Lv>("text")?, Lv::String(s) if s.as_bytes() == b"ship_design") {
                    continue;
                }
                let Lv::Table(design) = stmt.get::<Lv>("value")? else { continue };
                if !design.get::<Lv>("text")?.is_nil() {
                    continue;
                }
                let text = |key: &str| -> R<Option<String>> {
                    Ok(match x.def_field(&design, key)? {
                        Lv::String(s) => Some(unq(&s.to_string_lossy())),
                        v => tonumber(&v).map(lua_tostring),
                    })
                };
                if let (Some(name), Some(up)) = (text("name")?, text("upgrades_to")?) {
                    map.entry(up).or_insert(name);
                }
            }
        }
    }
    let map = Rc::new(map);
    x.cache(|c| c.upgrades_from = Some(map.clone()))?;
    Ok(map)
}

/// the design one size smaller than a ship's (CCreateSmallerSizeCreatureInFleetEffect::
/// ExecuteActual 0x37fbb90 / GetSmallerSizeDesign 0x37fbf00 [V the calls]): a check of the ship
/// first (a design virtual, read here as its size being space fauna [I]), then among the fleet
/// owner's designs (CCountry::GetShipDesigns, no global fallback) the one whose upgrade
/// (CShipDesign::CalcUpgradesToDesigns, by name: CPersistentName ==) is the ship's design (the
/// global definition's `upgrades_to = "<name>"`: NAME_Voidworms_Nymph upgrades_to
/// NAME_Voidworms_Juvenile) [I]; then `count` new ships of it, the ship's rarity kept. The
/// headless game made no ship in three tests: a player's stage-3 mauler, a player's Juvenile
/// voidworm, and the same with the Nymph design added to the player's designs. The last one
/// this reading would fill, so a condition is still unknown (docs/script_fleet.md)
fn smaller_design(x: &Fx, sid: f64) -> R<Option<f64>> {
    let sdi = x.ship(sid).and_then(|s| x.field_block(s, "ship_design_implementation"));
    let Some(sdi) = sdi else { return Ok(None) };
    let Some(did) = x.field_ref(sdi, "design") else { return Ok(None) };
    let owner = match x.ship_fleet(sid) {
        Some(fid) => x.fleet_owner(fid)?,
        None => None,
    };
    let (Some(name), Some(owner)) = (x.design_name(did), owner) else { return Ok(None) };
    let size = x.design_size(did, x.field_num(sdi, "growth_stage").unwrap_or(0.0));
    let fauna = match &size {
        Some(s) => x.size_flag(s, "is_space_fauna_ship")?,
        None => false,
    };
    if !fauna {
        return Ok(None);
    }
    let small = global_upgrades(x)?.get(&name).cloned();
    Ok(x.owned_designs(owner).into_iter().find(|&other| {
        let Some(d) = x.design(other).filter(|_| other != did) else { return false };
        x.field_unq(d, "upgrades_to").as_ref() == Some(&name) || (small.is_some() && x.design_name(other) == small)
    }))
}

/// create_smaller_size_creature_in_fleet = <count> | { count effect } (a ship): `count` ships of
/// the smaller design in its fleet, each running the effect (this = the new ship)
fn create_smaller_size_creature_in_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(sid) = x.this_of(ctx, "ship")? else { return Ok(()) };
    sx.sync()?;
    let (n, effect) = if e.value.text().is_some() {
        (x.value(e, ctx)?, None)
    } else {
        (x.value_or(param(&e.value, "count"), ctx, 1.0)?, param(&e.value, "effect"))
    };
    let did = smaller_design(&x, sid)?;
    let fid = x.ship_fleet(sid);
    let (Some(did), Some(fid)) = (did, fid) else { return Ok(()) };
    let mut k = 1.0;
    while k <= n.floor() {
        k += 1.0;
        let h = push_ship(&x, ctx, fid, did)?;
        sx.sync()?;
        if let (Some(new), Some(block)) = (made(&x, &h)?, effect.and_then(|s| s.value.block())) {
            let c2 = sx.push(ctx, Some(x.scope("ship", new)?));
            sx.eval_effect(block, &c2, &[])?;
        }
    }
    Ok(())
}

/// reanimate_space_fauna = { fleet } (a ship, a debris): the fauna ship (the debris' ships)
/// brought back as ships of the reanimated size in the fleet [I: a copy of the design in the
/// given fleet, full hit points]
fn reanimate_space_fauna(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let sc = x.this(ctx)?;
    if sc.is_none() || e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let Some(t) = x.target_of(param(&e.value, "fleet"), ctx)?.filter(|t| x.is(t, "fleet")) else { return Ok(()) };
    let design = if x.is(&sc, "ship") {
        x.ship(x.id(&sc)).and_then(|s| x.path_ref(s, &["ship_design_implementation", "design"]))
    } else {
        None
    };
    if let Some(did) = design {
        push_ship(&x, ctx, x.id(&t), did)?;
    }
    sx.sync()
}

/// transfer_galactic_defense_force_fleets = <country> (a country): its GDF fleets (owned fleets
/// of galactic_community designs) given to the target
fn transfer_galactic_defense_force_fleets(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(c) = x.this_of(ctx, "country")? else { return Ok(()) };
    let Some(t) = x.target_of(Some(e), ctx)?.filter(|t| x.is(t, "country")) else { return Ok(()) };
    sx.sync()?;
    let to = x.id(&t);
    for fid in lua_ids(x.rt("owned_fleets", c)?)? {
        if x.fleet(fid).is_some_and(|f| x.field_unq(f, "ship_owner_type").as_deref() == Some("galactic_community")) {
            push_owner(&x, fid, to)?;
        }
    }
    sx.sync()
}

/// delete_dimensional_fleet = <fleet> | { target } (any scope): the dimensional fleet removed [I]
fn delete_dimensional_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let target = if e.value.text().is_some() { Some(e) } else { param(&e.value, "target") };
    let Some(t) = x.target_of(target, ctx)?.filter(|t| x.is(t, "fleet")) else { return Ok(()) };
    sx.sync()?;
    let fid = x.id(&t);
    if x.fleet(fid).is_some() {
        x.call::<()>("engine.fleets.destroy", "fleet", fid)?;
    }
    Ok(())
}

// -----------------------------------------------------------------------------------------
// armies

/// the species of `species = <target> | random`: the target's, else the owner's founder
fn army_species(x: &Fx, s: Option<&Stmt>, ctx: &Ctx, owner: Option<f64>) -> R<Option<f64>> {
    let founder = |country: f64| x.object("country", country).and_then(|c| x.field_ref(c, "founder_species_ref"));
    if let Some(t) = x.target_of(s, ctx)? {
        if x.is(&t, "species") {
            return Ok(Some(x.id(&t)));
        }
        if x.is(&t, "country") {
            return Ok(founder(x.id(&t)));
        }
        let kind = x.kind(&t);
        let store = if &*kind == "pop_group" { "pop_groups" } else { &kind };
        return Ok(x.object(store, x.id(&t)).and_then(|o| x.species_in(o)));
    }
    Ok(owner.and_then(founder))
}

/// create_army = { name owner species type } (a planet or ship colony): an army on its colony
fn create_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text().is_some() {
        return Ok(());
    }
    let x = Fx::synced(sx)?;
    let Some(colony) = x.this_colony(ctx)? else { return Ok(()) };
    let owner = x.target_of(param(&e.value, "owner"), ctx)?.filter(|o| x.is(o, "country")).map(|o| x.id(&o));
    let h = created(&x, ctx, "army")?;
    let t = effect_table(&x, "create_army")?;
    t.raw_set("colony", colony)?;
    t.raw_set("owner", owner)?;
    t.raw_set("species", army_species(&x, param(&e.value, "species"), ctx, owner)?)?;
    t.raw_set("army_type", text_of(param(&e.value, "type")))?;
    t.raw_set("name", text_of(param(&e.value, "name")))?;
    t.raw_set("handle", h)?;
    push(&x, t)?;
    sx.sync()
}

/// create_army_transport = { ship_name graphical_culture army_name army_type species } (a
/// fleet): a transport ship in the fleet carrying a new army
fn create_army_transport(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(fid) = x.this_of(ctx, "fleet")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let owner = x.fleet_owner(fid)?;
    let find = designs_fn(&x, "find_random")?;
    let design = match (owner, find) {
        (Some(owner), Some(find)) => lua_id(&find.call::<Lv>((owner, "transport"))?),
        _ => None,
    };
    let hs = created(&x, ctx, "ship")?;
    let t = effect_table(&x, "create_ship")?;
    let name = match text_of(param(&e.value, "ship_name")) {
        Some(n) => Lv::Table(name_table(&x, &n)?),
        None => Lv::String(sx.lua()?.create_string("random")?),
    };
    t.raw_set("fleet", fid)?;
    t.raw_set("design", design)?;
    if design.is_none() {
        t.raw_set("size", "transport")?;
    }
    t.raw_set("handle", hs.clone())?;
    t.raw_set("name", name)?;
    push(&x, t)?;
    sx.sync()?;
    let Some(sid) = made(&x, &hs)? else { return Ok(()) };
    let h = created(&x, ctx, "army")?;
    let t = effect_table(&x, "create_army")?;
    t.raw_set("ship", sid)?;
    t.raw_set("owner", owner)?;
    t.raw_set("species", army_species(&x, param(&e.value, "species"), ctx, owner)?)?;
    t.raw_set("army_type", text_of(param(&e.value, "army_type")))?;
    t.raw_set("name", text_of(param(&e.value, "army_name")))?;
    t.raw_set("handle", h)?;
    push(&x, t)?;
    sx.sync()
}

/// modify_army = { name owner species type } (an army): its fields changed (the owner's army
/// lists moved)
fn modify_army(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Fx::new(sx)?;
    let Some(aid) = x.this_of(ctx, "army")? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    sx.sync()?;
    let Some(a) = x.army(aid) else { return Ok(()) };
    if let Some(n) = text_of(param(&e.value, "name")) {
        x.replace_block(a, "name", &[entry("key", quoted(n))])?;
    }
    if let Some(ty) = text_of(param(&e.value, "type")) {
        x.set_quoted(a, "type", &ty)?;
    }
    if let Some(owner) = x.target_of(param(&e.value, "owner"), ctx)?.filter(|o| x.is(o, "country")) {
        let owner = x.id(&owner);
        let old = x.field_ref(a, "owner");
        if old != Some(owner) {
            let from = old.and_then(|c| x.object("country", c)).and_then(|c| x.field_block(c, "owned_armies"));
            if let Some(l) = from {
                x.w.remove_value(l, &lua_tostring(aid));
            }
            if let Some(c) = x.object("country", owner) {
                let l = match x.field_block(c, "owned_armies") {
                    Some(l) => l,
                    None => x.add_block(c, "owned_armies", &[])?,
                };
                x.w.push_text(l, &lua_tostring(aid), false)?;
            }
            x.set_num(a, "owner", owner)?;
        }
    }
    if let Some(s) = param(&e.value, "species") {
        if let Some(species) = army_species(&x, Some(s), ctx, x.field_ref(a, "owner"))? {
            x.set_num(a, "species", species)?;
        }
    }
    Ok(())
}

/// (the Lua file required it at load: engine/fleets/script.lua registers the engine effects)
fn load_fleet_script(sx: &Sx) -> R<()> {
    sx.module("engine.fleets.script").map(|_| ())
}

pub(super) fn register(b: &mut Builder) {
    b.setup(load_fleet_script);
    b.effect("create_ship_design", create_ship_design);
    b.effect("add_ship_design", add_ship_design);
    b.effect("remove_ship_design", remove_ship_design);
    b.effect("add_global_ship_design", add_global_ship_design);
    b.effect("remove_global_ship_design", remove_global_ship_design);
    b.effect("set_ship_design", set_ship_design);
    b.effect("set_auto_upgrade_components", set_auto_upgrade_components);
    b.effect("create_balanced_fleet", create_balanced_fleet);
    b.effect("create_random_fleet", create_random_fleet);
    b.effect("create_fleet_from_naval_cap", create_fleet_from_naval_cap);
    b.effect("create_military_fleet", create_military_fleet);
    b.effect("create_smaller_size_creature_in_fleet", create_smaller_size_creature_in_fleet);
    b.effect("reanimate_space_fauna", reanimate_space_fauna);
    b.effect("transfer_galactic_defense_force_fleets", transfer_galactic_defense_force_fleets);
    b.effect("delete_dimensional_fleet", delete_dimensional_fleet);
    b.effect("create_army", create_army);
    b.effect("create_army_transport", create_army_transport);
    b.effect("modify_army", modify_army);
}

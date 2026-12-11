//! `engine.script.objects_galaxy` in Rust: the galaxy's objects made or changed by script
//! (prevent_anomaly, create_ambient_object and its set_location, set_planet_entity, set_deposit,
//! add_anomaly, spawn_megastructure, spawn_natural_wormhole, link_wormholes), from the 4.5.2 Linux
//! build (docs/script_objects.md "Galaxy objects"). The draws of an ambient object's place and of
//! a random position are the executing scope's (the script side draws them and passes the
//! values); the game's generator's are made here.

use std::rc::Rc;

use mlua::{Lua, MultiValue, Table, Value};

use super::lw::{Lw, C, R, V};
use super::objects::{idn, need_num, rf, sub, tv, Ob, NO_ID};
use super::scope_random::lua_mod;

const FP: f64 = 100000.0;

/// `world.number_text(math.floor(v * FP + (v >= 0 and 0.5 or -0.5)) / FP)`
fn num(c: &C, v: f64) -> R<V> {
    let r = (v * FP + if v >= 0.0 { 0.5 } else { -0.5 }).floor() / FP;
    Ok(V::Str(Rc::from(c.number_text(r)?.as_str())))
}

fn coord_block(c: &C, x: f64, y: f64, origin: &V) -> R<V> {
    let b = c.new_block()?;
    c.append(&b, "x", &num(c, x)?)?;
    c.append(&b, "y", &num(c, y)?)?;
    c.append(&b, "origin", &if origin.truthy() { origin.clone() } else { V::Num(NO_ID) })?;
    Ok(b)
}

/// `coord_of(kind, id)` -> x, y, the origin's id (None: no coordinate)
pub fn coord_of(c: &C, kind: &str, id: &V) -> R<Option<(f64, f64, Option<f64>)>> {
    let o = c.obj_of(kind, idn(id))?;
    let co = if o.truthy() { c.field(&o, "coordinate")? } else { V::Nil };
    if !co.is_block() {
        return Ok(None);
    }
    Ok(Some((
        c.field(&co, "x")?.num().unwrap_or(0.0),
        c.field(&co, "y")?.num().unwrap_or(0.0),
        rf(&c.field(&co, "origin")?),
    )))
}

fn kind_text(v: &V) -> String {
    match v {
        V::Str(s) => s.to_string(),
        _ => "\u{0}".to_string(),
    }
}

/// `if world.field(p, key) ~= nil then world.set(p, key, v) else world.append(p, key, v[, q]) end`
fn set_or_append(c: &C, o: &V, key: &str, v: &V, quoted: bool) -> R<()> {
    if !c.field(o, key)?.is_nil() {
        c.set(o, key, v)
    } else if quoted {
        c.append_q(o, key, v, true).map(|_| ())
    } else {
        c.append(o, key, v).map(|_| ())
    }
}

/// the ambient object's system list (CGalacticObject::AddAmbientObject: at the end)
fn attach_to_system(ob: &Ob, c: &C, aid: f64, sys: &V, old: Option<f64>) -> R<()> {
    if let Some(old) = old {
        if !sys.lua_eq(&V::Num(old)) {
            let g = c.obj("galactic_object", old)?;
            let l = if g.truthy() { c.field(&g, "ambient_object")? } else { V::Nil };
            if l.is_block() {
                c.remove_value(&l, &V::Num(aid))?;
            }
        }
    }
    let g = if sys.truthy() { c.obj_of("galactic_object", idn(sys))? } else { V::Nil };
    if g.truthy() {
        let l = ob.list_of(c, &g, "ambient_object")?;
        for x in c.list(&l)? {
            if crate::world::lua_tonumber(x.as_bytes()) == Some(aid) {
                return Ok(());
            }
        }
        c.append_value(&l, &V::Num(aid))?;
    }
    Ok(())
}

fn new_bypass(ob: &Ob, c: &C, btype: &V, owner_type: f64, owner_id: f64, active: bool) -> R<f64> {
    let b = c.new_block()?;
    c.append_q(&b, "type", btype, true)?;
    c.append(&b, "active", &V::s(if active { "yes" } else { "no" }))?;
    c.append(&b, "connections", &c.new_block()?)?;
    let o = c.new_block()?;
    c.append(&o, "type", &V::Num(owner_type))?;
    c.append(&o, "id", &V::Num(owner_id))?;
    c.append(&b, "owner", &o)?;
    c.append(&b, "lock_country", &V::Num(NO_ID))?;
    c.append(&b, "lock_remaining_days", &V::Num(-1.0))?;
    c.append(&b, "is_manual_lock", &V::s("no"))?;
    ob.create(c, "bypasses", &b)
}

/// the bypasses of a type connected to each other (the gateways' network: connections = the
/// others of that type) [I]
fn connect_all(ob: &Ob, c: &C, btype: &V) -> R<()> {
    let mut ids = Vec::new();
    for bid in c.all("bypasses")? {
        let b = c.obj("bypasses", bid)?;
        if c.field(&b, "type")?.unq().lua_eq(btype) {
            ids.push(bid);
        }
    }
    for &a in &ids {
        let b = c.obj("bypasses", a)?;
        let cl = ob.list_of(c, &b, "connections")?;
        c.wcall("replace", (c.lv(&cl)?, c.lua.create_table()?))?;
        for &o in &ids {
            if o != a {
                c.append_value(&cl, &V::Num(o))?;
            }
        }
    }
    Ok(())
}

/// a bypass of a scope: itself, or a system's first wormhole's
fn bypass_of(c: &C, kind: &V, id: &V) -> R<V> {
    if kind.eq_str("bypass") {
        return Ok(id.clone());
    }
    if kind.eq_str("system") {
        let g = c.obj_of("galactic_object", idn(id))?;
        let l = if g.truthy() { c.field(&g, "natural_wormholes")? } else { V::Nil };
        let wid = c.list(&l)?.first().and_then(|x| crate::world::lua_tonumber(x.as_bytes()));
        let w = c.obj_of("natural_wormholes", wid)?;
        return Ok(if w.truthy() { c.field(&w, "bypass")?.num().map_or(V::Nil, V::Num) } else { V::Nil });
    }
    Ok(V::Nil)
}

/// The Lua module (`engine.script.objects_galaxy`): its appliers registered.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let ob = super::objects::of(lua, lw)?;
    let galaxy = lua.create_table()?;
    ob.m.set("galaxy", galaxy.clone())?;
    {
        let l = lw.clone();
        galaxy.set(
            "coord_of",
            lua.create_function(move |lua, (kind, id): (Value, Value)| {
                let c = l.cx(lua)?;
                let k = kind_text(&c.v(kind));
                Ok(match coord_of(&c, &k, &c.v(id))? {
                    Some((x, y, o)) => MultiValue::from_vec(vec![Value::Number(x), Value::Number(y), o.map_or(Value::Nil, Value::Number)]),
                    None => MultiValue::from_vec(vec![Value::Nil]),
                })
            })?,
        )?;
    }

    // prevent_anomaly = yes/no (0x3750da0): bit 3 of the planet's binary_flags (64 when the save
    // has none) [V]
    ob.register(lua, "prevent_anomaly", |ob, c, t| {
        let p = c.obj_of("planet", idn(&tv(c, &t, "id")?))?;
        if !p.truthy() {
            return ob.skipped("prevent_anomaly", "no planet");
        }
        let f = c.field(&p, "binary_flags")?.num().unwrap_or(64.0);
        let base = f - lua_mod((f / 8.0).floor(), 2.0) * 8.0;
        let v = tv(c, &t, "value")?.truthy();
        c.set(&p, "binary_flags", &V::Num(base + if v { 8.0 } else { 0.0 }))?;
        ob.applied("prevent_anomaly", Value::Nil)
    })?;

    // add_anomaly = { category = <key> target = <country> } (0x373d030): the planet's `anomaly` [V]
    ob.register(lua, "add_anomaly", |ob, c, t| {
        let p = c.obj_of("planet", idn(&tv(c, &t, "id")?))?;
        if !p.truthy() {
            return ob.skipped("add_anomaly", "no planet");
        }
        set_or_append(c, &p, "anomaly", &tv(c, &t, "category")?, true)?;
        ob.applied("add_anomaly", Value::Nil)
    })?;

    // set_planet_entity = { entity graphical_culture picture atmosphere_* } (0x377f830): the
    // planet's entity_name (a culture's asset name not ported: the name as given), picture
    // override [V]
    ob.register(lua, "set_planet_entity", |ob, c, t| {
        let p = c.obj_of("planet", idn(&tv(c, &t, "id")?))?;
        if !p.truthy() {
            return ob.skipped("set_planet_entity", "no planet");
        }
        let entity = tv(c, &t, "entity")?;
        if entity.truthy() {
            set_or_append(c, &p, "entity_name", &entity, true)?;
        }
        let picture = tv(c, &t, "picture")?;
        if picture.truthy() {
            set_or_append(c, &p, "picture", &picture, true)?;
        }
        ob.applied("set_planet_entity", Value::Nil)
    })?;

    // set_deposit = <key | random> (0x3755860): every deposit of the planet goes
    // (CColonyCarrier::ClearDeposits), then one of the type (CreateNewDeposit,
    // engine.script.creation's add_deposit); random draws once and picks through
    // CDepositTypesDatabase::Randomize (not ported: the deposits cleared only)
    ob.register(lua, "set_deposit", |ob, c, t| {
        let id: Value = t.get("id")?;
        let p = c.obj_of("planet", idn(&c.v(id.clone())))?;
        if !p.truthy() {
            return ob.skipped("set_deposit", "no planet");
        }
        let a = c.lua.create_table()?;
        a.set("kind", "planet")?;
        a.set("id", id.clone())?;
        ob.effect(c, "clear_deposits", a)?;
        let deposit: Value = t.get("deposit")?;
        if c.v(deposit.clone()).eq_str("random") {
            ob.draw(c)?;
            return ob.skipped("set_deposit", "random");
        }
        let a = c.lua.create_table()?;
        a.set("kind", "planet")?;
        a.set("id", id)?;
        a.set("deposit", deposit)?;
        ob.effect(c, "add_deposit", a)?;
        ob.applied("set_deposit", Value::Nil)
    })?;

    // create_ambient_object: t = { type, x, y, origin, offset = { x, y, z }, attach = { kind, id },
    // scale, entity_scale_to_size } -> id (CGameState::CreateNewAmbientObject 0x1b4b2c0; the save
    // form of the 2200.01.11 save's ambient objects) [V]
    ob.register(lua, "create_ambient_object", |ob, c, t| {
        let x = need_num(&tv(c, &t, "x")?, "x")?;
        let y = need_num(&tv(c, &t, "y")?, "y")?;
        let origin = tv(c, &t, "origin")?;
        let a = c.new_block()?;
        c.append(&a, "coordinate", &coord_block(c, x, y, &origin)?)?;
        c.append_q(&a, "data", &tv(c, &t, "data")?, true)?;
        let props = c.new_block()?;
        c.append(&props, "coordinate", &coord_block(c, x, y, &origin)?)?;
        let att = c.new_block()?;
        let attach = tv(c, &t, "attach")?;
        let at = sub(c, &attach, "type")?;
        c.append(&att, "type", &if at.truthy() { at } else { V::Num(10.0) })?;
        let ai = sub(c, &attach, "id")?;
        c.append(&att, "id", &if ai.truthy() { ai } else { V::Num(NO_ID) })?;
        c.append(&props, "attach", &att)?;
        let offset = tv(c, &t, "offset")?;
        let mut texts = Vec::new();
        for k in ["x", "y", "z"] {
            let v = sub(c, &offset, k)?;
            let v = if v.truthy() { need_num(&v, k)? } else { 0.0 };
            texts.push(num(c, v)?.text().unwrap_or("").to_string());
        }
        c.append(&props, "offset", &c.text_list(&texts)?)?;
        let scale = tv(c, &t, "scale")?;
        let scale = if scale.truthy() { need_num(&scale, "scale")? } else { 1.0 };
        c.append(&props, "scale", &num(c, scale)?)?;
        let face = c.new_block()?;
        c.append(&face, "type", &V::Num(10.0))?;
        c.append(&face, "id", &V::Num(NO_ID))?;
        c.append(&props, "entity_face_object", &face)?;
        if tv(c, &t, "entity_scale_to_size")?.truthy() {
            c.append(&props, "entity_scale_to_size", &V::s("yes"))?;
        }
        let appear = tv(c, &t, "appear_state")?;
        c.append_q(&props, "appear_state", &if appear.truthy() { appear } else { V::s("") }, true)?;
        c.append(&a, "properties", &props)?;
        let id = ob.create(c, "ambient_object", &a)?;
        attach_to_system(ob, c, id, &origin, None)?;
        ob.applied("create_ambient_object", Value::Number(id))
    })?;

    // set_location of an ambient object (CSetLocationEffect, scope type 0x400): the target's
    // place moved by distance at the angle (random: one draw of the game's generator,
    // (r % 100000) / 1e5 x 360 degrees); CAmbientObject::SetCoordinate (the system lists) [V]
    ob.register(lua, "set_ambient_location", |ob, c, t| {
        let tid = tv(c, &t, "id")?;
        let a = c.obj_of("ambient_object", idn(&tid))?;
        if !a.truthy() {
            return ob.skipped("set_location", "no ambient object");
        }
        let target = tv(c, &t, "target")?;
        let tk = kind_text(&sub(c, &target, "kind")?);
        let Some((x, y, sys)) = coord_of(c, &tk, &sub(c, &target, "id")?)? else {
            return ob.skipped("set_location", "no target place");
        };
        let angle = tv(c, &t, "angle")?;
        let mut deg = if angle.truthy() { need_num(&angle, "angle")? } else { 0.0 };
        if tv(c, &t, "random_angle")?.truthy() {
            deg = lua_mod(ob.draw(c)?, 100000.0) / 100000.0 * 360.0;
        }
        let r = deg * (std::f64::consts::PI / 180.0);
        let d = tv(c, &t, "distance")?;
        let d = if d.truthy() { need_num(&d, "distance")? } else { 0.0 };
        let (x, y) = (x + d * r.cos(), y + d * r.sin());
        let old = coord_of(c, "ambient_object", &tid)?.and_then(|o| o.2);
        // (ipairs over { a.coordinate, a.properties.coordinate }: it stops at the first nil)
        for blk in [c.field(&a, "coordinate")?, c.path(&a, &["properties", "coordinate"])?] {
            if blk.is_nil() {
                break;
            }
            if blk.is_block() {
                c.set(&blk, "x", &num(c, x)?)?;
                c.set(&blk, "y", &num(c, y)?)?;
                c.set(&blk, "origin", &V::Num(sys.unwrap_or(NO_ID)))?;
            }
        }
        let tid_n = need_num(&tid, "id")?;
        attach_to_system(ob, c, tid_n, &sys.map_or(V::Nil, V::Num), old)?;
        ob.applied("set_location", Value::Nil)
    })?;

    // spawn_megastructure: t = { type, x, y, origin, owner, planet, name }
    // (CGameState::CreateNewMegaStructure 0x1b48340, CMegaStructure::Initialize 0x2a35bc0: the
    // system's list, the planet's `megastructure`, a bypass for a type with one), then
    // OnBuildComplete's five draws and the init_effect's draw (the script side runs it) [V]
    ob.register(lua, "spawn_megastructure", |ob, c, t| {
        let mtype = tv(c, &t, "mtype")?;
        let md = match &mtype {
            V::Str(s) => c.def_block("common/megastructures", s)?,
            _ => V::Nil,
        };
        let has_def = match &mtype {
            V::Str(s) => c.def("common/megastructures", s)?.is_some(),
            _ => false,
        };
        if !has_def {
            return ob.skipped("spawn_megastructure", "unknown type");
        }
        let origin = tv(c, &t, "origin")?;
        let m = c.new_block()?;
        c.append_q(&m, "type", &mtype, true)?;
        c.append(&m, "coordinate", &coord_block(c, need_num(&tv(c, &t, "x")?, "x")?, need_num(&tv(c, &t, "y")?, "y")?, &origin)?)?;
        let owner = tv(c, &t, "owner")?;
        if owner.truthy() {
            c.append(&m, "owner", &owner)?;
        }
        let planet = tv(c, &t, "planet")?;
        c.append(&m, "planet", &if planet.truthy() { planet.clone() } else { V::Num(NO_ID) })?;
        c.append(&m, "orbitals", &c.new_block()?)?;
        c.append(&m, "build_queue", &V::Num(NO_ID))?;
        c.append(&m, "dismantle_progress", &V::Num(0.0))?;
        c.append_q(&m, "dismantle_finish_date", &V::s("0.01.01"), true)?;
        let id = ob.create(c, "megastructures", &m)?;
        let mb = c.obj("megastructures", id)?;
        let btype = c.dfield(&md, "bypass_type")?.unq();
        if btype.truthy() {
            let bid = new_bypass(ob, c, &btype, 6.0, id, false)?;
            c.insert(&mb, 5, "bypass", &V::Num(bid))?;
            let g = c.obj_of("galactic_object", idn(&origin))?;
            if g.truthy() {
                let l = ob.list_of(c, &g, "bypasses")?;
                c.append_value(&l, &V::Num(bid))?;
            }
            connect_all(ob, c, &btype)?;
        }
        let g = c.obj_of("galactic_object", idn(&origin))?;
        if g.truthy() {
            let l = ob.list_of(c, &g, "megastructures")?;
            c.append_value(&l, &V::Num(id))?;
        }
        if planet.truthy() {
            let p = c.obj_of("planet", idn(&planet))?;
            if p.truthy() {
                set_or_append(c, &p, "megastructure", &V::Num(id), false)?;
            }
        }
        for _ in 0..5 {
            ob.draw(c)?;
        }
        ob.applied("spawn_megastructure", Value::Number(id))
    })?;

    // spawn_natural_wormhole: t = { type, x, y, origin, entity } (CGameState::CreateNewWormhole
    // 0x1b484b0: the system's list, its bypass (owner type 7)) [V]
    ob.register(lua, "spawn_natural_wormhole", |ob, c, t| {
        let origin = tv(c, &t, "origin")?;
        let w = c.new_block()?;
        c.append(&w, "coordinate", &coord_block(c, need_num(&tv(c, &t, "x")?, "x")?, need_num(&tv(c, &t, "y")?, "y")?, &origin)?)?;
        let id = ob.create(c, "natural_wormholes", &w)?;
        let wb = c.obj("natural_wormholes", id)?;
        let bt = tv(c, &t, "btype")?;
        let bid = new_bypass(ob, c, &if bt.truthy() { bt } else { V::s("wormhole") }, 7.0, id, true)?;
        c.append(&wb, "bypass", &V::Num(bid))?;
        let entity = tv(c, &t, "entity")?;
        c.append_q(&wb, "graphics_entity_name", &if entity.truthy() { entity } else { V::s("") }, true)?;
        let g = c.obj_of("galactic_object", idn(&origin))?;
        if g.truthy() {
            let l = ob.list_of(c, &g, "natural_wormholes")?;
            c.append_value(&l, &V::Num(id))?;
            let l = ob.list_of(c, &g, "bypasses")?;
            c.append_value(&l, &V::Num(bid))?;
        }
        ob.applied("spawn_natural_wormhole", Value::Number(bid))
    })?;

    // link_wormholes: two systems' first wormholes' bypasses (or two bypasses) linked both ways
    // (CGameState::LinkWormholes 0x1b3f350: linked_to, and the connections) [V]
    ob.register(lua, "link_wormholes", |ob, c, t| {
        let target = tv(c, &t, "target")?;
        let a = bypass_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let b = bypass_of(c, &sub(c, &target, "kind")?, &sub(c, &target, "id")?)?;
        let ab = if a.truthy() { c.obj_of("bypasses", idn(&a))? } else { V::Nil };
        let bb = if b.truthy() { c.obj_of("bypasses", idn(&b))? } else { V::Nil };
        if !ab.truthy() || !bb.truthy() {
            return ob.skipped("link_wormholes", "no wormhole");
        }
        for (blk, other) in [(ab, b), (bb, a)] {
            if !c.field(&blk, "linked_to")?.is_nil() {
                c.set(&blk, "linked_to", &other)?;
            } else {
                c.insert(&blk, 3, "linked_to", &other)?;
            }
            let cl = ob.list_of(c, &blk, "connections")?;
            c.wcall("replace", (c.lv(&cl)?, c.lua.create_table()?))?;
            c.append_value(&cl, &other)?;
            let mut acl = c.field(&blk, "active_connections")?;
            if !acl.is_block() {
                acl = c.child(&blk, "active_connections")?;
            }
            c.wcall("replace", (c.lv(&acl)?, c.lua.create_table()?))?;
            c.append_value(&acl, &other)?;
        }
        ob.applied("link_wormholes", Value::Nil)
    })?;

    Ok(galaxy)
}

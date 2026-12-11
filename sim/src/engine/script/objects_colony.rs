//! `engine.script.objects_colony` in Rust: a colony's districts, zones, buildings, pop groups and
//! blockers made by script (add_district, remove_district, add_zone, add_building,
//! remove_building, create_pop_group, clear_blockers, add_blocker, change_planet_size), in the
//! save's form:
//!
//!   districts = { <id> = { zones = { <zone id | 4294967295> ... } type level } }
//!   zones     = { <id> = { type buildings = { <building id> ... } } }
//!   buildings = { <id> = { type position } }
//!   colony    = { ... pop_groups = { } districts = { } buildings_cache = { } ... }
//!
//! From the 4.5.2 Linux build (docs/script_objects.md "Colonies"; Linux addresses). A colony is
//! reached from its scope as NScriptUtil::AccessOrCreateColonyFromScope does: a planet's colony, a
//! colony itself, a ship's. None of these effects fires an on_action; remove_district and
//! clear_blockers draw from the game's generator (one per level, one per blocker).
//!
//! engine.zones (4.6's zone slot objects), engine.pops and the world's `district_zones` are called
//! through their Lua fields, at call time.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, unq, Lw, C, R, V};
use super::objects::{eval_of, idn, names, rf, scope, truthy, tv, Ob, NO_ID};

/// `world.<name>(...)` with the Lua values as they are
fn wraw(c: &C, name: &str, args: impl mlua::IntoLuaMulti) -> R<MultiValue> {
    c.w.get::<Function>(name)?.call(args)
}

fn first(m: MultiValue) -> Value {
    m.into_iter().next().unwrap_or(Value::Nil)
}

/// `math.floor(tonumber(v) or 0)`
fn int(v: &V) -> f64 {
    v.num().unwrap_or(0.0).floor()
}

fn optv(v: Option<f64>) -> Value {
    v.map_or(Value::Nil, Value::Number)
}

/// A zone of a district in slot order: (its slot index, the zone's id, its block)
struct Dz {
    zid: f64,
    zb: V,
}

struct Col {
    ob: Rc<Ob>,
    /// engine.zones
    zones: Table,
    /// building type -> the type it upgrades from (`line_of`'s table, made once)
    upgraded_from: RefCell<Option<HashMap<String, String>>>,
}

impl Col {
    fn def(&self, c: &C, folder: &str, key: &V) -> R<V> {
        self.ob.def(c, folder, key)
    }

    fn def_s(&self, c: &C, folder: &str, key: &str) -> R<V> {
        c.def_block(folder, key)
    }

    /// the colony of a scope
    fn colony_of(&self, c: &C, kind: &V, id: &V) -> R<Option<f64>> {
        if kind.eq_str("planet") {
            return Ok(match idn(id) {
                Some(n) => c.index("planet_colony", n)?.num(),
                None => None,
            });
        }
        if kind.eq_str("colony") {
            return Ok(if c.obj_of("colony", idn(id))?.truthy() { idn(id) } else { None });
        }
        if kind.eq_str("ship") {
            let s = c.obj_of("ships", idn(id))?;
            return Ok(rf(&c.field(&s, "colony")?));
        }
        Ok(None)
    }

    /// the carrier planet of a scope (a planet itself, a colony's)
    fn planet_of(&self, c: &C, kind: &V, id: &V) -> R<Option<f64>> {
        if kind.eq_str("planet") {
            return Ok(idn(id));
        }
        match self.colony_of(c, kind, id)? {
            Some(cid) => self.colony_planet(c, Some(cid)),
            None => Ok(None),
        }
    }

    fn colony_planet(&self, c: &C, cid: Option<f64>) -> R<Option<f64>> {
        Ok(match cid {
            Some(cid) => c.index("colony_planet", cid)?.num(),
            None => None,
        })
    }

    /// a definition's trigger block evaluated in a planet's scope (true without one; an error
    /// counts as true [I])
    fn holds(&self, c: &C, block: &V, key: &str, pid: Option<f64>) -> R<bool> {
        let t = if block.truthy() { c.dfield(block, key)? } else { V::Nil };
        let Some(pid) = pid else { return Ok(true) };
        if !t.is_block() {
            return Ok(true);
        }
        let Some(eval) = eval_of(c)? else { return Ok(true) };
        let ctx: Value = eval.get::<Function>("new_ctx")?.call(scope(&eval, "planet", pid)?)?;
        let trigger: Value = eval.get("trigger")?;
        let Value::Function(trigger) = trigger else { return Ok(true) };
        Ok(match trigger.call::<Value>((c.lv(&t)?, ctx)) {
            Ok(r) => truthy(&r),
            Err(_) => true,
        })
    }

    /// an effect block of a definition run with this = the planet, in a scope made from a draw
    fn run_effect(&self, c: &C, block: &V, key: &str, pid: Option<f64>, seed: f64) -> R<()> {
        let t = if block.truthy() { c.dfield(block, key)? } else { V::Nil };
        let Some(pid) = pid else { return Ok(()) };
        if !t.is_block() {
            return Ok(());
        }
        let Some(eval) = eval_of(c)? else { return Ok(()) };
        let ctx: Value = eval.get::<Function>("new_ctx")?.call(scope(&eval, "planet", pid)?)?;
        if let Value::Function(ss) = eval.get::<Value>("seed_scope")? {
            ss.call::<MultiValue>((ctx.clone(), seed))?;
        }
        let r = match eval.get::<Value>("effect")? {
            Value::Function(f) => f.call::<MultiValue>((c.lv(&t)?, ctx)).map(|_| ()),
            other => Err(mlua::Error::RuntimeError(format!("attempt to call a {} value", other.type_name()))),
        };
        if let Err(e) = r {
            self.ob.err(&format!("{key}: {}", super::objects::lua_err_text(&e)))?;
        }
        Ok(())
    }

    // --- districts ---------------------------------------------------------------------------------

    fn district_ids(&self, c: &C, col: &V) -> R<Vec<f64>> {
        Ok(c.list(&c.field(col, "districts")?)?.iter().filter_map(|d| crate::world::lua_tonumber(d.as_bytes())).collect())
    }

    /// the colony's first district of a type: id, block
    fn district_of_type(&self, c: &C, col: &V, dtype: &V) -> R<Option<(f64, V)>> {
        for did in self.district_ids(c, col)? {
            let d = c.obj("districts", did)?;
            if d.truthy() && c.field(&d, "type")?.unq().lua_eq(dtype) {
                return Ok(Some((did, d)));
            }
        }
        Ok(None)
    }

    /// `world.district_zones(d)`
    fn wdz(&self, c: &C, d: &V) -> R<Vec<f64>> {
        let t = first(wraw(c, "district_zones", c.lv(d)?)?);
        let mut out = Vec::new();
        if let Value::Table(t) = t {
            for v in t.sequence_values::<Value>() {
                out.push(c.v(v?).num().unwrap_or(NO_ID));
            }
        }
        Ok(out)
    }

    /// CGameState::CreateNewZone: a zone of a type, no buildings
    fn new_zone(&self, c: &C, ztype: &V) -> R<f64> {
        let z = c.new_block()?;
        c.append_q(&z, "type", ztype, true)?;
        self.ob.create(c, "zones", &z)
    }

    /// the district's zone list entries (bare tokens: their positions and texts), and the list
    fn zone_cells(&self, c: &C, d: &V) -> R<(Vec<(usize, Rc<str>)>, V)> {
        let mut zl = c.field(d, "zones")?;
        if !zl.is_block() {
            zl = c.child(d, "zones")?;
        }
        let mut cells = Vec::new();
        for e in c.entries(&zl)? {
            if e.key.is_none() {
                if let Some(t) = e.text {
                    cells.push((e.pos, t));
                }
            }
        }
        Ok((cells, zl))
    }

    fn start_zone(&self, c: &C, slot: &str) -> R<f64> {
        let sb = self.def_s(c, "common/zone_slots", slot)?;
        let start = if sb.truthy() { c.dfield(&sb, "start")? } else { V::Nil };
        if start.truthy() {
            self.new_zone(c, &start.unq())
        } else {
            Ok(NO_ID)
        }
    }

    /// CGameState::CreateNewDistrict -> CDistrict::InitializeZones (0x24cab90): level 1, one zone
    /// entry per zone slot of the type (file order, whatever the slot's unlock), the slot's
    /// `start` zone made for a slot that has one (slot_city_government: zone_default), else
    /// 4294967295; the district at the end of the colony's list [V]
    fn create_district(&self, c: &C, col: &V, dtype: &V, db: &V) -> R<(f64, V)> {
        let use_slots: Value = self.zones.get::<Function>("new_districts_use_slots")?.call(())?;
        if truthy(&use_slots) {
            // (4.6: one zone_slots object per slot, engine/zones.lua; the same start zones)
            let nd = c.new_block()?;
            c.append(&nd, "zone_slots", &c.new_block()?)?;
            c.append_q(&nd, "type", dtype, true)?;
            c.append(&nd, "level", &V::Num(1.0))?;
            let did = self.ob.create(c, "districts", &nd)?;
            let d = c.obj("districts", did)?;
            let slots = names(c, db, "zone_slots")?;
            let st = c.lua.create_table()?;
            let zt = c.lua.create_table()?;
            for (i, slot) in slots.iter().enumerate() {
                st.raw_set(i + 1, &**slot)?;
                zt.raw_set(i + 1, self.start_zone(c, slot)?)?;
            }
            self.zones.get::<Function>("make_slots")?.call::<MultiValue>((c.lv(&d)?, st, zt))?;
            let l = self.ob.list_of(c, col, "districts")?;
            c.append_value(&l, &V::Num(did))?;
            return Ok((did, d));
        }
        let nd = c.new_block()?;
        c.append(&nd, "zones", &c.new_block()?)?;
        c.append_q(&nd, "type", dtype, true)?;
        c.append(&nd, "level", &V::Num(1.0))?;
        let did = self.ob.create(c, "districts", &nd)?;
        let d = c.obj("districts", did)?;
        let zl = c.field(&d, "zones")?;
        for slot in names(c, db, "zone_slots")? {
            let z = self.start_zone(c, &slot)?;
            c.append_value(&zl, &V::Num(z))?;
        }
        let l = self.ob.list_of(c, col, "districts")?;
        c.append_value(&l, &V::Num(did))?;
        Ok((did, d))
    }

    /// the sum of the colony's district levels
    fn district_levels(&self, c: &C, col: &V) -> R<f64> {
        let mut n = 0.0;
        for did in self.district_ids(c, col)? {
            let d = c.obj("districts", did)?;
            n += c.field(&d, "level")?.num().unwrap_or(0.0);
        }
        Ok(n)
    }

    /// `E.modifier(kind, id, name)` of the global E, or nil
    fn emod(&self, c: &C, pid: Option<f64>, name: &str) -> R<Option<Value>> {
        let e: Value = c.lua.globals().raw_get("E")?;
        let Value::Table(e) = e else { return Ok(None) };
        let m: Value = e.get("modifier")?;
        let Value::Function(m) = m else { return Ok(None) };
        Ok(Some(first(m.call(("planet", optv(pid), name))?)))
    }

    /// CColonyCarrier::CalcMaxDistricts (0x28d7180): trunc(planet size x
    /// NUM_DISTRICTS_FROM_PLANET_SIZE (1)) + NUM_DISTRICTS_BASE (0) + the carrier's district
    /// modifiers: one fixed modifier (taken as planet_max_districts_add), the planet class's (its
    /// +0x438: pc_<class>_max_districts_add) and, for artificial / other classes,
    /// planet_artificial_ / planet_non_artificial_max_districts_add (modifiers 0x81/0x82 by the
    /// class flag) [V for the sum, I for the modifier names]
    fn max_districts(&self, c: &C, pid: Option<f64>) -> R<f64> {
        let p = c.obj_of("planet", pid)?;
        if !p.truthy() {
            return Ok(0.0);
        }
        self.ob.fresh()?;
        let size = c.field(&p, "planet_size")?.num().unwrap_or(0.0);
        let m = |name: &str| -> R<f64> {
            match self.emod(c, pid, name)? {
                None => Ok(0.0),
                Some(v) => match c.v(v) {
                    V::Nil | V::Bool(false) => Ok(0.0),
                    V::Num(n) => Ok(n.floor()),
                    V::Str(s) => crate::world::lua_tonumber(s.as_bytes()).map(f64::floor).ok_or_else(|| mlua::Error::RuntimeError("bad argument #1 to 'floor' (number expected, got string)".into())),
                    other => Err(mlua::Error::RuntimeError(format!("bad argument #1 to 'floor' (number expected, got {})", super::lw::vtype(&other)))),
                },
            }
        };
        let class = c.field(&p, "planet_class")?.unq();
        let class = match class.text() {
            Some(t) => t.to_string(),
            None if class.truthy() => match class {
                V::Num(n) => crate::world::lua_tostring(n),
                _ => String::new(),
            },
            None => String::new(),
        };
        let cd = self.def_s(c, "common/planet_classes", &class)?;
        let artificial = cd.truthy() && c.dfield(&cd, "is_artificial")?.eq_str("yes");
        let a = size.floor() + m("planet_max_districts_add")? + m(&format!("{class}_max_districts_add"))?;
        Ok(a + if artificial { m("planet_artificial_max_districts_add")? } else { m("planet_non_artificial_max_districts_add")? })
    }

    /// free_district_slots (CFreeDistrictSlotsTrigger::GetTriggerValue 0x3b89c20): the carrier's
    /// CalcMaxDistricts less the colony's district levels (queued districts not counted [I])
    fn free_district_slots(&self, c: &C, pid: Option<f64>) -> R<f64> {
        let cid = match pid {
            Some(p) => c.index("planet_colony", p)?.num(),
            None => None,
        };
        let col = c.obj_of("colony", cid)?;
        let max = self.max_districts(c, pid)?;
        Ok(max - if col.truthy() { self.district_levels(c, &col)? } else { 0.0 })
    }

    /// CColony::CanAddDistrict (0x2860980) without ignore_cap: the levels below CalcMaxDistricts
    /// and the type's below its cap (the `<type>_max_add` modifier of the planet [I]), an
    /// uncapped type exempt [I]
    fn can_add(&self, c: &C, col: &V, pid: Option<f64>, dtype: &str, ignore_cap: bool) -> R<bool> {
        if ignore_cap {
            return Ok(true);
        }
        let levels = self.district_levels(c, col)?;
        if levels >= self.max_districts(c, pid)? {
            return Ok(false);
        }
        let max = match self.emod(c, pid, &format!("{dtype}_max_add"))? {
            Some(v) => c.v(v),
            None => V::Nil,
        };
        if !max.truthy() || max.num() == Some(0.0) && matches!(max, V::Num(_)) {
            return Ok(true);
        }
        let n = match self.district_of_type(c, col, &V::s(dtype))? {
            Some((_, d)) => c.field(&d, "level")?.num().unwrap_or(0.0),
            None => 0.0,
        };
        match max {
            V::Num(m) => Ok(n < m),
            other => Err(mlua::Error::RuntimeError(format!("attempt to compare number with {}", super::lw::vtype(&other)))),
        }
    }

    /// CColony::AddDistrict (0x2860f10): the first district of the type gains a level
    /// (CDistrict::Upgrade), else a new one (create_district) [V]
    fn add_district(&self, c: &C, cid: Option<f64>, dtype: &V, ignore_cap: bool) -> R<Option<f64>> {
        let col = c.obj_of("colony", cid)?;
        let db = self.def(c, "common/districts", dtype)?;
        if !col.truthy() || !db.truthy() {
            return Ok(None);
        }
        let dt = dtype.text().unwrap_or("").to_string();
        if !self.can_add(c, &col, self.colony_planet(c, cid)?, &dt, ignore_cap)? {
            return Ok(None);
        }
        if let Some((did, d)) = self.district_of_type(c, &col, dtype)? {
            let level = c.field(&d, "level")?.num().unwrap_or(0.0);
            c.set(&d, "level", &V::Num(level + 1.0))?;
            return Ok(Some(did));
        }
        Ok(Some(self.create_district(c, &col, dtype, &db)?.0))
    }

    // --- zones -------------------------------------------------------------------------------------

    /// whether a slot allows a zone type: one of the slot's included_zone_sets is a set of the
    /// zone (`zone_sets`), the zone not in its `exclude`, and the zone's `potential` holds [I]
    fn slot_allows(&self, c: &C, sb: &V, ztype: &V, pid: Option<f64>) -> R<bool> {
        let zb = self.def(c, "common/zones", ztype)?;
        if !sb.truthy() || !zb.truthy() {
            return Ok(false);
        }
        let zt = ztype.text().unwrap_or("");
        for x in names(c, sb, "exclude")? {
            if ztype.is_str() && &*x == zt {
                return Ok(false);
            }
        }
        let zsets: HashSet<Rc<str>> = names(c, &zb, "zone_sets")?.into_iter().collect();
        let mut ok = false;
        for s in names(c, sb, "included_zone_sets")? {
            if zsets.contains(&s) || (ztype.is_str() && &*s == zt) {
                ok = true;
                break;
            }
        }
        Ok(ok && self.holds(c, &zb, "potential", pid)?)
    }

    /// CDistrict::FindZoneSlotIndex(scope, zone, 0, 0) (0x24cb800): the first slot without a zone
    /// that allows the zone type; -1
    fn free_slot_for(&self, c: &C, d: &V, ztype: &V, pid: Option<f64>) -> R<f64> {
        let db = self.def(c, "common/districts", &c.field(d, "type")?.unq())?;
        let slots = names(c, &db, "zone_slots")?;
        let zones = self.wdz(c, d)?;
        for (i, slot) in slots.iter().enumerate() {
            let z = zones.get(i).copied();
            if rf(&z.map_or(V::Nil, V::Num)).is_none() {
                let sb = self.def_s(c, "common/zone_slots", slot)?;
                if self.slot_allows(c, &sb, ztype, pid)? {
                    return Ok(i as f64);
                }
            }
        }
        Ok(-1.0)
    }

    /// CDistrict::AddZone / AddOrReplaceZone (0x24cbc10, 0x24cbd10): the slot within the type's
    /// slots, the zone list padded with 4294967295 up to it; an occupied slot fails without
    /// replace; with replace the new zone is made first, the old one's buildings move to it and
    /// it goes (its refund, modifier #158, not ported) -> the zone's id or nil [V]
    fn add_zone(&self, c: &C, d: &V, ztype: &V, slot: f64, replace: bool) -> R<Option<f64>> {
        let db = self.def(c, "common/districts", &c.field(d, "type")?.unq())?;
        let nslots = names(c, &db, "zone_slots")?.len() as f64;
        if slot < 0.0 || slot >= nslots {
            return Ok(None);
        }
        let uses: Value = self.zones.get::<Function>("uses_slots")?.call(c.lv(d)?)?;
        let move_buildings = |old: f64, zid: f64| -> R<()> {
            let ob = c.obj("zones", old)?;
            let moved = if ob.truthy() { c.list(&c.field(&ob, "buildings")?)? } else { Vec::new() };
            if !moved.is_empty() {
                let bl = c.child(&c.obj("zones", zid)?, "buildings")?;
                for b in moved {
                    c.append_value(&bl, &V::Str(b))?;
                }
            }
            c.wcall("remove", ("zones", old))?;
            Ok(())
        };
        if truthy(&uses) {
            // (4.6: the slot's object holds the zone, engine/zones.lua)
            let zs = self.wdz(c, d)?;
            let old = slot_at(&zs, slot).and_then(|z| rf(&V::Num(z)));
            if old.is_some() && !replace {
                return Ok(None);
            }
            let zid = self.new_zone(c, ztype)?;
            if let Some(old) = old {
                move_buildings(old, zid)?;
            }
            let ok: Value = self.zones.get::<Function>("set")?.call((c.lv(d)?, slot, zid))?;
            if !truthy(&ok) {
                return Ok(None);
            }
            return Ok(Some(zid));
        }
        let (mut cells, zl) = self.zone_cells(c, d)?;
        while (cells.len() as f64) <= slot {
            c.append_value(&zl, &V::Num(NO_ID))?;
            cells = self.zone_cells(c, d)?.0;
        }
        let (pos, text) = cells[slot as usize].clone();
        let old = rf(&V::Str(text));
        if old.is_some() && !replace {
            return Ok(None);
        }
        let zid = self.new_zone(c, ztype)?;
        if let Some(old) = old {
            move_buildings(old, zid)?;
        }
        c.set_entry(&zl, pos, &V::s(&crate::world::lua_tostring(zid)))?;
        Ok(Some(zid))
    }

    // --- buildings ---------------------------------------------------------------------------------

    /// the base of a building's line and its depth (a building listed in another's `upgrades`),
    /// CBuilding +0x28 root type and +0x1a0 upgrade depth [I]
    fn line_of(&self, c: &C, bkey: &str) -> R<(String, f64)> {
        if self.upgraded_from.borrow().is_none() {
            let mut m: HashMap<String, String> = HashMap::new();
            for (name, d) in c.def_folder("common/buildings")? {
                let b = c.get(&d, "block")?;
                for u in names(c, &b, "upgrades")? {
                    m.entry(u.to_string()).or_insert_with(|| name.to_string());
                }
            }
            *self.upgraded_from.borrow_mut() = Some(m);
        }
        let uf = self.upgraded_from.borrow();
        let uf = uf.as_ref().expect("made above");
        let mut root = bkey.to_string();
        let mut depth = 0.0;
        let mut seen = HashSet::new();
        while let Some(up) = uf.get(&root) {
            if !seen.insert(root.clone()) {
                break;
            }
            root = up.clone();
            depth += 1.0;
        }
        Ok((root, depth))
    }

    fn position_priority(&self, c: &C, bkey: &str) -> R<f64> {
        let b = self.def_s(c, "common/buildings", bkey)?;
        if !b.truthy() {
            return Ok(200.0);
        }
        Ok(c.dfield(&b, "position_priority")?.num().unwrap_or(200.0))
    }

    /// the building types a zone type lists (CZoneType +0x1008: `include` keys or `all`, the
    /// buildings of its `included_building_sets`, none of its `excluded_building_sets`) [I]
    fn zone_lists(&self, c: &C, zb: &V, bkey: &V, bb: &V) -> R<bool> {
        let sets: HashSet<Rc<str>> = names(c, bb, "building_sets")?.into_iter().collect();
        for n in names(c, zb, "excluded_building_sets")? {
            if sets.contains(&n) {
                return Ok(false);
            }
        }
        for n in names(c, zb, "include")? {
            if &*n == "all" || bkey.eq_str(&n) {
                return Ok(true);
            }
        }
        for n in names(c, zb, "included_building_sets")? {
            if sets.contains(&n) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// CZoneType::CanPotentiallyBuild (0x215dde0): listed, and the building's `potential` holds
    fn can_build_in(&self, c: &C, ztype: &V, bkey: &V, bb: &V, pid: Option<f64>) -> R<bool> {
        let zb = self.def(c, "common/zones", ztype)?;
        Ok(!zb.is_nil() && self.zone_lists(c, &zb, bkey, bb)? && self.holds(c, bb, "potential", pid)?)
    }

    /// CZoneType::CalcMaxBuildings (0x215dea0): max_buildings (3 when the zone has none), at most
    /// levels / districts_per_building of the district's type
    fn max_buildings(&self, c: &C, zd: &V, d: &V) -> R<f64> {
        let mut max = c.dfield(zd, "max_buildings")?.num().unwrap_or(3.0);
        if let Some(per) = c.dfield(zd, "districts_per_building")?.num() {
            if per > 0.0 {
                let n = c.field(d, "level")?.num().unwrap_or(0.0);
                max = max.min((n / per).floor());
            }
        }
        Ok(max)
    }

    /// the zones of a district in slot order
    fn district_zones(&self, c: &C, d: &V) -> R<Vec<Dz>> {
        let mut out = Vec::new();
        for z in self.wdz(c, d)? {
            if let Some(zid) = rf(&V::Num(z)) {
                let zb = c.obj("zones", zid)?;
                if zb.truthy() {
                    out.push(Dz { zid, zb });
                }
            }
        }
        Ok(out)
    }

    fn free_building_slots(&self, c: &C, zb: &V, d: &V) -> R<f64> {
        let zd = self.def(c, "common/zones", &c.field(zb, "type")?.unq())?;
        if !zd.truthy() {
            return Ok(0.0);
        }
        Ok(self.max_buildings(c, &zd, d)? - c.list(&c.field(zb, "buildings")?)?.len() as f64)
    }

    /// the colony's buildings_cache rebuilt: districts in order, zones in slot order, buildings in
    /// position order (CColony::AddBuilding, after CDistrict::CollectBuildings) [V]
    fn rebuild_cache(&self, c: &C, col: &V) -> R<()> {
        let cache = self.ob.list_of(c, col, "buildings_cache")?;
        c.wcall("replace", (c.lv(&cache)?, c.lua.create_table()?))?;
        for did in self.district_ids(c, col)? {
            let d = c.obj("districts", did)?;
            if !d.truthy() {
                continue;
            }
            for z in self.district_zones(c, &d)? {
                for b in c.list(&c.field(&z.zb, "buildings")?)? {
                    c.append_value(&cache, &V::Str(b))?;
                }
            }
        }
        Ok(())
    }

    /// CZone::AddBuilding (0x2158940): a new building inserted after every building whose line's
    /// base has a position_priority not above its own (same line: by depth), the positions
    /// renumbered [V]
    fn zone_add_building(&self, c: &C, zb: &V, bkey: &str) -> R<f64> {
        let mut bl = c.field(zb, "buildings")?;
        if !bl.is_block() {
            bl = c.child(zb, "buildings")?;
        }
        let (root, depth) = self.line_of(c, bkey)?;
        let prio = self.position_priority(c, &root)?;
        let list = c.list(&bl)?;
        let mut at = list.len() + 1;
        for (i, x) in list.iter().enumerate() {
            let ob = c.obj_of("buildings", crate::world::lua_tonumber(x.as_bytes()))?;
            let ok = if ob.truthy() { c.field(&ob, "type")?.unq() } else { V::Nil };
            if let Some(ok) = ok.text() {
                let (oroot, odepth) = self.line_of(c, ok)?;
                let before = if oroot != root { prio < self.position_priority(c, &oroot)? } else { depth < odepth };
                if before {
                    at = i + 1;
                    break;
                }
            }
        }
        let b = c.new_block()?;
        c.append_q(&b, "type", &V::s(bkey), true)?;
        c.append(&b, "position", &V::Num((at - 1) as f64))?;
        let id = self.ob.create(c, "buildings", &b)?;
        c.wcall("insert_value", (c.lv(&bl)?, at, crate::world::lua_tostring(id)))?;
        for (i, x) in c.list(&bl)?.iter().enumerate() {
            let ob = c.obj_of("buildings", crate::world::lua_tonumber(x.as_bytes()))?;
            if ob.truthy() {
                c.set(&ob, "position", &V::Num(i as f64))?;
            }
        }
        Ok(id)
    }

    /// CColony::AddBuilding(triplet, 0x3c) (0x2884320) -> the building's id or nil [V]: the
    /// district named (made when the colony has none: TryToAddDistrict), else the first district
    /// with a zone of the type named (with room), else the first with a zone that can take the
    /// building and has room; else the first district with a free slot allowing a zone that lists
    /// it (the zone made); else a new district (TryToAddDistrictFor)
    fn add_building(&self, c: &C, cid: Option<f64>, bkey: &V, ztype: &V, dtype: &V) -> R<Option<f64>> {
        let col = c.obj_of("colony", cid)?;
        let bb = self.def(c, "common/buildings", bkey)?;
        if !col.truthy() || !bb.truthy() {
            return Ok(None);
        }
        let bk = bkey.text().unwrap_or("").to_string();
        let pid = self.colony_planet(c, cid)?;
        let mut d: Option<V> = None;
        if dtype.truthy() {
            d = self.district_of_type(c, &col, dtype)?.map(|x| x.1);
            if d.is_none() {
                let ddb = self.def(c, "common/districts", dtype)?;
                if ddb.truthy() {
                    d = Some(self.create_district(c, &col, dtype, &ddb)?.1);
                }
            }
        }
        let mut zone: Option<V> = None;
        match &d {
            None => {
                'outer: for did in self.district_ids(c, &col)? {
                    let x = c.obj("districts", did)?;
                    for z in self.district_zones(c, &x)? {
                        let zt = c.field(&z.zb, "type")?.unq();
                        let fits = if ztype.truthy() {
                            zt.lua_eq(ztype) && self.free_building_slots(c, &z.zb, &x)? > 0.0
                        } else {
                            self.free_building_slots(c, &z.zb, &x)? > 0.0 && self.can_build_in(c, &zt, bkey, &bb, pid)?
                        };
                        if fits {
                            d = Some(x);
                            zone = Some(z.zb);
                            break 'outer;
                        }
                    }
                }
            }
            Some(dd) => {
                for z in self.district_zones(c, dd)? {
                    let zt = c.field(&z.zb, "type")?.unq();
                    let fits = if ztype.truthy() {
                        zt.lua_eq(ztype) && self.free_building_slots(c, &z.zb, dd)? > 0.0
                    } else {
                        self.free_building_slots(c, &z.zb, dd)? > 0.0 && self.can_build_in(c, &zt, bkey, &bb, pid)?
                    };
                    if fits {
                        zone = Some(z.zb);
                        break;
                    }
                }
            }
        }
        if zone.is_none() {
            // CDistrict::TryToAddZoneFor (0x24cc3d0): the first empty slot one of whose allowed
            // zone types (the zones of its sets) lists the building and is potential: that zone
            // made
            let candidates: Vec<V> = match &d {
                Some(x) => vec![x.clone()],
                None => self.district_ids(c, &col)?.into_iter().map(|did| c.obj("districts", did)).collect::<R<_>>()?,
            };
            for x in candidates {
                let db = self.def(c, "common/districts", &c.field(&x, "type")?.unq())?;
                let zl = self.wdz(c, &x)?;
                for (i, slot) in names(c, &db, "zone_slots")?.iter().enumerate() {
                    if rf(&zl.get(i).copied().map_or(V::Nil, V::Num)).is_none() {
                        let sb = self.def_s(c, "common/zone_slots", slot)?;
                        for (zname, zd) in self.ob.ordered_list(c, "common/zones")? {
                            let zn = V::Str(zname.clone());
                            if (!ztype.truthy() || zn.lua_eq(ztype)) && self.slot_allows(c, &sb, &zn, pid)? && self.zone_lists(c, &c.get(&zd, "block")?, bkey, &bb)? {
                                let zid = self.add_zone(c, &x, &zn, i as f64, false)?;
                                zone = match zid {
                                    Some(z) => Some(c.obj("zones", z)?).filter(|z| z.truthy()),
                                    None => None,
                                };
                                break;
                            }
                        }
                    }
                    if zone.is_some() {
                        break;
                    }
                }
                if zone.is_some() {
                    break;
                }
            }
        }
        if zone.is_none() {
            // CColony::TryToAddDistrictFor (0x2885080 / 0x2884e40, not traced): the first district
            // type (database order) whose `potential` holds and one of whose slots starts with, or
            // allows, a zone that lists the building: a new district, the zone in that slot [I]
            'types: for (dname, dd) in self.ob.ordered_list(c, "common/districts")? {
                let ddef = c.get(&dd, "block")?;
                if !self.holds(c, &ddef, "potential", pid)? {
                    continue;
                }
                for (i, slot) in names(c, &ddef, "zone_slots")?.iter().enumerate() {
                    let sb = self.def_s(c, "common/zone_slots", slot)?;
                    let start = if sb.truthy() { c.dfield(&sb, "start")? } else { V::Nil };
                    let mut zname: Option<V> = None;
                    if start.truthy() && (!ztype.truthy() || start.unq().lua_eq(ztype)) && self.zone_lists(c, &self.def(c, "common/zones", &start.unq())?, bkey, &bb)? {
                        zname = Some(start.unq());
                    } else if !start.truthy() {
                        for (zn, zd) in self.ob.ordered_list(c, "common/zones")? {
                            let zn = V::Str(zn);
                            if (!ztype.truthy() || zn.lua_eq(ztype)) && self.slot_allows(c, &sb, &zn, pid)? && self.zone_lists(c, &c.get(&zd, "block")?, bkey, &bb)? {
                                zname = Some(zn);
                                break;
                            }
                        }
                    }
                    if let Some(zname) = zname {
                        let (_, nd) = self.create_district(c, &col, &V::Str(dname.clone()), &ddef)?;
                        let zid = match self.wdz(c, &nd)?.get(i).and_then(|z| rf(&V::Num(*z))) {
                            Some(z) => Some(z),
                            None => self.add_zone(c, &nd, &zname, i as f64, false)?,
                        };
                        zone = match zid {
                            Some(z) => Some(c.obj("zones", z)?).filter(|z| z.truthy()),
                            None => None,
                        };
                        if zone.is_some() {
                            break 'types;
                        }
                        break;
                    }
                }
            }
        }
        let Some(zone) = zone else { return Ok(None) };
        let id = self.zone_add_building(c, &zone, &bk)?;
        self.rebuild_cache(c, &col)?;
        Ok(Some(id))
    }

    // --- blockers ----------------------------------------------------------------------------------

    fn deposit_type(&self, c: &C, did: Option<f64>) -> R<(V, V)> {
        let d = c.obj_of("deposit", did)?;
        let k = if d.truthy() { c.field(&d, "type")?.unq() } else { V::Nil };
        Ok((k, d))
    }

    fn is_blocker_type(&self, c: &C, key: &V) -> R<bool> {
        let d = self.def(c, "common/deposits", key)?;
        let cat = if d.truthy() { c.dfield(&d, "category")?.unq() } else { V::Nil };
        let cb = if cat.truthy() { self.def(c, "common/deposit_categories", &cat)? } else { V::Nil };
        Ok(!cb.is_nil() && c.dfield(&cb, "blocker")?.eq_str("yes"))
    }

    // --- pop groups --------------------------------------------------------------------------------

    /// a country's ethics as its pops take them: a fanatic ethic as its plain one [I]
    fn country_ethics(&self, c: &C, country: Option<f64>) -> R<Vec<String>> {
        let co = c.obj_of("country", country)?;
        let l = if co.truthy() { c.path(&co, &["ethos", "ethics"])? } else { V::Nil };
        let mut out: Vec<String> = Vec::new();
        for e in c.list(&l)? {
            let u = unq(&e);
            let plain = match u.strip_prefix("ethic_fanatic_") {
                Some(rest) => format!("ethic_{rest}"),
                None => u.to_string(),
            };
            if !out.contains(&plain) {
                out.push(plain);
            }
        }
        Ok(out)
    }

    fn group_key(&self, c: &C, g: &V) -> R<(Option<f64>, V)> {
        let key = c.field(g, "key")?;
        if !key.is_block() {
            return Ok((None, V::Nil));
        }
        let cat = c.field(&key, "category")?;
        Ok((c.field(&key, "species")?.num(), if cat.truthy() { cat.unq() } else { cat }))
    }

    fn index_group(&self, c: &C, cid: f64, gid: f64) -> R<()> {
        let Some(pid) = c.index("colony_planet", cid)?.num().or_else(|| None) else {
            // (`world.colony_planet[cid]` may be a value tonumber does not take: the Lua then
            // indexes with it as it is)
            let raw = c.index("colony_planet", cid)?;
            if !raw.truthy() {
                return Ok(());
            }
            return self.index_group_at(c, c.lv(&raw)?, gid);
        };
        self.index_group_at(c, Value::Number(pid), gid)
    }

    fn index_group_at(&self, c: &C, pid: Value, gid: f64) -> R<()> {
        let pgo: Table = c.w.get("pop_groups_of")?;
        let l = match pgo.get::<Value>(pid.clone())? {
            Value::Table(t) => t,
            Value::Nil | Value::Boolean(false) => {
                let t = c.lua.create_table()?;
                pgo.set(pid, t.clone())?;
                t
            }
            other => return Err(mlua::Error::RuntimeError(format!("attempt to index a {} value", other.type_name()))),
        };
        for x in l.clone().sequence_values::<Value>() {
            if c.v(x?).lua_eq(&V::Num(gid)) {
                return Ok(());
            }
        }
        l.raw_set(l.raw_len() + 1, gid)?;
        Ok(())
    }

    /// the colony's first pop group of a species and category (CColony::AccessOrAddPopGroupAddSize)
    fn find_group(&self, c: &C, col: &V, sid: &V, cat: &V) -> R<Option<(f64, V)>> {
        for gid in c.list(&c.field(col, "pop_groups")?)? {
            let gn = crate::world::lua_tonumber(gid.as_bytes());
            let g = c.obj_of("pop_groups", gn)?;
            if g.truthy() {
                let (s, k) = self.group_key(c, &g)?;
                if s.map_or(V::Nil, V::Num).lua_eq(sid) && k.lua_eq(cat) {
                    return Ok(gn.map(|n| (n, g)));
                }
            }
        }
        Ok(None)
    }

    /// CGameState::CreateNewPopGroup -> CPopGroup::Initialize (0x1e636c0): the key, the colony,
    /// at the end of the colony's groups; the group fields of the 2200.01.11 save (can_* taken as
    /// yes, habitability 1, happiness 0.5 until the colonies' daily update [I])
    fn new_group(&self, c: &C, cid: f64, sid: &V, cat: &V) -> R<(f64, V)> {
        let g = c.new_block()?;
        for f in ["can_procreate", "can_crossbreed", "can_vote", "can_fill_worker_job", "can_fill_specialist_job", "can_fill_ruler_job"] {
            c.append(&g, f, &V::s("yes"))?;
        }
        let key = c.new_block()?;
        c.append(&key, "species", sid)?;
        c.append_q(&key, "category", cat, true)?;
        c.append(&g, "key", &key)?;
        c.append(&g, "planet", &V::Num(cid))?;
        c.append(&g, "factions", &c.new_block()?)?;
        c.append(&g, "wanted_factions", &c.new_block()?)?;
        for (k, v) in [("size", 0.0), ("last_month_growth", 0.0), ("month_start_size", 0.0), ("habitability", 1.0), ("happiness", 0.5)] {
            c.append(&g, k, &V::Num(v))?;
        }
        let gid = self.ob.create(c, "pop_groups", &g)?;
        let l = self.ob.list_of(c, &c.obj("colony", cid)?, "pop_groups")?;
        c.append_value(&l, &V::Num(gid))?;
        self.index_group(c, cid, gid)?;
        Ok((gid, c.obj("pop_groups", gid)?))
    }

    /// the group's ethos (`ethos = { ethics = { } pops = { } }`): CPopGroup::RandomizeEthics
    /// (0x1e6abf0, no draws) splits the group's size over the ethics by their attraction; the
    /// attraction is not ported: the given ethics, equal shares, the remainder to the first [I]
    fn set_ethos(&self, c: &C, g: &V, ethics: &[Value]) -> R<()> {
        let size = int(&c.field(g, "size")?);
        let mut eth = c.field(g, "ethos")?;
        if !eth.is_block() {
            c.insert(g, 3, "ethos", &c.new_block()?)?;
            eth = c.field(g, "ethos")?;
        }
        c.wcall("replace", (c.lv(&eth)?, c.lua.create_table()?))?;
        let en = c.lua.create_table()?;
        let ct = c.lua.create_table()?;
        let n = ethics.len() as f64;
        for (i, x) in ethics.iter().enumerate() {
            let t = c.lua.create_table()?;
            t.set("text", x.clone())?;
            t.set("quoted", true)?;
            en.raw_set(i + 1, t)?;
            let share = if n > 0.0 {
                (size / n).floor() + if (i + 1) as f64 <= super::scope_random::lua_mod(size, n) { 1.0 } else { 0.0 }
            } else {
                0.0
            };
            let t = c.lua.create_table()?;
            t.set("text", crate::world::lua_tostring(share))?;
            ct.raw_set(i + 1, t)?;
        }
        c.append(&eth, "ethics", &V::T(en))?;
        c.append(&eth, "pops", &V::T(ct))?;
        Ok(())
    }

    /// the colony's sums the save keeps (num_sapient_pops, species_refs; the colony's daily update
    /// recomputes the rest)
    fn colony_sums(&self, c: &C, col: &V) -> R<()> {
        let mut total = 0.0;
        let mut order: Vec<f64> = Vec::new();
        for gid in c.list(&c.field(col, "pop_groups")?)? {
            let g = c.obj_of("pop_groups", crate::world::lua_tonumber(gid.as_bytes()))?;
            if g.truthy() {
                let (s, _) = self.group_key(c, &g)?;
                total += int(&c.field(&g, "size")?);
                if let Some(s) = s {
                    if !order.contains(&s) {
                        order.push(s);
                    }
                }
            }
        }
        c.set(col, "num_sapient_pops", &V::Num(total))?;
        let refs = self.ob.list_of(c, col, "species_refs")?;
        c.wcall("replace", (c.lv(&refs)?, c.lua.create_table()?))?;
        for s in order {
            c.append_value(&refs, &V::Num(s))?;
        }
        Ok(())
    }

    /// CColony::AccessOrAddPopGroupAddSize (0x286a7f0) and what create_pop_group does after: n
    /// pops of the key join the colony's first group of it, a new group when there is none.
    /// Without a category the pops go where engine.pops puts new pops first [I]
    fn add_pops(&self, c: &C, cid: Option<f64>, sid: &V, n: f64, cat: &V, ethics: Option<Vec<Value>>) -> R<Option<f64>> {
        let col = c.obj_of("colony", cid)?;
        if !col.truthy() || n <= 0.0 {
            return Ok(None);
        }
        let cid = cid.unwrap_or(f64::NAN);
        let (gid, g) = if cat.truthy() {
            match self.find_group(c, &col, sid, cat)? {
                Some((gid, g)) => (Some(gid), g),
                None => {
                    let (gid, g) = self.new_group(c, cid, sid, cat)?;
                    (Some(gid), g)
                }
            }
        } else {
            let pops = c.require("engine.pops")?;
            let gid = c.v(first(pops.get::<Function>("target")?.call((cid, c.lv(sid)?))?));
            let g = if gid.truthy() { c.obj_of("pop_groups", idn(&gid))? } else { V::Nil };
            if gid.truthy() {
                match idn(&gid) {
                    Some(n) => self.index_group(c, cid, n)?,
                    None => return Err(mlua::Error::RuntimeError("objects_colony.add_pops: engine.pops.target gave a group that is not a number".into())),
                }
            }
            (idn(&gid), g)
        };
        if !g.truthy() {
            return Ok(None);
        }
        let size = int(&c.field(&g, "size")?);
        c.set(&g, "size", &V::Num(size + n))?;
        let mss = int(&c.field(&g, "month_start_size")?);
        c.set(&g, "month_start_size", &V::Num(mss + n))?;
        if let Some(ethics) = ethics {
            self.set_ethos(c, &g, &ethics)?;
        }
        self.colony_sums(c, &col)?;
        Ok(gid)
    }
}

/// `zones[slot + 1]` of a slot list
fn slot_at(zs: &[f64], slot: f64) -> Option<f64> {
    if slot >= 0.0 && slot.fract() == 0.0 {
        zs.get(slot as usize).copied()
    } else {
        None
    }
}

/// The ethics a Lua list gives (its values as they are), or none for a value that is not a table
fn ethics_of(v: Value) -> R<Option<Vec<Value>>> {
    match v {
        Value::Table(t) => Ok(Some(t.sequence_values::<Value>().collect::<R<_>>()?)),
        Value::Nil | Value::Boolean(false) => Ok(None),
        other => Err(mlua::Error::RuntimeError(format!("bad argument #1 to 'ipairs' (table expected, got {})", other.type_name()))),
    }
}

fn one(v: Value) -> MultiValue {
    MultiValue::from_vec(vec![v])
}

/// The Lua module (`engine.script.objects_colony`): its functions and appliers.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let ob = super::objects::of(lua, lw)?;
    let require: Function = lua.globals().get("require")?;
    let zones: Table = require.call("engine.zones")?;
    let col = Rc::new(Col { ob: ob.clone(), zones, upgraded_from: RefCell::new(None) });
    let m = lua.create_table()?;
    ob.m.set("colony", m.clone())?;

    macro_rules! f {
        ($name:literal, |$s:ident, $c:ident, $a:ident| $body:expr) => {{
            let $s = col.clone();
            m.set(
                $name,
                lua.create_function(move |lua, $a: MultiValue| {
                    let $c = $s.ob.cx(lua)?;
                    $body
                })?,
            )?;
        }};
    }
    f!("colony_of", |s, c, a| Ok(one(optv(s.colony_of(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    f!("planet_of", |s, c, a| {
        let kind = c.v(arg(&a, 0));
        if kind.eq_str("planet") {
            return Ok(one(arg(&a, 1)));
        }
        Ok(one(optv(s.planet_of(&c, &kind, &c.v(arg(&a, 1)))?)))
    });
    f!("names", |s, c, a| {
        let _ = &s;
        let key = c.v(arg(&a, 1));
        let l = names(&c, &c.v(arg(&a, 0)), key.text().unwrap_or(""))?;
        let t = c.lua.create_table_with_capacity(l.len(), 0)?;
        for (i, x) in l.iter().enumerate() {
            t.raw_set(i + 1, &**x)?;
        }
        Ok(one(Value::Table(t)))
    });
    f!("district_ids", |s, c, a| {
        let l = s.district_ids(&c, &c.v(arg(&a, 0)))?;
        Ok(one(Value::Table(c.lua.create_sequence_from(l)?)))
    });
    f!("district_of_type", |s, c, a| Ok(match s.district_of_type(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))? {
        Some((did, d)) => MultiValue::from_vec(vec![Value::Number(did), c.lv(&d)?]),
        None => one(Value::Nil),
    }));
    f!("create_district", |s, c, a| {
        let (did, d) = s.create_district(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)), &c.v(arg(&a, 2)))?;
        Ok(MultiValue::from_vec(vec![Value::Number(did), c.lv(&d)?]))
    });
    f!("max_districts", |s, c, a| Ok(one(Value::Number(s.max_districts(&c, idn(&c.v(arg(&a, 0))))?))));
    f!("free_district_slots", |s, c, a| Ok(one(Value::Number(s.free_district_slots(&c, idn(&c.v(arg(&a, 0))))?))));
    f!("add_district", |s, c, a| Ok(one(optv(s.add_district(&c, idn(&c.v(arg(&a, 0))), &c.v(arg(&a, 1)), truthy(&arg(&a, 2)))?))));
    f!("slot_allows", |s, c, a| Ok(one(Value::Boolean(s.slot_allows(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)), idn(&c.v(arg(&a, 2))))?))));
    f!("add_zone", |s, c, a| {
        let slot = match c.v(arg(&a, 2)) {
            V::Num(n) => n,
            other => return Err(mlua::Error::RuntimeError(format!("attempt to compare {} with number", super::lw::vtype(&other)))),
        };
        Ok(one(optv(s.add_zone(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)), slot, truthy(&arg(&a, 3)))?)))
    });
    f!("zone_lists", |s, c, a| Ok(one(Value::Boolean(s.zone_lists(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)), &c.v(arg(&a, 2)))?))));
    f!("rebuild_cache", |s, c, a| {
        s.rebuild_cache(&c, &c.v(arg(&a, 0)))?;
        Ok(MultiValue::new())
    });
    f!("zone_add_building", |s, c, a| {
        let bkey = c.v(arg(&a, 1));
        Ok(one(Value::Number(s.zone_add_building(&c, &c.v(arg(&a, 0)), bkey.text().unwrap_or(""))?)))
    });
    f!("add_building", |s, c, a| Ok(one(optv(s.add_building(&c, idn(&c.v(arg(&a, 0))), &c.v(arg(&a, 1)), &c.v(arg(&a, 2)), &c.v(arg(&a, 3)))?))));
    f!("is_blocker_type", |s, c, a| Ok(one(Value::Boolean(s.is_blocker_type(&c, &c.v(arg(&a, 0)))?))));
    f!("country_ethics", |s, c, a| {
        let l = s.country_ethics(&c, idn(&c.v(arg(&a, 0))))?;
        Ok(one(Value::Table(c.lua.create_sequence_from(l)?)))
    });
    f!("new_group", |s, c, a| {
        let cid = match c.v(arg(&a, 0)) {
            V::Num(n) => n,
            other => return Err(mlua::Error::RuntimeError(format!("objects_colony.new_group: a colony id expected, got {}", super::lw::vtype(&other)))),
        };
        let (gid, g) = s.new_group(&c, cid, &c.v(arg(&a, 1)), &c.v(arg(&a, 2)))?;
        Ok(MultiValue::from_vec(vec![Value::Number(gid), c.lv(&g)?]))
    });
    f!("sums", |s, c, a| {
        s.colony_sums(&c, &c.v(arg(&a, 0)))?;
        Ok(MultiValue::new())
    });
    f!("add_pops", |s, c, a| {
        let n = match c.v(arg(&a, 2)) {
            V::Num(n) => n,
            other => return Err(mlua::Error::RuntimeError(format!("attempt to compare {} with number", super::lw::vtype(&other)))),
        };
        let ethics = ethics_of(arg(&a, 4))?;
        Ok(one(optv(s.add_pops(&c, idn(&c.v(arg(&a, 0))), &c.v(arg(&a, 1)), n, &c.v(arg(&a, 3)), ethics)?)))
    });

    macro_rules! reg {
        ($name:literal, |$s:ident, $ob:ident, $c:ident, $t:ident| $body:block) => {{
            let $s = col.clone();
            ob.register(lua, $name, move |$ob, $c, $t| $body)?;
        }};
    }
    // add_district: t = { kind, id, district, ignore_cap, conversion }
    // (CAddDistrictEffect::ExecuteActual 0x373f340). type_conversion is not ported: the type as
    // given
    reg!("add_district", |s, ob, c, t| {
        let Some(cid) = s.colony_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)? else {
            return ob.skipped("add_district", "no colony");
        };
        let district = tv(c, &t, "district")?;
        if !s.def(c, "common/districts", &district)?.truthy() {
            return ob.skipped("add_district", "unknown district");
        }
        match s.add_district(c, Some(cid), &district, tv(c, &t, "ignore_cap")?.truthy())? {
            Some(_) => ob.applied("add_district", Value::Nil),
            None => ob.skipped("add_district", "cap"),
        }
    });
    // remove_district (CRemoveDistrictEffect 0x373f910 -> CColony::RemoveDistrict 0x2860650): one
    // level of the first district of the type; the colony's government district never below level
    // 1; a level-1 district goes with its zones (and their buildings). One draw per level removed,
    // seeding the type's on_destroy (run with this = the carrier) [V]
    reg!("remove_district", |s, ob, c, t| {
        let cid = s.colony_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let col = c.obj_of("colony", cid)?;
        if !col.truthy() {
            return ob.skipped("remove_district", "no colony");
        }
        let district = tv(c, &t, "district")?;
        let Some((did, d)) = s.district_of_type(c, &col, &district)? else {
            return ob.skipped("remove_district", "no such district");
        };
        let mut level = c.field(&d, "level")?.num().unwrap_or(1.0);
        let mut count = 1.0f64.min(level);
        let mut gov = None;
        let ids = s.district_ids(c, &col)?;
        for x in &ids {
            let xb = c.obj("districts", *x)?;
            let xdef = s.def(c, "common/districts", &c.field(&xb, "type")?.unq())?;
            if names(c, &xdef, "zone_slots")?.len() > 1 {
                gov = Some(*x);
                break;
            }
        }
        let gov = gov.or_else(|| ids.first().copied());
        if let Some(g) = gov {
            if c.field(&c.obj("districts", g)?, "type")?.unq().lua_eq(&district) && level <= 1.0 {
                count -= 1.0;
            }
        }
        let pid = s.colony_planet(c, cid)?;
        let db = s.def(c, "common/districts", &district)?;
        let mut k = 1.0;
        while k <= count {
            if level >= 2.0 {
                level -= 1.0;
                c.set(&d, "level", &V::Num(level))?;
            } else {
                for zid in s.wdz(c, &d)? {
                    let zb = c.obj("zones", zid)?;
                    if zb.truthy() {
                        for b in c.list(&c.field(&zb, "buildings")?)? {
                            c.wcall("remove", ("buildings", optv(crate::world::lua_tonumber(b.as_bytes()))))?;
                        }
                        c.wcall("remove", ("zones", zid))?;
                    }
                }
                let uses: Value = s.zones.get::<Function>("uses_slots")?.call(c.lv(&d)?)?;
                if truthy(&uses) {
                    s.zones.get::<Function>("remove_slots")?.call::<MultiValue>(c.lv(&d)?)?;
                }
                c.remove_value(&c.field(&col, "districts")?, &V::Num(did))?;
                c.wcall("remove", ("districts", did))?;
            }
            let seed = ob.draw(c)?;
            s.run_effect(c, &db, "on_destroy", pid, seed)?;
            k += 1.0;
        }
        s.rebuild_cache(c, &col)?;
        ob.applied("remove_district", Value::Nil)
    });
    // add_zone: t = { kind, id, district (a type, or a slot index of the colony's districts),
    // zone, zone_slot, replace } (CAddZoneEffect::ExecuteActual 0x3849560,
    // FindDistrictToBuildZoneTypeInto 0x3849000): the district named, else the first with a free
    // slot allowing the zone; the slot given, else the first free one allowing it [V]
    reg!("add_zone", |s, ob, c, t| {
        let cid = s.colony_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let col = c.obj_of("colony", cid)?;
        if !col.truthy() {
            return ob.skipped("add_zone", "no colony");
        }
        let zone = tv(c, &t, "zone")?;
        if !s.def(c, "common/zones", &zone)?.truthy() {
            return ob.skipped("add_zone", "unknown zone");
        }
        let pid = s.colony_planet(c, cid)?;
        let district = tv(c, &t, "district")?;
        let mut d = V::Nil;
        if let Some(idx) = district.num() {
            let ids = s.district_ids(c, &col)?;
            let did = slot_at(&ids, idx);
            d = c.obj_of("districts", did)?;
        } else if district.truthy() {
            if let Some((_, x)) = s.district_of_type(c, &col, &district)? {
                d = x;
            }
        } else {
            for did in s.district_ids(c, &col)? {
                let x = c.obj("districts", did)?;
                if s.free_slot_for(c, &x, &zone, pid)? >= 0.0 {
                    d = x;
                    break;
                }
            }
        }
        if !d.truthy() {
            return ob.skipped("add_zone", "no district");
        }
        let slot = tv(c, &t, "zone_slot")?;
        let slot = match slot {
            V::Num(n) if n >= 0.0 => n,
            V::Nil | V::Bool(false) | V::Num(_) => s.free_slot_for(c, &d, &zone, pid)?,
            other => return Err(mlua::Error::RuntimeError(format!("attempt to compare {} with number", super::lw::vtype(&other)))),
        };
        if slot < 0.0 {
            return ob.skipped("add_zone", "no slot");
        }
        match s.add_zone(c, &d, &zone, slot, tv(c, &t, "replace")?.truthy())? {
            Some(_) => ob.applied("add_zone", Value::Nil),
            None => ob.skipped("add_zone", "slot taken"),
        }
    });
    // add_building: t = { kind, id, building, zone, district } (CPlanetBuildingEffect<
    // SAddBuildingImpl> 0x37de0a0; a branch office building's owner path is not ported)
    reg!("add_building", |s, ob, c, t| {
        let Some(cid) = s.colony_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)? else {
            return ob.skipped("add_building", "no colony");
        };
        let building = tv(c, &t, "building")?;
        if !s.def(c, "common/buildings", &building)?.truthy() {
            return ob.skipped("add_building", "unknown building");
        }
        match s.add_building(c, Some(cid), &building, &tv(c, &t, "zone")?, &tv(c, &t, "district")?)? {
            Some(_) => ob.applied("add_building", Value::Nil),
            None => ob.skipped("add_building", "no zone"),
        }
    });
    // remove_building (SRemoveBuildingImpl 0x37e1520 -> CColony::RemoveInternallyOwnedBuildingType):
    // the first building of the type (districts, zones, positions in order), the zone's later
    // positions renumbered, the cache rebuilt [V]
    reg!("remove_building", |s, ob, c, t| {
        let cid = s.colony_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let col = c.obj_of("colony", cid)?;
        if !col.truthy() {
            return ob.skipped("remove_building", "no colony");
        }
        let building = tv(c, &t, "building")?;
        for did in s.district_ids(c, &col)? {
            let d = c.obj("districts", did)?;
            if !d.truthy() {
                continue;
            }
            for z in s.district_zones(c, &d)? {
                let bl = c.field(&z.zb, "buildings")?;
                for x in c.list(&bl)? {
                    let bid = crate::world::lua_tonumber(x.as_bytes());
                    let b = c.obj_of("buildings", bid)?;
                    if b.truthy() && c.field(&b, "type")?.unq().lua_eq(&building) {
                        let bidv = optv(bid);
                        c.wcall("remove_value", (c.lv(&bl)?, bidv.clone()))?;
                        c.wcall("remove", ("buildings", bidv))?;
                        for (i, y) in c.list(&bl)?.iter().enumerate() {
                            let ob2 = c.obj_of("buildings", crate::world::lua_tonumber(y.as_bytes()))?;
                            if ob2.truthy() {
                                c.set(&ob2, "position", &V::Num(i as f64))?;
                            }
                        }
                        s.rebuild_cache(c, &col)?;
                        return ob.applied("remove_building", Value::Nil);
                    }
                }
            }
        }
        ob.skipped("remove_building", "none of that type")
    });
    // clear_blockers = yes (CClearBlockersEffect 0x3755df0 -> CColonyCarrier::ClearBlockers(false)
    // 0x28da140): each blocker deposit of the carrier, in order: one draw seeding its type's
    // on_cleared (this = the carrier), then the deposit it hid (swap_type) takes its place, or it
    // goes [V]. (The swap_type token is taken out through world.token_entry, which a store handle
    // does not have: it stays.)
    reg!("clear_blockers", |s, ob, c, t| {
        let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let p = c.obj_of("planet", pid)?;
        if !p.truthy() {
            return ob.skipped("clear_blockers", "no planet");
        }
        let list = c.field(&p, "deposits")?;
        for x in c.list(&list)? {
            let did = crate::world::lua_tonumber(x.as_bytes());
            let (key, d) = s.deposit_type(c, did)?;
            if d.truthy() && s.is_blocker_type(c, &key)? {
                let db = s.def(c, "common/deposits", &key)?;
                let seed = ob.draw(c)?;
                s.run_effect(c, &db, "on_cleared", pid, seed)?;
                let swap = c.field(&d, "swap_type")?;
                if swap.truthy() {
                    c.set(&d, "type", &swap.unq())?;
                    let dl = c.lv(&d)?;
                    let e = first(c.w.get::<Function>("token_entry")?.call((dl.clone(), "swap_type"))?);
                    if truthy(&e) {
                        wraw(c, "remove_entry", (dl, e))?;
                    }
                } else {
                    c.wcall("remove_value", (c.lv(&list)?, optv(did)))?;
                    c.wcall("remove", ("deposit", optv(did)))?;
                }
            }
        }
        ob.applied("clear_blockers", Value::Nil)
    });
    // add_blocker = { type = <key> blocked_deposit = random | none | <deposit> }
    // (CAddBlockerEffect 0x3754010): a new deposit of the blocker type on the carrier; `random`
    // takes the first deposit the blocker can block (no draw): its type becomes the blocker's
    // swap_type and it goes [V] (CanBeBlockerFor: the blocker's blocker_swap_types list, or any
    // non-blocker [I])
    reg!("add_blocker", |s, ob, c, t| {
        let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let p = c.obj_of("planet", pid)?;
        if !p.truthy() {
            return ob.skipped("add_blocker", "no planet");
        }
        let blocker = tv(c, &t, "blocker")?;
        let bd = s.def(c, "common/deposits", &blocker)?;
        if !bd.truthy() {
            return ob.skipped("add_blocker", "unknown deposit");
        }
        let swaps: HashSet<Rc<str>> = names(c, &bd, "blocker_swap_types")?.into_iter().collect();
        let can_block = |key: &V| -> R<bool> {
            if !key.truthy() || s.is_blocker_type(c, key)? {
                return Ok(false);
            }
            Ok(swaps.is_empty() || key.text().is_some_and(|k| swaps.contains(k)))
        };
        let mut blocked: Option<f64> = None;
        let list = c.field(&p, "deposits")?;
        let tb = tv(c, &t, "blocked")?;
        if tb.eq_str("random") {
            for x in c.list(&list)? {
                let xn = crate::world::lua_tonumber(x.as_bytes());
                let (key, _) = s.deposit_type(c, xn)?;
                if can_block(&key)? {
                    blocked = xn;
                    break;
                }
            }
        } else if let Some(n) = tb.num() {
            let (key, _) = s.deposit_type(c, Some(n))?;
            if can_block(&key)? {
                blocked = Some(n);
            }
        }
        let swap = match blocked {
            Some(b) => s.deposit_type(c, Some(b))?.0,
            None => V::Nil,
        };
        let nd = c.new_block()?;
        c.append_q(&nd, "type", &blocker, true)?;
        if swap.truthy() {
            c.append_q(&nd, "swap_type", &swap, true)?;
        }
        let h = c.new_block()?;
        c.append(&h, "type", &V::Num(0.0))?;
        c.append(&h, "id", &pid.map_or(V::Nil, V::Num))?;
        c.append(&nd, "deposit_holder", &h)?;
        let id = ob.create(c, "deposit", &nd)?;
        let l = ob.list_of(c, &p, "deposits")?;
        c.append_value(&l, &V::Num(id))?;
        if let Some(b) = blocked {
            c.remove_value(&c.field(&p, "deposits")?, &V::Num(b))?;
            c.wcall("remove", ("deposit", b))?;
        }
        ob.applied("add_blocker", Value::Nil)
    });
    // create_pop_group: t = { kind, id, species, size (drawn by the script side), category, ethos
    // (a list, or nil: randomized, i.e. the owner's) } -> the group's id
    reg!("create_pop_group", |s, ob, c, t| {
        let Some(cid) = s.colony_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)? else {
            return ob.skipped("create_pop_group", "no colony");
        };
        let sid = tv(c, &t, "species")?.num();
        if sid.is_none() || !c.obj_of("species_db", sid)?.truthy() {
            return ob.skipped("create_pop_group", "no species");
        }
        let ethics = match ethics_of(t.get::<Value>("ethos")?)? {
            Some(e) => e,
            None => {
                let pid = s.colony_planet(c, Some(cid))?;
                let owner = rf(&c.field(&c.obj_of("planet", pid)?, "owner")?);
                s.country_ethics(c, owner)?.into_iter().map(|x| c.str(&x)).collect::<R<_>>()?
            }
        };
        let n = int(&tv(c, &t, "size")?);
        match s.add_pops(c, Some(cid), &V::Num(sid.unwrap_or(f64::NAN)), n, &tv(c, &t, "category")?, Some(ethics))? {
            Some(gid) => ob.applied("create_pop_group", Value::Number(gid)),
            None => ob.skipped("create_pop_group", "not added"),
        }
    });
    // change_planet_size = <int> (CChangePlanetSizeEffect::ExecuteActual 0x3740500): the
    // carrier's size (+0x130) plus the value, on a carrier that is a planet [V]
    reg!("change_planet_size", |s, ob, c, t| {
        let pid = s.planet_of(c, &tv(c, &t, "kind")?, &tv(c, &t, "id")?)?;
        let p = c.obj_of("planet", pid)?;
        if !p.truthy() {
            return ob.skipped("change_planet_size", "no planet");
        }
        let amount = tv(c, &t, "amount")?;
        let amount = if amount.truthy() { super::objects::need_num(&amount, "amount")? } else { 0.0 };
        let size = c.field(&p, "planet_size")?.num().unwrap_or(0.0);
        c.set(&p, "planet_size", &V::Num(size + amount))?;
        ob.applied("change_planet_size", Value::Nil)
    });
    Ok(m)
}


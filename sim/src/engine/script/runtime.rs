//! `engine.script.runtime`: what the run-time keywords of the script layer read of the world
//! (simscript/handlers/runtime.lua): cosmic storms, megastructures, starbases, councilors, sectors,
//! and the country, planet, fleet and ship fields the save keeps for them. Each reader follows the
//! trigger class's evaluation in the game (GOG 4.5.2 RVAs, docs/script_runtime.md) and reads only
//! what the save writes; what it cannot read is said there, not invented.
//!
//! Served to the Lua as `engine.script.runtime` (the Lua module's names and signatures: ids in,
//! ids, texts, blocks and lists out). Rust callers use [`Rt`]'s methods with a [`C`] (`Lw::cx`).
//! The Lua's `slice.tick` in the loops over every system or country is gone: a Rust call cannot
//! yield, and one of these walks is microseconds.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, err, one, Lw, C, R, V};

pub const NO_ID: f64 = 4294967295.0;

/// `R.ref(v)`: a reference as the save writes it: an id, or nil for none (4294967295).
pub fn rf(v: &V) -> Option<f64> {
    v.num().filter(|&n| n != NO_ID)
}

/// An id argument as `world.object` takes it (a number; anything else finds nothing).
fn idv(v: &V) -> Option<f64> {
    match v {
        V::Num(n) => Some(*n),
        _ => None,
    }
}

fn some(id: Option<f64>) -> V {
    id.map_or(V::Nil, V::Num)
}

/// The module's state: what it caches of the definitions.
#[derive(Default)]
pub struct Rt {
    /// the starbase levels in database order (name, block)
    levels: RefCell<Option<Rc<Vec<(Rc<str>, V)>>>>,
    level_of_size: RefCell<HashMap<String, Option<Rc<str>>>>,
    swaps_by_name: RefCell<Option<HashMap<String, Rc<str>>>>,
    trad_cat: RefCell<Option<HashMap<String, Rc<str>>>>,
}

impl Rt {
    pub fn obj(&self, c: &C, kind: &str, id: &V) -> R<V> {
        c.obj_of(kind, idv(id))
    }

    fn objn(&self, c: &C, kind: &str, id: Option<f64>) -> R<V> {
        c.obj_of(kind, id)
    }

    /// `R.list_has(block, value)`: a bare token of the list is the value
    pub fn list_has(&self, c: &C, block: &V, value: &V) -> R<bool> {
        Ok(c.list(block)?.iter().any(|v| value.eq_str(v)))
    }

    // -----------------------------------------------------------------------------------------
    // the scope's objects

    /// `R.system_of(kind, id)` -> the system (galactic object) id of a scope: a system itself, a
    /// planet's (its coordinate's origin), a fleet's, a ship's (its fleet's), a starbase's (its
    /// station ship's), a megastructure's (its coordinate's origin), a colony's (its planet's)
    pub fn system_of(&self, c: &C, kind: &str, id: &V) -> R<V> {
        match kind {
            "system" => Ok(id.clone()),
            "starbase" => {
                let sb = self.obj(c, "starbase", id)?;
                if !sb.truthy() {
                    return Ok(V::Nil);
                }
                let st = some(c.field(&sb, "station")?.num());
                self.system_of(c, "ship", &st)
            }
            "ship" => {
                let s = self.obj(c, "ship", id)?;
                if !s.truthy() {
                    return Ok(V::Nil);
                }
                let f = some(c.field(&s, "fleet")?.num());
                self.system_of(c, "fleet", &f)
            }
            "fleet" => {
                // a fleet keeps its position in movement_manager.coordinate (the fleet movement's
                // state when it runs); nil in FTL
                if let Some(f) = self.movement_system_of(c)? {
                    let r: Value = f.call(c.lv(id)?)?;
                    return Ok(c.v(r));
                }
                let f = self.obj(c, "fleet", id)?;
                let co = if f.truthy() { c.path(&f, &["movement_manager", "coordinate"])? } else { V::Nil };
                Ok(if co.is_block() { some(rf(&c.field(&co, "origin")?)) } else { V::Nil })
            }
            "colony" => {
                let p = match idv(id) {
                    Some(i) => c.index("colony_planet", i)?,
                    None => V::Nil,
                };
                self.system_of(c, "planet", &p)
            }
            "pop_group" => {
                let g = self.obj(c, "pop_group", id)?;
                let col = if g.truthy() { c.field(&g, "planet")?.num() } else { None };
                match col {
                    Some(col) => {
                        let p = c.index("colony_planet", col)?;
                        self.system_of(c, "planet", &p)
                    }
                    None => Ok(V::Nil),
                }
            }
            _ => {
                let o = self.obj(c, kind, id)?;
                let co = if o.truthy() { c.field(&o, "coordinate")? } else { V::Nil };
                Ok(if co.is_block() { some(rf(&c.field(&co, "origin")?)) } else { V::Nil })
            }
        }
    }

    /// `pcall(require, "engine.fleets.movement")`'s `system_of`, when there is one
    fn movement_system_of(&self, c: &C) -> R<Option<Function>> {
        let require: Function = c.lua.globals().get("require")?;
        match require.call::<Value>("engine.fleets.movement") {
            Ok(Value::Table(m)) => match m.get::<Value>("system_of")? {
                Value::Function(f) => Ok(Some(f)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// `R.colony_of(kind, id)` -> colony id of a scope (NScriptUtil::GetColonyFromScope 0x9f4ad0: a
    /// planet's `colony`, a ship's `colony` (its carrier's), a colony itself; nil for any other)
    pub fn colony_of(&self, c: &C, kind: &str, id: &V) -> R<V> {
        let col = match kind {
            "colony" => id.clone(),
            "planet" => match idv(id) {
                Some(i) => c.index("planet_colony", i)?,
                None => V::Nil,
            },
            "ship" => {
                let s = self.obj(c, "ship", id)?;
                if s.truthy() { some(rf(&c.field(&s, "colony")?)) } else { V::Nil }
            }
            _ => V::Nil,
        };
        if !col.truthy() {
            return Ok(V::Nil);
        }
        Ok(if self.obj(c, "colony", &col)?.truthy() { col } else { V::Nil })
    }

    /// `R.carrier_of(kind, id)` -> kind, id of the scope's colony carrier
    /// (NScriptUtil::GetCarrierFromScope 0x9f48a0): a planet itself, a ship itself, a colony's
    /// `carrier = { type reference }`; nil else
    pub fn carrier_of(&self, c: &C, kind: &str, id: &V) -> R<(V, V)> {
        match kind {
            "planet" | "ship" => {
                let k = if self.obj(c, kind, id)?.truthy() { V::s(kind) } else { V::Nil };
                Ok((k, id.clone()))
            }
            "colony" => {
                let col = self.obj(c, "colony", id)?;
                let carrier = if col.truthy() { c.field(&col, "carrier")? } else { V::Nil };
                if !carrier.is_block() {
                    return Ok((V::Nil, V::Nil));
                }
                let t = c.field(&carrier, "type")?;
                let r = some(rf(&c.field(&carrier, "reference")?));
                if t.eq_str("planet") || t.eq_str("ship") {
                    let k = t.text().unwrap_or_default().to_string();
                    let o = self.obj(c, &k, &r)?;
                    return Ok((if o.truthy() { t } else { V::Nil }, r));
                }
                Ok((V::Nil, V::Nil))
            }
            _ => Ok((V::Nil, V::Nil)),
        }
    }

    /// `R.exists(kind, id)`: the object is in its store (a scope kind the world keeps no store for
    /// counts as existing)
    pub fn exists(&self, c: &C, kind: &str, id: &V) -> R<bool> {
        let name = c.store_name(kind)?;
        let stores: Table = c.w.get("stores")?;
        match stores.raw_get::<Value>(&*name)? {
            Value::Table(s) => Ok(!matches!(s.raw_get::<Value>(c.lv(id)?)?, Value::Nil)),
            _ => Ok(true),
        }
    }

    // -----------------------------------------------------------------------------------------
    // ships and fleets (`ships = { <id> = { fleet ship_design_implementation = { design growth_stage
    // } ... } }`, `fleet = { <id> = { ships = { ... } ... } }`, `ship_design = { <id> = {
    // growth_stages = { { ship_size ... } } } }`)

    /// `R.fleet_ships(fleet)` -> its ship ids, in order (`tonumber` of each)
    pub fn fleet_ships(&self, c: &C, fid: &V) -> R<Vec<Option<f64>>> {
        let f = self.obj(c, "fleet", fid)?;
        let l = if f.truthy() { c.field(&f, "ships")? } else { V::Nil };
        c.list_nums(&l)
    }

    /// `R.design_stage(design, stage)` -> the design's growth stage block (stage counted from 0; the
    /// first when the index is outside the stages, as CIsSpaceFaunaTrigger reads it), or nil
    pub fn design_stage(&self, c: &C, did: &V, stage: &V) -> R<V> {
        let d = self.obj(c, "ship_design", did)?;
        let st = if d.truthy() { c.field(&d, "growth_stages")? } else { V::Nil };
        let stages = c.blocks(&st)?;
        let mut s = stage.num().unwrap_or(0.0);
        if s < 0.0 || s >= stages.len() as f64 {
            s = 0.0;
        }
        if s.fract() != 0.0 {
            return Ok(V::Nil);
        }
        Ok(stages.get(s as usize).cloned().unwrap_or(V::Nil))
    }

    /// `R.ship_size_of(ship)` -> the ship size key of the ship (its design's growth stage's
    /// ship_size)
    pub fn ship_size_of(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "ship", sid)?;
        let imp = if s.truthy() { c.field(&s, "ship_design_implementation")? } else { V::Nil };
        if !imp.is_block() {
            return Ok(V::Nil);
        }
        let design = some(c.field(&imp, "design")?.num());
        let g = self.design_stage(c, &design, &c.field(&imp, "growth_stage")?)?;
        if !g.truthy() {
            return Ok(V::Nil);
        }
        c.field(&g, "ship_size")
    }

    /// `defs().get(folder, key)`'s block for a key that is a string (nil else)
    fn defb(&self, c: &C, folder: &str, key: &V) -> R<V> {
        match key {
            V::Str(k) => c.def_block(folder, k),
            _ => Ok(V::Nil),
        }
    }

    /// `defs().get(folder, key)` exists (a string key)
    fn has_def(&self, c: &C, folder: &str, key: &V) -> R<bool> {
        match key {
            V::Str(k) => Ok(c.def(folder, k)?.is_some()),
            _ => Ok(false),
        }
    }

    /// `R.ship_size_flag(size, key)`: the ship size definition (common/ship_sizes) has `key = yes`
    pub fn ship_size_flag(&self, c: &C, size: &V, key: &str) -> R<bool> {
        let b = self.defb(c, "common/ship_sizes", size)?;
        Ok(b.truthy() && c.dfield(&b, key)?.eq_str("yes"))
    }

    // -----------------------------------------------------------------------------------------
    // cosmic storms (`storms = { storms = { <id> = { type ... } } }`, CCosmicStorm::WriteMembers
    // 0xda00c0; a system's `storm = <id>`, CGalacticObject +0x10d0 _StormRef)

    /// `R.storm_of_system(system)` -> the id of the storm the system is inside, or nil
    pub fn storm_of_system(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "system", sid)?;
        let storm = if s.truthy() { rf(&c.field(&s, "storm")?) } else { None };
        Ok(match storm {
            Some(st) if c.obj("cosmic_storm", st)?.truthy() => V::Num(st),
            _ => V::Nil,
        })
    }

    /// `R.storm_type(storm)` -> its type (common/cosmic_storms key), or nil
    pub fn storm_type(&self, c: &C, storm: &V) -> R<V> {
        let o = self.obj(c, "cosmic_storm", storm)?;
        if o.truthy() { c.field(&o, "type") } else { Ok(V::Nil) }
    }

    // -----------------------------------------------------------------------------------------
    // megastructures (`megastructures = { <id> = { type ... } }`)

    /// `R.megastructures_of(kind, id)` -> the megastructure ids CHasMegaStructureTrigger
    /// (0x19a56a0) walks: a country's `owned_megastructures` (CCountry +0x2fc0 _MegaStructures), a
    /// system's `megastructures` (CGalacticObject +0x508); nil for another scope
    pub fn megastructures_of(&self, c: &C, kind: &str, id: &V) -> R<Option<Vec<Option<f64>>>> {
        let field = match kind {
            "country" => "owned_megastructures",
            "system" => "megastructures",
            _ => return Ok(None),
        };
        let o = self.obj(c, kind, id)?;
        let l = if o.truthy() { c.field(&o, field)? } else { V::Nil };
        Ok(Some(c.list_nums(&l)?))
    }

    pub fn megastructure_type(&self, c: &C, mid: &V) -> R<V> {
        let m = self.obj(c, "megastructure", mid)?;
        if m.truthy() { c.field(&m, "type") } else { Ok(V::Nil) }
    }

    // -----------------------------------------------------------------------------------------
    // countries

    /// `R.country_setting(country, name)`: a bit of CCountry +0x2a70 _Settings, written by
    /// CCountry::Settings_WriteMembers (0x6dd8f0) as `<name> = yes` when set (is_nomadic,
    /// colonizer, rebel, initialized, has_advisor, ...)
    pub fn country_setting(&self, c: &C, country: &V, name: &str) -> R<bool> {
        let o = self.obj(c, "country", country)?;
        Ok(o.truthy() && c.field(&o, name)?.eq_str("yes"))
    }

    /// `R.covenant_patron(country)` -> the patron of the country's covenant, or nil
    /// (CShroudCountryModule +0x68 _Covenant, a CPdxOptional<CPatronCovenant>: `modules = {
    /// standard_shroud_module = { covenant = { patron = x level = n } } }`, written only when set,
    /// CShroudCountryModule::WriteMembers 0x60c000, CPatronCovenant: patron, level)
    pub fn covenant_patron(&self, c: &C, country: &V) -> R<V> {
        let o = self.obj(c, "country", country)?;
        let cov = if o.truthy() { c.path(&o, &["modules", "standard_shroud_module", "covenant"])? } else { V::Nil };
        if cov.is_block() { c.field(&cov, "patron") } else { Ok(V::Nil) }
    }

    /// `R.crisis_levels(country)` -> the crisis levels the country unlocked, in order
    /// (CCountry +0x30e8 _pCrisisProgression, its levels array; `crisis_progression = { level = x
    /// ... }`)
    pub fn crisis_levels(&self, c: &C, country: &V) -> R<Vec<V>> {
        let o = self.obj(c, "country", country)?;
        let cp = if o.truthy() { c.field(&o, "crisis_progression")? } else { V::Nil };
        if !cp.is_block() {
            return Ok(Vec::new());
        }
        Ok(c.fields(&cp, "level")?.into_iter().filter(|v| v.is_str()).collect())
    }

    // -----------------------------------------------------------------------------------------
    // starbases (`starbase_mgr = { starbases = { <id> = { level station modules buildings ... } } }`)

    /// the starbase levels in database order (common/starbase_levels, by file and line)
    fn levels(&self, c: &C) -> R<Rc<Vec<(Rc<str>, V)>>> {
        if let Some(l) = self.levels.borrow().as_ref() {
            return Ok(l.clone());
        }
        let mut l: Vec<(Rc<str>, Vec<u8>, f64, V)> = Vec::new();
        for (name, d) in c.def_folder("common/starbase_levels")? {
            let file = match d.get::<Value>("file")? {
                Value::String(s) => s.as_bytes().to_vec(),
                Value::Nil | Value::Boolean(false) => Vec::new(),
                other => c.v(other).text().unwrap_or_default().as_bytes().to_vec(),
            };
            let line = c.get(&d, "line")?.num().unwrap_or(0.0);
            let block = c.get(&d, "block")?;
            l.push((name, file, line, block));
        }
        sort_by_file_line(&mut l, |x| (&x.1, x.2));
        let l = Rc::new(l.into_iter().map(|(n, _, _, b)| (n, b)).collect::<Vec<_>>());
        *self.levels.borrow_mut() = Some(l.clone());
        Ok(l)
    }

    /// `R.level_of_size(ship size)` -> the first starbase level (in database order) whose
    /// `ship_size` is the ship size (CHasStarbaseSizeCompareTrigger::PostInit 0x19c2e00), or nil
    pub fn level_of_size(&self, c: &C, size: &V) -> R<V> {
        // (the Lua caches by the value; a non-string size matches no definition's text)
        let key = match size {
            V::Str(s) => s.to_string(),
            V::Num(n) => format!("\u{0}{}", n),
            _ => return Ok(V::Nil),
        };
        if let Some(v) = self.level_of_size.borrow().get(&key) {
            return Ok(v.clone().map_or(V::Nil, V::Str));
        }
        let mut found = None;
        for (name, block) in self.levels(c)?.iter() {
            if c.dfield(block, "ship_size")?.lua_eq(size) {
                found = Some(name.clone());
                break;
            }
        }
        self.level_of_size.borrow_mut().insert(key, found.clone());
        Ok(found.map_or(V::Nil, V::Str))
    }

    /// `R.next_level(level)` -> the level's `next_level` (CStarbaseLevelType +0x100), or nil
    pub fn next_level(&self, c: &C, level: &V) -> R<V> {
        let b = self.defb(c, "common/starbase_levels", level)?;
        if b.truthy() { c.dfield(&b, "next_level") } else { Ok(V::Nil) }
    }

    /// `R.level_reaches(from, to)`: to is reached from `from` by following next_level (from
    /// excluded)
    pub fn level_reaches(&self, c: &C, from: &V, to: &V) -> R<bool> {
        let mut cur = self.next_level(c, from)?;
        let mut n = 0;
        while cur.truthy() && n < 64 {
            if cur.lua_eq(to) {
                return Ok(true);
            }
            cur = self.next_level(c, &cur)?;
            n += 1;
        }
        Ok(false)
    }

    /// `R.starbase_level(starbase)` -> its level (`level = "starbase_level_x"`), or nil
    pub fn starbase_level(&self, c: &C, sb: &V) -> R<V> {
        let o = self.obj(c, "starbase", sb)?;
        let l = if o.truthy() { c.field(&o, "level")? } else { V::Nil };
        Ok(if l.is_str() && self.has_def(c, "common/starbase_levels", &l)? { l } else { V::Nil })
    }

    // -----------------------------------------------------------------------------------------
    // leaders, councils, sectors

    /// `R.council_positions_of(country)` -> the ids of the council positions of the country's
    /// government (`government = { council_positions = { ... } }`; CGovernment's array
    /// CCouncilorTypeTrigger reads)
    pub fn council_positions_of(&self, c: &C, country: &V) -> R<Vec<Option<f64>>> {
        let o = self.obj(c, "country", country)?;
        let gov = if o.truthy() { c.field(&o, "government")? } else { V::Nil };
        let l = if gov.is_block() { c.field(&gov, "council_positions")? } else { V::Nil };
        c.list_nums(&l)
    }

    /// `R.council_position_of_leader(leader)` -> the council position (its block) the leader holds
    /// in its country's government, or nil (CCouncilorTypeTrigger 0x19bed10: the government's
    /// positions whose `leader` is the leader)
    pub fn council_position_of_leader(&self, c: &C, lid: &V) -> R<V> {
        let l = self.obj(c, "leader", lid)?;
        let country = if l.truthy() { rf(&c.field(&l, "country")?) } else { None };
        let Some(country) = country else { return Ok(V::Nil) };
        for pid in self.council_positions_of(c, &V::Num(country))? {
            let p = self.objn(c, "council_position", pid)?;
            if p.truthy() && num_eq(c.field(&p, "leader")?.num(), lid) {
                return Ok(p);
            }
        }
        Ok(V::Nil)
    }

    /// `R.is_councilor(leader)` (CIsCouncilorTrigger 0x19beb90): the ruler of its country, or its
    /// `council_location = { type = council_position id = <position> }` names a position
    pub fn is_councilor(&self, c: &C, lid: &V) -> R<bool> {
        let l = self.obj(c, "leader", lid)?;
        if !l.truthy() {
            return Ok(false);
        }
        let co = self.objn(c, "country", rf(&c.field(&l, "country")?))?;
        if co.truthy() && num_eq(c.field(&co, "ruler")?.num(), lid) {
            return Ok(true);
        }
        let loc = c.field(&l, "council_location")?;
        Ok(loc.is_block() && c.field(&loc, "type")?.eq_str("council_position") && rf(&c.field(&loc, "id")?).is_some())
    }

    /// `R.is_sector_capital(colony)` (CIsSectorCapitalTrigger 0x1957bf0): the sector of the
    /// colony's system (`sector = <id>`, CGalacticObject +0x584) has the colony as its
    /// `local_capital` (CSector +0x16c)
    pub fn is_sector_capital(&self, c: &C, col: &V) -> R<bool> {
        let sys = self.system_of(c, "colony", col)?;
        let s = if sys.truthy() { self.obj(c, "system", &sys)? } else { V::Nil };
        let sector = if s.truthy() { rf(&c.field(&s, "sector")?) } else { None };
        let so = self.objn(c, "sector", sector)?;
        Ok(so.truthy() && num_eq(c.field(&so, "local_capital")?.num(), col))
    }

    // -----------------------------------------------------------------------------------------
    // fleets and ships, more

    /// `R.fleet_owner(fleet)` -> the country whose fleets_manager.owned_fleets lists it (CFleet
    /// +0x44c)
    pub fn fleet_owner(&self, c: &C, fid: &V) -> R<V> {
        if !fid.truthy() {
            return Ok(V::Nil);
        }
        match c.w.get::<Value>("fleet_owner")? {
            Value::Table(t) => {
                let v = c.v(t.raw_get::<Value>(c.lv(fid)?)?);
                Ok(if v.truthy() { v } else { V::Nil })
            }
            _ => Ok(V::Nil),
        }
    }

    pub fn ship_fleet(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "ship", sid)?;
        Ok(if s.truthy() { some(rf(&c.field(&s, "fleet")?)) } else { V::Nil })
    }

    /// `R.ship_size_field(size, key)` -> a field of the ship size definition (class,
    /// ship_category, ...)
    pub fn ship_size_field(&self, c: &C, size: &V, key: &str) -> R<V> {
        let b = self.defb(c, "common/ship_sizes", size)?;
        if b.truthy() { c.dfield(&b, key) } else { Ok(V::Nil) }
    }

    /// `R.ship_alive(ship)` (CShip::IsAlive): hit points above 0
    pub fn ship_alive(&self, c: &C, sid: &V) -> R<bool> {
        let s = self.obj(c, "ship", sid)?;
        Ok(s.truthy() && c.field(&s, "hitpoints")?.num().unwrap_or(0.0) > 0.0)
    }

    /// `R.fleet_order_names(fleet)` -> the names of its current order and that order's sub
    /// orders, and of its queued orders (CHasFleetOrderTrigger 0x1992000: `current_order = {
    /// <name> = { ... sub_order = { <name> = { } } } }`, `order = { <name> = { } ... }`)
    pub fn fleet_order_names(&self, c: &C, fid: &V) -> R<Vec<V>> {
        let f = self.obj(c, "fleet", fid)?;
        let mut out = Vec::new();
        if !f.truthy() {
            return Ok(out);
        }
        let mut cur = c.field(&f, "current_order")?;
        let mut n = 0;
        while cur.is_block() && n < 32 {
            let mut nxt = V::Nil;
            for e in c.entries(&cur)? {
                if e.key.is_some() && e.text.is_none() {
                    out.push(e.key.clone().map_or(V::Nil, V::Str));
                    nxt = c.field(&e.value, "sub_order")?;
                    break;
                }
            }
            cur = nxt;
            n += 1;
        }
        for q in c.fields(&f, "order")? {
            if q.is_block() {
                for e in c.entries(&q)? {
                    if e.key.is_some() && e.text.is_none() {
                        out.push(e.key.clone().map_or(V::Nil, V::Str));
                    }
                }
            }
        }
        Ok(out)
    }

    /// `R.fleet_property(fleet, name)`: `properties = { <name> = yes }` (TFleetFlags::WriteMembers
    /// 0xc56210)
    pub fn fleet_property(&self, c: &C, fid: &V, name: &str) -> R<bool> {
        let f = self.obj(c, "fleet", fid)?;
        let p = if f.truthy() { c.field(&f, "properties")? } else { V::Nil };
        Ok(p.is_block() && c.field(&p, name)?.eq_str("yes"))
    }

    /// `R.owned_fleet_entries(country)` -> the blocks of its fleets_manager.owned_fleets, in order
    pub fn owned_fleet_entries(&self, c: &C, country: &V) -> R<Vec<V>> {
        let o = self.obj(c, "country", country)?;
        let l = if o.truthy() { c.path(&o, &["fleets_manager", "owned_fleets"])? } else { V::Nil };
        c.blocks(&l)
    }

    /// `R.owned_fleets(country)` -> fleet ids (COwnedFleetListBuilder 0x1813f40: every entry)
    pub fn owned_fleets(&self, c: &C, country: &V) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for e in self.owned_fleet_entries(c, country)? {
            if let Some(f) = rf(&c.field(&e, "fleet")?) {
                if c.obj("fleet", f)?.truthy() {
                    out.push(f);
                }
            }
        }
        Ok(out)
    }

    /// `R.controlled_fleets(country)` -> fleet ids: _ControlledFleets as PostGameStateReadInit
    /// (0x917f20) rebuilds it from every country's owned entries: a normal entry is its owner's, a
    /// leased or lost one (`ownership_status`) its `debtor`'s
    pub fn controlled_fleets(&self, c: &C, country: &V) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for cid in c.all("country")? {
            for e in self.owned_fleet_entries(c, &V::Num(cid))? {
                if let Some(f) = rf(&c.field(&e, "fleet")?) {
                    if c.obj("fleet", f)?.truthy() {
                        let status = c.field(&e, "ownership_status")?;
                        let mut ctrl = Some(cid);
                        if !status.is_nil() && !status.eq_str("normal") && !matches!(status, V::Num(n) if n == 0.0) {
                            ctrl = rf(&c.field(&e, "debtor")?);
                        }
                        if num_eq(ctrl, country) {
                            out.push(f);
                        }
                    }
                }
            }
        }
        Ok(out)
    }

    /// `R.alive_ships(fleets)` -> the alive ships of the fleets, in order (COwnedShipListBuilder
    /// 0x1815c00)
    pub fn alive_ships(&self, c: &C, fleets: &[V]) -> R<Vec<Option<f64>>> {
        let mut out = Vec::new();
        for fid in fleets {
            for sid in self.fleet_ships(c, fid)? {
                if self.ship_alive(c, &some(sid))? {
                    out.push(sid);
                }
            }
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------
    // systems

    /// `R.primary_starbase(system)` -> the first of its `starbases` when it exists
    /// (CGalacticObject +0x568; 4294967295 in an unowned system), or nil
    pub fn primary_starbase(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "system", sid)?;
        if !s.truthy() {
            return Ok(V::Nil);
        }
        let l = c.list(&c.field(&s, "starbases")?)?;
        let sb = l.first().and_then(|t| crate::world::lua_tonumber(t.as_bytes())).filter(|&n| n != NO_ID);
        Ok(match sb {
            Some(sb) if c.obj("starbase", sb)?.truthy() => V::Num(sb),
            _ => V::Nil,
        })
    }

    /// `R.starbase_owner(starbase)` -> its station ship's fleet's owner
    pub fn starbase_owner(&self, c: &C, sb: &V) -> R<V> {
        let o = self.obj(c, "starbase", sb)?;
        let station = if o.truthy() { rf(&c.field(&o, "station")?) } else { None };
        match station {
            Some(st) => {
                let f = self.ship_fleet(c, &V::Num(st))?;
                self.fleet_owner(c, &f)
            }
            None => Ok(V::Nil),
        }
    }

    /// `R.system_owner(system)` -> the owner of its primary starbase (CGalacticObject's ownership
    /// cache)
    pub fn system_owner(&self, c: &C, sid: &V) -> R<V> {
        let sb = self.primary_starbase(c, sid)?;
        if sb.truthy() { self.starbase_owner(c, &sb) } else { Ok(V::Nil) }
    }

    /// `R.hyperlanes(system)` -> the systems its hyperlanes go to, in order (`hyperlane = { { to
    /// length } }`)
    pub fn hyperlanes(&self, c: &C, sid: &V) -> R<Vec<f64>> {
        let s = self.obj(c, "system", sid)?;
        let h = if s.truthy() { c.field(&s, "hyperlane")? } else { V::Nil };
        let mut out = Vec::new();
        for b in c.blocks(&h)? {
            if let Some(to) = rf(&c.field(&b, "to")?) {
                out.push(to);
            }
        }
        Ok(out)
    }

    /// `R.system_list(system, key)` -> the ids of a list field of the system (`natural_wormholes`,
    /// `fleet_presence`, `megastructures`, ...)
    pub fn system_list(&self, c: &C, sid: &V, key: &str) -> R<Vec<f64>> {
        let s = self.obj(c, "system", sid)?;
        let l = if s.truthy() { c.field(&s, key)? } else { V::Nil };
        Ok(c.list(&l)?.iter().filter_map(|t| crate::world::lua_tonumber(t.as_bytes())).filter(|&n| n != NO_ID).collect())
    }

    /// `R.star_planet(system)` -> its star (CGalacticObject::GetStarPlanetObject 0x862bb0: the first
    /// of its planets whose class has IsStar, `star = yes`), or nil
    pub fn star_planet(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "system", sid)?;
        if !s.truthy() {
            return Ok(V::Nil);
        }
        for v in c.fields(&s, "planet")? {
            if let Some(p) = v.num() {
                if c.obj("planet", p)?.truthy() && self.planet_class_flag(c, &V::Num(p), "star")? {
                    return Ok(V::Num(p));
                }
            }
        }
        Ok(V::Nil)
    }

    /// `R.capital_system(country)` -> the system of the country's capital colony's carrier
    pub fn capital_system(&self, c: &C, country: &V) -> R<V> {
        let o = self.obj(c, "country", country)?;
        let col = if o.truthy() { rf(&c.field(&o, "capital")?) } else { None };
        let (kind, id) = match col {
            Some(col) => self.carrier_of(c, "colony", &V::Num(col))?,
            None => (V::Nil, V::Nil),
        };
        match kind.text() {
            Some(k) => {
                let k = k.to_string();
                self.system_of(c, &k, &id)
            }
            None => Ok(V::Nil),
        }
    }

    // -----------------------------------------------------------------------------------------
    // starbases, more

    /// `R.starbase_items(starbase, key)` -> the values of its `buildings` / `modules` (`<slot> =
    /// <key>`)
    pub fn starbase_items(&self, c: &C, sb: &V, key: &str) -> R<Vec<V>> {
        let o = self.obj(c, "starbase", sb)?;
        let b = if o.truthy() { c.field(&o, key)? } else { V::Nil };
        Ok(c.entries(&b)?.into_iter().filter(|e| e.key.is_some()).filter_map(|e| e.text.map(V::Str)).collect())
    }

    /// `R.starbase_of_station(ship)` -> the starbase whose `station` is the ship
    /// (CStarbaseManager::GetStarbaseThruLookup), or nil
    pub fn starbase_of_station(&self, c: &C, sid: &V) -> R<V> {
        for sb in c.all("starbase")? {
            let o = c.obj("starbase", sb)?;
            if num_eq(c.field(&o, "station")?.num(), sid) {
                return Ok(V::Num(sb));
            }
        }
        Ok(V::Nil)
    }

    /// the construction items (`construction = { item_mgr = { items = { <id> = { ... } } } }`):
    /// the store's Lua table, or a new empty one
    fn construction_items(&self, c: &C) -> R<Table> {
        let stores: Table = c.w.get("stores")?;
        match stores.raw_get::<Value>("construction.item_mgr.items")? {
            Value::Table(t) => Ok(t),
            _ => c.lua.create_table(),
        }
    }

    /// `R.has_queued_upgrade(starbase)` (CStarbase::HasQueuedUpgradeConstruction): an item
    /// `buildable_starbase_upgrade = { starbase_upgrade starbase = <id> }`
    pub fn has_queued_upgrade(&self, c: &C, sb: &V) -> R<bool> {
        for pair in self.construction_items(c)?.pairs::<Value, Value>() {
            let (_, it) = pair?;
            let it = c.v(it);
            let u = c.field(&it, "buildable_starbase_upgrade")?;
            if u.is_block() && num_eq(c.field(&u, "starbase")?.num(), sb) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `R.country_starbases(country)` -> the starbases of the systems whose starbases the country
    /// owns (the systems' `starbases`, each one whose owner is the country)
    pub fn country_starbases(&self, c: &C, country: &V) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for sid in c.all("system")? {
            let s = c.obj("system", sid)?;
            for t in c.list(&c.field(&s, "starbases")?)? {
                if let Some(sb) = crate::world::lua_tonumber(t.as_bytes()).filter(|&n| n != NO_ID) {
                    if c.obj("starbase", sb)?.truthy() && self.starbase_owner(c, &V::Num(sb))?.lua_eq(country) {
                        out.push(sb);
                    }
                }
            }
        }
        Ok(out)
    }

    /// `R.define(group, key, default)`: a define of common/defines (NGameplay, ...), or the
    /// default
    pub fn define(&self, c: &C, group: &str, key: &str, default: V) -> R<V> {
        let b = c.def_block("common/defines", group)?;
        if b.truthy() {
            if let Some(n) = c.dfield(&b, key)?.num() {
                return Ok(V::Num(n));
            }
        }
        Ok(default)
    }

    fn define_num(&self, c: &C, group: &str, key: &str, default: f64) -> R<f64> {
        Ok(self.define(c, group, key, V::Num(default))?.num().unwrap_or(default))
    }

    /// `R.starbase_capacity_used(country)` (CCountry::CalcStarbaseCapacityUsed 0x749b30): the
    /// levels' starbase_capacity_used of the starbases it owns (megastructures' capacity used: none
    /// in vanilla, not counted)
    pub fn starbase_capacity_used(&self, c: &C, country: &V) -> R<f64> {
        let mut n = 0.0;
        for sb in self.country_starbases(c, country)? {
            let level = self.starbase_level(c, &V::Num(sb))?;
            n += self.level_field(c, &level, "starbase_capacity_used")?.num().unwrap_or(0.0);
        }
        Ok(n)
    }

    /// `R.starbase_capacity(country)` (CCountry::CalcStarbaseCapacity 0x73bb40):
    /// STARBASE_CAPACITY_BASE + STARBASE_CAPACITY_SYSTEM_MULT per owned system +
    /// STARBASE_CAPACITY_POP_MULT per pop + country_starbase_capacity_add, times 1 +
    /// country_starbase_capacity_mult, rounded down [I: it gives every country's saved
    /// starbase_capacity at 2210.01.01]
    pub fn starbase_capacity(&self, c: &C, country: &V) -> R<f64> {
        let mut systems = 0.0;
        for sid in c.all("system")? {
            if self.system_owner(c, &V::Num(sid))?.lua_eq(country) {
                systems += 1.0;
            }
        }
        let o = self.obj(c, "country", country)?;
        let pops = if o.truthy() { c.field(&o, "num_sapient_pops")?.num().unwrap_or(0.0) } else { 0.0 };
        let (add, mult) = {
            let require: Function = c.lua.globals().get("require")?;
            let m = match require.call::<Value>("engine.economy") {
                Ok(Value::Table(eco)) => match eco.get::<Value>("modifiers")? {
                    Value::Function(f) => match f.call::<Value>(("country", c.lv(country)?))? {
                        Value::Table(t) => Some(t),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            };
            match m {
                Some(m) => (
                    c.get(&m, "country_starbase_capacity_add")?.num().unwrap_or(0.0),
                    c.get(&m, "country_starbase_capacity_mult")?.num().unwrap_or(0.0),
                ),
                None => (0.0, 0.0),
            }
        };
        let mut v = self.define_num(c, "NGameplay", "STARBASE_CAPACITY_BASE", 3.0)?
            + self.define_num(c, "NGameplay", "STARBASE_CAPACITY_SYSTEM_MULT", 0.1)? * systems
            + self.define_num(c, "NGameplay", "STARBASE_CAPACITY_POP_MULT", 0.0)? * pops
            + add;
        v *= 1.0 + mult;
        Ok(lua_min((v + 1e-9).floor(), self.define_num(c, "NGameplay", "STARBASE_CAPACITY_MAX", 999.0)?))
    }

    /// `R.upgrading_outposts(country)` (CCountry::CalcNumUpgradingOutpostStarbases 0x749db0): the
    /// systems of the country whose primary starbase is not upgraded (its level has no lower level:
    /// the outpost) and has an upgrade queued
    pub fn upgrading_outposts(&self, c: &C, country: &V) -> R<f64> {
        let mut n = 0.0;
        for sid in c.all("system")? {
            let sb = self.primary_starbase(c, &V::Num(sid))?;
            if sb.truthy() && self.starbase_owner(c, &sb)?.lua_eq(country) {
                let level = self.starbase_level(c, &sb)?;
                if level.truthy() && self.level_of_size(c, &V::s("starbase_outpost"))?.lua_eq(&level) && self.has_queued_upgrade(c, &sb)? {
                    n += 1.0;
                }
            }
        }
        Ok(n)
    }

    // -----------------------------------------------------------------------------------------
    // planets, colonies, deposits

    /// `R.planet_class_flag(planet, key)`: the planet's class (common/planet_classes) has
    /// `key = yes`
    pub fn planet_class_flag(&self, c: &C, pid: &V, key: &str) -> R<bool> {
        let p = self.obj(c, "planet", pid)?;
        let class = if p.truthy() { c.field(&p, "planet_class")? } else { V::Nil };
        let b = self.defb(c, "common/planet_classes", &class)?;
        Ok(b.truthy() && c.dfield(&b, key)?.eq_str("yes"))
    }

    /// `R.carrier_deposits(kind, id)` -> the deposit ids of a carrier (a planet's, a ship's
    /// `deposits`)
    pub fn carrier_deposits(&self, c: &C, kind: &str, id: &V) -> R<Vec<f64>> {
        let o = self.obj(c, kind, id)?;
        let l = if o.truthy() { c.field(&o, "deposits")? } else { V::Nil };
        let mut out = Vec::new();
        for t in c.list(&l)? {
            if let Some(d) = crate::world::lua_tonumber(t.as_bytes()).filter(|&n| n != NO_ID) {
                if c.obj("deposit", d)?.truthy() {
                    out.push(d);
                }
            }
        }
        Ok(out)
    }

    pub fn deposit_type(&self, c: &C, did: &V) -> R<V> {
        let d = self.obj(c, "deposit", did)?;
        if d.truthy() { c.field(&d, "type") } else { Ok(V::Nil) }
    }

    /// `R.deposit_type_field(type, key)` -> a field of the deposit type (common/deposits)
    pub fn deposit_type_field(&self, c: &C, dtype: &V, key: &str) -> R<V> {
        let b = self.defb(c, "common/deposits", dtype)?;
        if b.truthy() { c.dfield(&b, key) } else { Ok(V::Nil) }
    }

    /// `R.deposit_is_blocker(type)`: the deposit type's category (common/deposit_categories) has
    /// `blocker = yes` (CDepositCategory +0x49)
    pub fn deposit_is_blocker(&self, c: &C, dtype: &V) -> R<bool> {
        let cat = self.deposit_type_field(c, dtype, "category")?;
        let b = self.defb(c, "common/deposit_categories", &cat)?;
        Ok(b.truthy() && c.dfield(&b, "blocker")?.eq_str("yes"))
    }

    /// `R.deposit_has_resources(type)` (CDeposit::HasResources: its economic unit's resource table
    /// is not empty): the type's `resources = { produces = { ... } }` names a resource [I: produce
    /// entries with triggers are not evaluated]
    pub fn deposit_has_resources(&self, c: &C, dtype: &V) -> R<bool> {
        let res = self.deposit_type_field(c, dtype, "resources")?;
        if !res.is_block() {
            return Ok(false);
        }
        for e in c.entries(&res)? {
            if e.key_is("produces") && e.text.is_none() {
                for x in c.entries(&e.value)? {
                    if x.key.is_some() && (x.text.is_none() || x.text.as_deref().and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(1.0) != 0.0) {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// `R.deposit_produces(type, resource)`: the type's `resources = { produces = { <resource> = x
    /// } }`
    pub fn deposit_produces(&self, c: &C, dtype: &V, res: &V) -> R<bool> {
        let t = self.deposit_type_field(c, dtype, "resources")?;
        for e in c.entries(&t)? {
            if e.key_is("produces") && e.text.is_none() {
                for x in c.entries(&e.value)? {
                    if x.key.is_some() && res.eq_str(x.key.as_deref().unwrap_or_default())
                        && x.text.as_deref().and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(1.0) != 0.0
                    {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// `R.colony_field(colony, key)`
    pub fn colony_field(&self, c: &C, col: &V, key: &str) -> R<V> {
        let o = self.obj(c, "colony", col)?;
        if o.truthy() { c.field(&o, key) } else { Ok(o) }
    }

    /// `R.colony_job(colony, type)` -> the first pop job of the colony (`pop_jobs = { ids }`) of
    /// the type (CColony::AccessPopJob 0xdb0b10), or nil
    pub fn colony_job(&self, c: &C, col: &V, jtype: &V) -> R<V> {
        let o = self.obj(c, "colony", col)?;
        let l = if o.truthy() { c.field(&o, "pop_jobs")? } else { V::Nil };
        for v in c.list_nums(&l)? {
            let j = self.objn(c, "pop_job", v)?;
            if j.truthy() && c.field(&j, "type")?.lua_eq(jtype) {
                return Ok(j);
            }
        }
        Ok(V::Nil)
    }

    /// `R.colony_buildings(colony)` -> building ids of its `buildings_cache` (the buildings of its
    /// owner)
    pub fn colony_buildings(&self, c: &C, col: &V) -> R<Vec<f64>> {
        let l = self.colony_field(c, col, "buildings_cache")?;
        let mut out = Vec::new();
        for b in c.list_nums(&l)?.into_iter().flatten() {
            if c.obj("buildings", b)?.truthy() {
                out.push(b);
            }
        }
        Ok(out)
    }

    /// `R.colony_zone_buildings(colony)` -> building ids in its districts' zones (`districts` ->
    /// `zones` -> `buildings`)
    pub fn colony_zone_buildings(&self, c: &C, col: &V) -> R<Vec<f64>> {
        let mut out = Vec::new();
        let dz: Function = c.w.get("district_zones")?;
        for d in c.list_nums(&self.colony_field(c, col, "districts")?)? {
            let dob = self.objn(c, "districts", d)?;
            let zones: Table = dz.call(c.lv(&dob)?)?;
            for z in zones.sequence_values::<Value>() {
                let zo = self.objn(c, "zones", rf(&c.v(z?)))?;
                let l = if zo.truthy() { c.field(&zo, "buildings")? } else { V::Nil };
                for b in c.list(&l)? {
                    if let Some(bid) = crate::world::lua_tonumber(b.as_bytes()).filter(|&n| n != NO_ID) {
                        out.push(bid);
                    }
                }
            }
        }
        Ok(out)
    }

    pub fn building_field(&self, c: &C, bid: &V, key: &str) -> R<V> {
        let b = self.obj(c, "buildings", bid)?;
        if b.truthy() { c.field(&b, key) } else { Ok(b) }
    }

    // -----------------------------------------------------------------------------------------
    // countries, more

    /// `R.stockpile(country, resource)` (CStandardEconomyCountryModule::BuildResourceTable
    /// 0x7fe7e0): the economy module's resources, research read from tech_status.stored_techpoints
    /// (physics, society, engineering)
    pub fn stockpile(&self, c: &C, country: &V, res: &V) -> R<f64> {
        let o = self.obj(c, "country", country)?;
        if !o.truthy() {
            return Ok(0.0);
        }
        let ri = match res.text() {
            Some("physics_research") => Some(0),
            Some("society_research") => Some(1),
            Some("engineering_research") => Some(2),
            _ => None,
        };
        if let Some(ri) = ri {
            let l = c.list(&c.path(&o, &["tech_status", "stored_techpoints"])?)?;
            return Ok(l.get(ri).and_then(|t| crate::world::lua_tonumber(t.as_bytes())).unwrap_or(0.0));
        }
        let Some(r) = res.text() else {
            // (a resource that is not a string: path's nil key ends the path at the resources block)
            return Ok(0.0);
        };
        let r = r.to_string();
        Ok(c.path(&o, &["modules", "standard_economy_module", "resources", &r])?.num().unwrap_or(0.0))
    }

    /// `R.country_list(country, key)` -> the values of a list field of the country
    /// (`ascension_perks`, `traditions`, ...)
    pub fn country_list(&self, c: &C, country: &V, key: &str) -> R<Vec<Rc<str>>> {
        let o = self.obj(c, "country", country)?;
        let l = if o.truthy() { c.field(&o, key)? } else { V::Nil };
        c.list(&l)
    }

    /// `R.has_edict(country, edict)` (CHasEdictTrigger 0x197e730): `edicts = { { edict = x ... } }`,
    /// no date check
    pub fn has_edict(&self, c: &C, country: &V, edict: &V) -> R<bool> {
        let o = self.obj(c, "country", country)?;
        let l = if o.truthy() { c.field(&o, "edicts")? } else { V::Nil };
        for b in c.blocks(&l)? {
            if c.field(&b, "edict")?.lua_eq(edict) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `R.country_events(country, key)` -> the blocks of `events = { <key> = { } ... }`
    pub fn country_events(&self, c: &C, country: &V, key: &str) -> R<Vec<V>> {
        let o = self.obj(c, "country", country)?;
        let ev = if o.truthy() { c.field(&o, "events")? } else { V::Nil };
        if !ev.is_block() {
            return Ok(Vec::new());
        }
        Ok(c.fields(&ev, key)?.into_iter().filter(|v| v.is_block()).collect())
    }

    /// `R.country_type_field(country, key)` -> a field of the country's type (common/country_types)
    pub fn country_type_field(&self, c: &C, country: &V, key: &str) -> R<V> {
        let o = self.obj(c, "country", country)?;
        let t = if o.truthy() { c.field(&o, "type")? } else { V::Nil };
        let b = self.defb(c, "common/country_types", &t)?;
        if b.truthy() { c.dfield(&b, key) } else { Ok(V::Nil) }
    }

    /// `R.num_rare_techs(country)` (CNumRareTechsTrigger 0x198fe60): its technologies whose
    /// definition has `is_rare = yes`
    pub fn num_rare_techs(&self, c: &C, country: &V) -> R<f64> {
        let o = self.obj(c, "country", country)?;
        let ts = if o.truthy() { c.field(&o, "tech_status")? } else { V::Nil };
        let mut n = 0.0;
        for t in c.fields(&ts, "technology")? {
            if t.is_str() {
                let b = self.defb(c, "common/technology", &t)?;
                if b.truthy() && c.dfield(&b, "is_rare")?.eq_str("yes") {
                    n += 1.0;
                }
            }
        }
        Ok(n)
    }

    /// the galactic community (`galactic_community = { members leader empire passed ... }` in the
    /// save's top level; absent fields: no community)
    pub fn galactic_community(&self, c: &C) -> R<V> {
        let gc = c.meta("galactic_community")?;
        Ok(if gc.is_block() { gc } else { V::Nil })
    }

    /// `R.gc_member(country)`: in `galactic_community.members`
    pub fn gc_member(&self, c: &C, country: &V) -> R<bool> {
        let gc = self.galactic_community(c)?;
        let l = if gc.truthy() { c.field(&gc, "members")? } else { V::Nil };
        Ok(c.list_nums(&l)?.into_iter().any(|v| num_eq(v, country)))
    }

    /// `R.gc_leader()` -> the community's `leader` and whether it is an empire (`empire = yes`)
    pub fn gc_leader(&self, c: &C) -> R<(V, bool)> {
        let gc = self.galactic_community(c)?;
        if !gc.truthy() {
            return Ok((V::Nil, false));
        }
        Ok((some(rf(&c.field(&gc, "leader")?)), c.field(&gc, "empire")?.eq_str("yes")))
    }

    // -----------------------------------------------------------------------------------------
    // plain field readers

    /// `R.<kind>_field(id, key)`: `obj and world.field(obj, key)`
    pub fn object_field(&self, c: &C, kind: &str, id: &V, key: &str) -> R<V> {
        let o = self.obj(c, kind, id)?;
        if o.truthy() { c.field(&o, key) } else { Ok(o) }
    }

    /// `R.planet_owner(planet)` -> its `owner`, or nil
    pub fn planet_owner(&self, c: &C, pid: &V) -> R<V> {
        Ok(some(rf(&self.object_field(c, "planet", pid, "owner")?)))
    }

    /// `R.level_field(level, key)` -> a field of a starbase level (common/starbase_levels)
    pub fn level_field(&self, c: &C, level: &V, key: &str) -> R<V> {
        let b = self.defb(c, "common/starbase_levels", level)?;
        if b.truthy() { c.dfield(&b, key) } else { Ok(V::Nil) }
    }

    /// `R.ship_size_prerequisites(size)` -> the technologies of its `prerequisites = { ... }`
    pub fn ship_size_prerequisites(&self, c: &C, size: &V) -> R<Vec<V>> {
        let p = self.ship_size_field(c, size, "prerequisites")?;
        if !p.is_block() {
            return Ok(Vec::new());
        }
        Ok(c.entries(&p)?.into_iter().filter(|e| e.key.is_none()).filter_map(|e| e.text.map(V::Str)).collect())
    }

    /// `R.country_type_flag(country, ...)` -> a field of the country's type, along a path of
    /// blocks (`faction`, `primitive`: the primitive setting, SCountryInstanceProperties IsPrimitive
    /// [I])
    pub fn country_type_flag(&self, c: &C, country: &V, keys: &[V]) -> R<V> {
        let o = self.obj(c, "country", country)?;
        let t = if o.truthy() { c.field(&o, "type")? } else { V::Nil };
        let mut v = self.defb(c, "common/country_types", &t)?;
        for k in keys {
            if !v.is_block() {
                return Ok(V::Nil);
            }
            v = match k.text() {
                Some(k) => c.dfield(&v, k)?,
                None => V::Nil,
            };
        }
        Ok(v)
    }

    /// `R.tradition_of(key)` -> the tradition and the swap (nil) a key names: a tradition
    /// (common/traditions key), or a tradition swap's `name` (its tradition, and the swap name)
    pub fn tradition_of(&self, c: &C, key: &V) -> R<(V, V)> {
        if self.has_def(c, "common/traditions", key)? {
            return Ok((key.clone(), V::Nil));
        }
        if self.swaps_by_name.borrow().is_none() {
            let mut m = HashMap::new();
            for (tname, d) in c.def_folder("common/traditions")? {
                let b = c.get(&d, "block")?;
                for e in c.entries(&b)? {
                    if e.key_is("tradition_swap") && e.text.is_none() {
                        if let V::Str(n) = c.dfield(&e.value, "name")? {
                            m.insert(n.to_string(), tname.clone());
                        }
                    }
                }
            }
            *self.swaps_by_name.borrow_mut() = Some(m);
        }
        let t = match key.text() {
            Some(k) => self.swaps_by_name.borrow().as_ref().and_then(|m| m.get(k).cloned()),
            None => None,
        };
        Ok(match t {
            Some(t) => (V::Str(t), key.clone()),
            None => (V::Nil, V::Nil),
        })
    }

    /// `R.tradition_swaps(tradition)` -> { { name, trigger, inherit_effects } } in definition order
    pub fn tradition_swaps(&self, c: &C, trad: &V) -> R<Vec<(V, V, bool)>> {
        let b = self.defb(c, "common/traditions", trad)?;
        let mut out = Vec::new();
        for e in c.entries(&b)? {
            if e.key_is("tradition_swap") && e.text.is_none() {
                let trig = c.dfield(&e.value, "trigger")?;
                out.push((
                    c.dfield(&e.value, "name")?,
                    if trig.is_block() { trig } else { V::Nil },
                    c.dfield(&e.value, "inherit_effects")?.eq_str("yes"),
                ));
            }
        }
        Ok(out)
    }

    /// `R.federation_field(federation, key)` -> a field of its `federation_progression`
    pub fn federation_field(&self, c: &C, fid: &V, key: &str) -> R<V> {
        let f = self.obj(c, "federation", fid)?;
        let p = if f.truthy() { c.field(&f, "federation_progression")? } else { V::Nil };
        if p.is_block() { c.field(&p, key) } else { Ok(V::Nil) }
    }

    /// `R.has_ethic(kind, id, ethic)`: a pop group's `ethos = { ethics = { ... } }` has it
    /// (CPopGroup::HasEthic 0x51a480: presence in the list); a leader's background `ethic` is it
    pub fn has_ethic(&self, c: &C, kind: &str, id: &V, ethic: &V) -> R<bool> {
        let o = self.obj(c, kind, id)?;
        if !o.truthy() {
            return Ok(false);
        }
        if kind == "leader" {
            return Ok(c.field(&o, "ethic")?.lua_eq(ethic));
        }
        let ethos = c.field(&o, "ethos")?;
        let l = if ethos.is_block() { c.field(&ethos, "ethics")? } else { V::Nil };
        if c.list(&l)?.iter().any(|v| ethic.eq_str(v)) {
            return Ok(true);
        }
        if ethos.is_block() {
            for b in c.fields(&ethos, "ethic")? {
                if b.lua_eq(ethic) || (b.is_block() && c.field(&b, "ethic")?.lua_eq(ethic)) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// `R.spy_network_owner(network)` -> its `owner`
    pub fn spy_network_owner(&self, c: &C, nid: &V) -> R<V> {
        let n = self.obj(c, "spy_network", nid)?;
        Ok(if n.truthy() { some(rf(&c.field(&n, "owner")?)) } else { V::Nil })
    }

    /// `R.country_spy_networks(country)` -> its `espionage_manager = { spy_networks = { ... } }`
    pub fn country_spy_networks(&self, c: &C, country: &V) -> R<Vec<f64>> {
        let o = self.obj(c, "country", country)?;
        let l = if o.truthy() { c.path(&o, &["espionage_manager", "spy_networks"])? } else { V::Nil };
        let mut out = Vec::new();
        for t in c.list(&l)? {
            if let Some(n) = crate::world::lua_tonumber(t.as_bytes()).filter(|&n| n != NO_ID) {
                if c.obj("spy_network", n)?.truthy() {
                    out.push(n);
                }
            }
        }
        Ok(out)
    }

    /// `R.last_jump_origin(fleet)` -> the system its last FTL jump left (`movement_manager = {
    /// last_ftl_jump = { from = { origin } } }`), or nil
    pub fn last_jump_origin(&self, c: &C, fid: &V) -> R<V> {
        let f = self.obj(c, "fleet", fid)?;
        let from = if f.truthy() { c.path(&f, &["movement_manager", "last_ftl_jump", "from"])? } else { V::Nil };
        Ok(if from.is_block() { some(rf(&c.field(&from, "origin")?)) } else { V::Nil })
    }

    /// `R.site_system(site)` -> the system of the archaeological site's location
    pub fn site_system(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "archaeological_site", sid)?;
        let loc = if s.truthy() { c.field(&s, "location")? } else { V::Nil };
        if !loc.is_block() {
            return Ok(V::Nil);
        }
        let kind = match c.field(&loc, "type")?.num() {
            Some(t) if t == 0.0 => "ship",
            Some(t) if t == 2.0 => "planet",
            Some(t) if t == 3.0 => "fleet",
            Some(t) if t == 4.0 => "system",
            Some(t) if t == 6.0 => "megastructure",
            _ => return Ok(V::Nil),
        };
        let id = some(c.field(&loc, "id")?.num());
        let r = self.system_of(c, kind, &id)?;
        Ok(if r.truthy() { r } else { V::Nil })
    }

    /// `R.is_active_resolution(type, can_be_active)` (CGalacticCommunity::IsResolutionActive
    /// 0x62bc10): the community's `passed` resolutions from the newest: the type -> its
    /// can_be_active trigger (with the proposer and target, can_be_active(block, proposer,
    /// target)), none -> true; a newer one of the same category that does not allow several active
    /// ones -> false. The resolutions are read from the `resolutions` store [I: the saves have no
    /// community to show it]
    pub fn is_active_resolution(&self, c: &C, rtype: &V, can_be_active: &Value) -> R<V> {
        let gc = self.galactic_community(c)?;
        let passed = if gc.truthy() { c.list(&c.field(&gc, "passed")?)? } else { Vec::new() };
        let def = self.defb(c, "common/resolutions", rtype)?;
        let cat = if def.truthy() { c.dfield(&def, "category")? } else { V::Nil };
        for p in passed.iter().rev() {
            let res = self.objn(c, "resolutions", crate::world::lua_tonumber(p.as_bytes()))?;
            let t = if res.truthy() { c.field(&res, "type")? } else { V::Nil };
            if t.lua_eq(rtype) {
                let cba = if def.truthy() { c.dfield(&def, "can_be_active")? } else { V::Nil };
                if !cba.is_block() {
                    return Ok(V::Bool(true));
                }
                let Value::Function(f) = can_be_active else {
                    return err(format!("attempt to call local 'can_be_active' (a {} value)", can_be_active.type_name()));
                };
                let r: Value = f.call((c.lv(&cba)?, c.lv(&some(rf(&c.field(&res, "country")?)))?, c.lv(&some(rf(&c.field(&res, "target")?)))?))?;
                return Ok(c.v(r));
            }
            let d2 = if t.truthy() { self.defb(c, "common/resolutions", &t)? } else { V::Nil };
            if cat.truthy() && d2.truthy() && c.dfield(&d2, "category")?.lua_eq(&cat) {
                let cd = self.defb(c, "common/resolution_categories", &cat)?;
                if !(cd.truthy() && c.dfield(&cd, "multiple_active_resolutions")?.eq_str("yes")) {
                    return Ok(V::Bool(false));
                }
            }
        }
        Ok(V::Bool(false))
    }

    // -----------------------------------------------------------------------------------------
    // situations, federations, galaxy settings, factions, technologies

    /// `R.situation_stage_key(situation)` -> the key of its current stage: `stage = <index>`
    /// (0-based) into its type's `stages = { <key> = { } ... }` (common/situations, definition
    /// order)
    pub fn situation_stage_key(&self, c: &C, sid: &V) -> R<V> {
        let s = self.obj(c, "situation", sid)?;
        let t = if s.truthy() { c.field(&s, "type")? } else { V::Nil };
        let d = self.defb(c, "common/situations", &t)?;
        let stages = if d.truthy() { c.dfield(&d, "stages")? } else { V::Nil };
        let i = if s.truthy() { c.field(&s, "stage")?.num() } else { None };
        let Some(i) = i else { return Ok(V::Nil) };
        if !stages.is_block() {
            return Ok(V::Nil);
        }
        let mut n = 0.0;
        for e in c.entries(&stages)? {
            if e.key.is_some() && e.text.is_none() {
                if n == i {
                    return Ok(e.key.map_or(V::Nil, V::Str));
                }
                n += 1.0;
            }
        }
        Ok(V::Nil)
    }

    /// `R.situation_has_approach(type, key)`: the situation type has an approach of that key
    pub fn situation_has_approach(&self, c: &C, stype: &V, key: &V) -> R<bool> {
        let d = self.defb(c, "common/situations", stype)?;
        let ap = if d.truthy() { c.dfield(&d, "approaches")? } else { V::Nil };
        for e in c.entries(&ap)? {
            if e.key.is_some() && e.text.is_none() {
                let k = e.key.clone().map_or(V::Nil, V::Str);
                let name = c.dfield(&e.value, "name")?;
                let name = if name.truthy() { name } else { k.clone() };
                if name.lua_eq(key) || k.lua_eq(key) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// `R.federation_laws(federation)` -> { [category] = law } of `federation_progression = { laws
    /// = { <category> = <law> } }` (later entries of a category win, as the table's assignment)
    pub fn federation_laws(&self, c: &C, fid: &V) -> R<Vec<(Rc<str>, Rc<str>)>> {
        let f = self.obj(c, "federation", fid)?;
        let l = if f.truthy() { c.path(&f, &["federation_progression", "laws"])? } else { V::Nil };
        Ok(c.entries(&l)?.into_iter().filter_map(|e| Some((e.key?, e.text?))).collect())
    }

    /// `R.federation_perks(federation)` -> the types of its `federation_progression = { perks = {
    /// { level type } } }`
    pub fn federation_perks(&self, c: &C, fid: &V) -> R<Vec<V>> {
        let f = self.obj(c, "federation", fid)?;
        let l = if f.truthy() { c.path(&f, &["federation_progression", "perks"])? } else { V::Nil };
        let mut out = Vec::new();
        for b in c.blocks(&l)? {
            let t = c.field(&b, "type")?;
            if t.truthy() {
                out.push(t);
            }
        }
        Ok(out)
    }

    /// `R.galaxy_field(key)` -> a field of the save's `galaxy = { ... }` (the galaxy setup)
    pub fn galaxy_field(&self, c: &C, key: &str) -> R<V> {
        let g = c.meta("galaxy")?;
        if g.is_block() { c.field(&g, key) } else { Ok(V::Nil) }
    }

    /// `R.pop_factions(country)` -> the pop faction ids of the country (`pop_factions` store,
    /// `country`)
    pub fn pop_factions(&self, c: &C, country: &V) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for id in c.all("pop_factions")? {
            let o = c.obj("pop_factions", id)?;
            if num_eq(c.field(&o, "country")?.num(), country) {
                out.push(id);
            }
        }
        Ok(out)
    }

    /// `R.tech_area(tech)` -> its `area` (common/technology)
    pub fn tech_area(&self, c: &C, tech: &V) -> R<V> {
        let b = self.defb(c, "common/technology", tech)?;
        if b.truthy() { c.dfield(&b, "area") } else { Ok(V::Nil) }
    }

    /// `R.tech_alternatives(country, area)` -> the technologies offered in that area (`tech_status
    /// = { alternatives = { physics = { ... } society = { ... } engineering = { ... } } }`)
    pub fn tech_alternatives(&self, c: &C, country: &V, area: &V) -> R<Vec<Rc<str>>> {
        let o = self.obj(c, "country", country)?;
        let alt = if o.truthy() { c.path(&o, &["tech_status", "alternatives"])? } else { V::Nil };
        let a = match (alt.is_block(), area.text()) {
            (true, Some(k)) => c.field(&alt, k)?,
            _ => V::Nil,
        };
        c.list(&a)
    }

    /// `R.tradition_category(tradition)` -> the tradition category (common/tradition_categories)
    /// that lists the tradition (its `traditions`, `adoption_bonus` or `finish_bonus`)
    pub fn tradition_category(&self, c: &C, trad: &V) -> R<V> {
        if self.trad_cat.borrow().is_none() {
            let mut m: HashMap<String, Rc<str>> = HashMap::new();
            for (cname, d) in c.def_folder("common/tradition_categories")? {
                let b = c.get(&d, "block")?;
                let l = c.dfield(&b, "traditions")?;
                for e in c.entries(&l)? {
                    if e.key.is_none() {
                        if let Some(t) = e.text {
                            m.insert(t.to_string(), cname.clone());
                        }
                    }
                }
                for k in ["adoption_bonus", "finish_bonus"] {
                    if let V::Str(v) = c.dfield(&b, k)? {
                        m.insert(v.to_string(), cname.clone());
                    }
                }
            }
            *self.trad_cat.borrow_mut() = Some(m);
        }
        Ok(match trad.text() {
            Some(t) => self.trad_cat.borrow().as_ref().and_then(|m| m.get(t).cloned()).map_or(V::Nil, V::Str),
            None => V::Nil,
        })
    }

    /// `R.player_events()` -> the save's open player events (`player_event = { id event scope
    /// country }`)
    pub fn player_events(&self, c: &C) -> R<Vec<V>> {
        let tree = c.wget("tree")?;
        Ok(c.entries(&tree)?.into_iter().filter(|e| e.key_is("player_event") && e.text.is_none()).map(|e| e.value).collect())
    }

    /// `R.leader_traits(leader)` -> its `traits` values
    pub fn leader_traits(&self, c: &C, lid: &V) -> R<Vec<V>> {
        let l = self.obj(c, "leader", lid)?;
        if !l.truthy() {
            return Ok(Vec::new());
        }
        Ok(c.fields(&l, "traits")?.into_iter().filter(|v| v.is_str()).collect())
    }

    /// `R.species_traits(species)` -> its `traits = { trait = "x" ... }`
    pub fn species_traits(&self, c: &C, sid: &V) -> R<Vec<V>> {
        let s = self.obj(c, "species", sid)?;
        let t = if s.truthy() { c.field(&s, "traits")? } else { V::Nil };
        if !t.is_block() {
            return Ok(Vec::new());
        }
        Ok(c.fields(&t, "trait")?.into_iter().filter(|v| v.is_str()).collect())
    }

    pub fn trait_field(&self, c: &C, tr: &V, key: &str) -> R<V> {
        let b = self.defb(c, "common/traits", tr)?;
        if b.truthy() { c.dfield(&b, key) } else { Ok(V::Nil) }
    }

    /// `R.ideal_planet_class(species)` -> the ideal_planet_class of the first of its traits that has
    /// one
    pub fn ideal_planet_class(&self, c: &C, sid: &V) -> R<V> {
        for t in self.species_traits(c, sid)? {
            let cl = self.trait_field(c, &t, "ideal_planet_class")?;
            if cl.is_str() {
                return Ok(cl);
            }
        }
        Ok(V::Nil)
    }

    /// `R.planet_class_field(planet, key)` -> a field of the planet's class (common/planet_classes)
    pub fn planet_class_field(&self, c: &C, pid: &V, key: &str) -> R<V> {
        let p = self.obj(c, "planet", pid)?;
        let class = if p.truthy() { c.field(&p, "planet_class")? } else { V::Nil };
        let b = self.defb(c, "common/planet_classes", &class)?;
        if b.truthy() { c.dfield(&b, key) } else { Ok(V::Nil) }
    }

    /// `R.orbital_station_class(planet)` -> the ship_class of the planet's orbital station fleet
    /// (`shipclass_orbital_station = <fleet>`), or nil without one
    pub fn orbital_station_class(&self, c: &C, pid: &V) -> R<V> {
        let f = rf(&self.object_field(c, "planet", pid, "shipclass_orbital_station")?);
        let Some(f) = f else { return Ok(V::Nil) };
        if !c.obj("fleet", f)?.truthy() {
            return Ok(V::Nil);
        }
        let cl = self.object_field(c, "fleet", &V::Num(f), "ship_class")?;
        Ok(if cl.truthy() { cl } else { V::s("shipclass_military") })
    }

    /// `R.ai_strategy_count(country, type)` -> the entries of that STRATEGIC_DATA_TYPES list in the
    /// country's `ai = { strategy = { id target value type } }` (CAIStrategicBase::GetStrategy; the
    /// lists engine.ai.strategy keeps: built again monthly for the types it ports, kept as saved
    /// for the others)
    pub fn ai_strategy_count(&self, c: &C, country: &V, stype: &V) -> R<f64> {
        let o = self.obj(c, "country", country)?;
        let ai = if o.truthy() { c.field(&o, "ai")? } else { V::Nil };
        let mut n = 0.0;
        if ai.is_block() {
            for s in c.fields(&ai, "strategy")? {
                if s.is_block() && num_eq(c.field(&s, "type")?.num(), stype) {
                    n += 1.0;
                }
            }
        }
        Ok(n)
    }

    // -----------------------------------------------------------------------------------------
    // spatial objects and sites

    /// `R.site_at(kind, id)` -> the archaeological site at the scope's spatial object
    /// (CArchaeologicalSiteManager::GetSiteFromLocation 0x964de0; a system's: its star; a
    /// starbase's: its station ship), or nil. The ESpatialObjectType of a scope kind (a site's
    /// `location = { type id }`): ship 0, ambient_object 1, planet 2, fleet 3, megastructure 6
    pub fn site_at(&self, c: &C, kind: &str, id: &V) -> R<V> {
        if kind == "archaeological_site" {
            return Ok(if self.obj(c, "archaeological_site", id)?.truthy() { id.clone() } else { V::Nil });
        }
        let (kind, id): (V, V) = match kind {
            "system" => (V::s("planet"), self.star_planet(c, id)?),
            "starbase" => {
                let sb = self.obj(c, "starbase", id)?;
                (V::s("ship"), if sb.truthy() { some(rf(&c.field(&sb, "station")?)) } else { sb })
            }
            "colony" => self.carrier_of(c, "colony", id)?,
            k => (V::s(k), id.clone()),
        };
        let t = match kind.text() {
            Some("ship") => 0.0,
            Some("ambient_object") => 1.0,
            Some("planet") => 2.0,
            Some("fleet") => 3.0,
            Some("megastructure") => 6.0,
            _ => return Ok(V::Nil),
        };
        if !id.truthy() {
            return Ok(V::Nil);
        }
        for sid in c.all("archaeological_site")? {
            let o = c.obj("archaeological_site", sid)?;
            let loc = c.field(&o, "location")?;
            if loc.is_block() && c.field(&loc, "type")?.num() == Some(t) && num_eq(c.field(&loc, "id")?.num(), &id) {
                return Ok(V::Num(sid));
            }
        }
        Ok(V::Nil)
    }
}

/// `tonumber(x) == id` as the Lua compares them (a nil number equals nothing; a number equals a
/// number of the same value)
pub fn num_eq(x: Option<f64>, id: &V) -> bool {
    match (x, id) {
        (Some(a), V::Num(b)) => a == *b,
        _ => false,
    }
}

/// `math.min(a, b)` (LuaJIT: the first when they compare equal or one is NaN)
fn lua_min(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// `table.sort` of definitions by file, then line (`a.file < b.file`, then `a.line < b.line`):
/// LuaJIT's sort, so ties land where the Lua's would.
pub fn sort_by_file_line<T: Clone>(l: &mut Vec<T>, key: impl Fn(&T) -> (&Vec<u8>, f64)) {
    let _ = stellar_luasort::sort_by(l, |a, b| {
        let (fa, la) = key(a);
        let (fb, lb) = key(b);
        if fa != fb {
            return fa < fb;
        }
        la < lb
    });
}

// ---------------------------------------------------------------------------------------------
// the Lua module

fn ids(lua: &Lua, l: &[f64]) -> R<Value> {
    Ok(Value::Table(lua.create_sequence_from(l.iter().copied())?))
}

fn nids(lua: &Lua, l: &[Option<f64>]) -> R<Value> {
    // (`out[#out + 1] = tonumber(v)`: a nil leaves no hole; the next takes its place)
    Ok(Value::Table(lua.create_sequence_from(l.iter().flatten().copied())?))
}

fn vals(c: &C, l: &[V]) -> R<Value> {
    let t = c.lua.create_table_with_capacity(l.len(), 0)?;
    let mut n = 0;
    for v in l {
        let x = c.lv(v)?;
        if x != Value::Nil {
            n += 1;
            t.raw_set(n, x)?;
        }
    }
    Ok(Value::Table(t))
}

fn texts(lua: &Lua, l: &[Rc<str>]) -> R<Value> {
    let t = lua.create_table_with_capacity(l.len(), 0)?;
    for (i, s) in l.iter().enumerate() {
        t.raw_set(i + 1, lua.create_string(s.as_bytes())?)?;
    }
    Ok(Value::Table(t))
}

/// A string argument as the readers use it (a key into a table: a number keeps its text).
fn key_arg(c: &C, v: &Value) -> R<String> {
    match c.v(v.clone()) {
        V::Str(s) => Ok(s.to_string()),
        V::Num(n) => Ok(crate::world::lua_tostring(n)),
        other => err(format!("engine.script.runtime: a key is a string, not a {}", super::lw::vtype(&other))),
    }
}

/// A kind argument (`kind == "system"`: a string; anything else matches no kind).
fn kind_arg(c: &C, v: &Value) -> String {
    match c.v(v.clone()) {
        V::Str(s) => s.to_string(),
        _ => "\u{0}".to_string(),
    }
}

macro_rules! def {
    ($m:expr, $lua:ident, $lw:expr, $rt:expr, $name:literal, |$c:ident, $a:ident, $r:ident| $body:expr) => {{
        let lw = $lw.clone();
        let rt = $rt.clone();
        $m.set(
            $name,
            $lua.create_function(move |$lua, $a: MultiValue| {
                let $c = lw.cx($lua)?;
                let _ = &rt;
                #[allow(unused_variables)]
                let $r: &Rt = &rt;
                $body
            })?,
        )?;
    }};
}

/// The Lua module (`engine.script.runtime`).
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let rt = Rc::new(Rt::default());
    let m = lua.create_table()?;
    // the stores the script layer names by kind that engine.world does not name yet
    {
        let c = lw.cx(lua)?;
        let kinds: Table = c.w.get("KINDS")?;
        for (k, v) in [
            ("cosmic_storm", "storms"),
            ("council_position", "council_positions"),
            ("colony", "colony"),
            ("spy_network", "spy_networks"),
            ("archaeological_site", "sites"),
            ("natural_wormhole", "natural_wormholes"),
            ("bypass", "bypasses"),
        ] {
            if matches!(kinds.raw_get::<Value>(k)?, Value::Nil | Value::Boolean(false)) {
                kinds.raw_set(k, v)?;
            }
        }
    }
    m.set("defs", lua.create_function(|lua, ()| {
        let require: Function = lua.globals().get("require")?;
        require.call::<Value>("engine.defs")
    })?)?;
    def!(m, lua, lw, rt, "ref", |c, a, r| Ok(one(c.lv(&some(rf(&c.v(arg(&a, 0)))))?)));
    def!(m, lua, lw, rt, "obj", |c, a, r| {
        let id = c.v(arg(&a, 1));
        // (`id and world.object(kind, id)`)
        if !id.truthy() {
            return Ok(one(c.lv(&id)?));
        }
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(c.lv(&r.obj(&c, &kind, &id)?)?))
    });
    def!(m, lua, lw, rt, "list_has", |c, a, r| Ok(one(Value::Boolean(r.list_has(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "system_of", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(c.lv(&r.system_of(&c, &kind, &c.v(arg(&a, 1)))?)?))
    });
    def!(m, lua, lw, rt, "colony_of", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(c.lv(&r.colony_of(&c, &kind, &c.v(arg(&a, 1)))?)?))
    });
    def!(m, lua, lw, rt, "carrier_of", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        let (k, id) = r.carrier_of(&c, &kind, &c.v(arg(&a, 1)))?;
        if k.is_nil() && kind != "planet" && kind != "ship" {
            return Ok(one(Value::Nil));
        }
        Ok(MultiValue::from_vec(vec![c.lv(&k)?, c.lv(&id)?]))
    });
    def!(m, lua, lw, rt, "exists", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(Value::Boolean(r.exists(&c, &kind, &c.v(arg(&a, 1)))?)))
    });
    def!(m, lua, lw, rt, "fleet_ships", |c, a, r| Ok(one(nids(&c.lua, &r.fleet_ships(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "design_stage", |c, a, r| Ok(one(c.lv(&r.design_stage(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?)?)));
    def!(m, lua, lw, rt, "ship_size_of", |c, a, r| Ok(one(c.lv(&r.ship_size_of(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "ship_size_flag", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(Value::Boolean(r.ship_size_flag(&c, &c.v(arg(&a, 0)), &key)?)))
    });
    def!(m, lua, lw, rt, "storm_of_system", |c, a, r| Ok(one(c.lv(&r.storm_of_system(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "storm_type", |c, a, r| Ok(one(c.lv(&r.storm_type(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "megastructures_of", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(match r.megastructures_of(&c, &kind, &c.v(arg(&a, 1)))? {
            Some(l) => nids(&c.lua, &l)?,
            None => Value::Nil,
        }))
    });
    def!(m, lua, lw, rt, "megastructure_type", |c, a, r| Ok(one(c.lv(&r.megastructure_type(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "country_setting", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(Value::Boolean(r.country_setting(&c, &c.v(arg(&a, 0)), &key)?)))
    });
    def!(m, lua, lw, rt, "covenant_patron", |c, a, r| Ok(one(c.lv(&r.covenant_patron(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "crisis_levels", |c, a, r| Ok(one(vals(&c, &r.crisis_levels(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "level_of_size", |c, a, r| Ok(one(c.lv(&r.level_of_size(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "next_level", |c, a, r| Ok(one(c.lv(&r.next_level(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "level_reaches", |c, a, r| Ok(one(Value::Boolean(r.level_reaches(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "starbase_level", |c, a, r| Ok(one(c.lv(&r.starbase_level(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "council_positions_of", |c, a, r| Ok(one(nids(&c.lua, &r.council_positions_of(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "council_position_of_leader", |c, a, r| Ok(one(c.lv(&r.council_position_of_leader(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "is_councilor", |c, a, r| Ok(one(Value::Boolean(r.is_councilor(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "is_sector_capital", |c, a, r| Ok(one(Value::Boolean(r.is_sector_capital(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "fleet_owner", |c, a, r| Ok(one(c.lv(&r.fleet_owner(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "ship_fleet", |c, a, r| Ok(one(c.lv(&r.ship_fleet(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "ship_size_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.ship_size_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "ship_alive", |c, a, r| Ok(one(Value::Boolean(r.ship_alive(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "fleet_order_names", |c, a, r| Ok(one(vals(&c, &r.fleet_order_names(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "fleet_property", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(Value::Boolean(r.fleet_property(&c, &c.v(arg(&a, 0)), &key)?)))
    });
    def!(m, lua, lw, rt, "owned_fleet_entries", |c, a, r| Ok(one(vals(&c, &r.owned_fleet_entries(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "owned_fleets", |c, a, r| Ok(one(ids(lua, &r.owned_fleets(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "controlled_fleets", |c, a, r| Ok(one(ids(lua, &r.controlled_fleets(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "alive_ships", |c, a, r| {
        let fleets: Vec<V> = match arg(&a, 0) {
            Value::Table(t) => t.sequence_values::<Value>().map(|v| v.map(|v| c.v(v))).collect::<R<_>>()?,
            other => return err(format!("bad argument #1 to 'ipairs' (table expected, got {})", other.type_name())),
        };
        Ok(one(nids(&c.lua, &r.alive_ships(&c, &fleets)?)?))
    });
    def!(m, lua, lw, rt, "primary_starbase", |c, a, r| Ok(one(c.lv(&r.primary_starbase(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "starbase_owner", |c, a, r| Ok(one(c.lv(&r.starbase_owner(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "system_owner", |c, a, r| Ok(one(c.lv(&r.system_owner(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "hyperlanes", |c, a, r| Ok(one(ids(lua, &r.hyperlanes(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "system_list", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(ids(lua, &r.system_list(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "star_planet", |c, a, r| Ok(one(c.lv(&r.star_planet(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "capital_system", |c, a, r| Ok(one(c.lv(&r.capital_system(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "starbase_items", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(vals(&c, &r.starbase_items(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "starbase_of_station", |c, a, r| Ok(one(c.lv(&r.starbase_of_station(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "construction_items", |c, _a, r| Ok(one(Value::Table(r.construction_items(&c)?))));
    def!(m, lua, lw, rt, "has_queued_upgrade", |c, a, r| Ok(one(Value::Boolean(r.has_queued_upgrade(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "country_starbases", |c, a, r| Ok(one(ids(lua, &r.country_starbases(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "define", |c, a, r| {
        let g = key_arg(&c, &arg(&a, 0))?;
        let k = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.define(&c, &g, &k, c.v(arg(&a, 2)))?)?))
    });
    def!(m, lua, lw, rt, "starbase_capacity_used", |c, a, r| Ok(one(Value::Number(r.starbase_capacity_used(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "starbase_capacity", |c, a, r| Ok(one(Value::Number(r.starbase_capacity(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "upgrading_outposts", |c, a, r| Ok(one(Value::Number(r.upgrading_outposts(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "planet_class_flag", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(Value::Boolean(r.planet_class_flag(&c, &c.v(arg(&a, 0)), &key)?)))
    });
    def!(m, lua, lw, rt, "carrier_deposits", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(ids(lua, &r.carrier_deposits(&c, &kind, &c.v(arg(&a, 1)))?)?))
    });
    def!(m, lua, lw, rt, "deposit_type", |c, a, r| Ok(one(c.lv(&r.deposit_type(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "deposit_type_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.deposit_type_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "deposit_is_blocker", |c, a, r| Ok(one(Value::Boolean(r.deposit_is_blocker(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "deposit_has_resources", |c, a, r| Ok(one(Value::Boolean(r.deposit_has_resources(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "deposit_produces", |c, a, r| Ok(one(Value::Boolean(r.deposit_produces(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "colony_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.colony_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "colony_job", |c, a, r| Ok(one(c.lv(&r.colony_job(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?)?)));
    def!(m, lua, lw, rt, "colony_buildings", |c, a, r| Ok(one(ids(lua, &r.colony_buildings(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "colony_zone_buildings", |c, a, r| Ok(one(ids(lua, &r.colony_zone_buildings(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "building_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.building_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "stockpile", |c, a, r| Ok(one(Value::Number(r.stockpile(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "country_list", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(texts(lua, &r.country_list(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "has_edict", |c, a, r| Ok(one(Value::Boolean(r.has_edict(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "country_events", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(vals(&c, &r.country_events(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "country_type_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.country_type_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "num_rare_techs", |c, a, r| Ok(one(Value::Number(r.num_rare_techs(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "galactic_community", |c, _a, r| Ok(one(c.lv(&r.galactic_community(&c)?)?)));
    def!(m, lua, lw, rt, "gc_member", |c, a, r| Ok(one(Value::Boolean(r.gc_member(&c, &c.v(arg(&a, 0)))?))));
    def!(m, lua, lw, rt, "gc_leader", |c, _a, r| {
        let (l, e) = r.gc_leader(&c)?;
        Ok(MultiValue::from_vec(vec![c.lv(&l)?, Value::Boolean(e)]))
    });
    m.set("all", lua.create_function({
        let lw = lw.clone();
        move |lua, kind: Value| {
            let c = lw.cx(lua)?;
            let f: Function = c.w.get("all")?;
            f.call::<Value>(kind)
        }
    })?)?;
    for (name, kind) in [
        ("country_field", "country"),
        ("planet_field", "planet"),
        ("system_field", "system"),
        ("starbase_field", "starbase"),
        ("fleet_field", "fleet"),
        ("ship_field", "ship"),
        ("situation_field", "situation"),
        ("leader_field", "leader"),
    ] {
        let lw = lw.clone();
        let rt = rt.clone();
        m.set(
            name,
            lua.create_function(move |lua, a: MultiValue| {
                let c = lw.cx(lua)?;
                let key = key_arg(&c, &arg(&a, 1))?;
                Ok(one(c.lv(&rt.object_field(&c, kind, &c.v(arg(&a, 0)), &key)?)?))
            })?,
        )?;
    }
    def!(m, lua, lw, rt, "planet_owner", |c, a, r| Ok(one(c.lv(&r.planet_owner(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "level_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.level_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "ship_size_prerequisites", |c, a, r| Ok(one(vals(&c, &r.ship_size_prerequisites(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "country_type_flag", |c, a, r| {
        let keys: Vec<V> = a.iter().skip(1).map(|v| c.v(v.clone())).collect();
        // (ipairs over the keys: a nil key ends them)
        let n = keys.iter().position(|k| k.is_nil()).unwrap_or(keys.len());
        Ok(one(c.lv(&r.country_type_flag(&c, &c.v(arg(&a, 0)), &keys[..n])?)?))
    });
    def!(m, lua, lw, rt, "tradition_of", |c, a, r| {
        let (t, s) = r.tradition_of(&c, &c.v(arg(&a, 0)))?;
        Ok(MultiValue::from_vec(vec![c.lv(&t)?, c.lv(&s)?]))
    });
    def!(m, lua, lw, rt, "tradition_swaps", |c, a, r| {
        let out = lua.create_table()?;
        for (i, (name, trig, inh)) in r.tradition_swaps(&c, &c.v(arg(&a, 0)))?.into_iter().enumerate() {
            let t = lua.create_table()?;
            t.raw_set("name", c.lv(&name)?)?;
            t.raw_set("trigger", c.lv(&trig)?)?;
            t.raw_set("inherit_effects", inh)?;
            out.raw_set(i + 1, t)?;
        }
        Ok(one(Value::Table(out)))
    });
    def!(m, lua, lw, rt, "federation_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.federation_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "has_ethic", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(Value::Boolean(r.has_ethic(&c, &kind, &c.v(arg(&a, 1)), &c.v(arg(&a, 2)))?)))
    });
    def!(m, lua, lw, rt, "spy_network_owner", |c, a, r| Ok(one(c.lv(&r.spy_network_owner(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "country_spy_networks", |c, a, r| Ok(one(ids(lua, &r.country_spy_networks(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "last_jump_origin", |c, a, r| Ok(one(c.lv(&r.last_jump_origin(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "site_system", |c, a, r| Ok(one(c.lv(&r.site_system(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "is_active_resolution", |c, a, r| Ok(one(c.lv(&r.is_active_resolution(&c, &c.v(arg(&a, 0)), &arg(&a, 1))?)?)));
    def!(m, lua, lw, rt, "situation_stage_key", |c, a, r| Ok(one(c.lv(&r.situation_stage_key(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "situation_has_approach", |c, a, r| Ok(one(Value::Boolean(r.situation_has_approach(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "federation_laws", |c, a, r| {
        let t = lua.create_table()?;
        for (k, v) in r.federation_laws(&c, &c.v(arg(&a, 0)))? {
            t.raw_set(k.as_ref(), v.as_ref())?;
        }
        Ok(one(Value::Table(t)))
    });
    def!(m, lua, lw, rt, "federation_perks", |c, a, r| Ok(one(vals(&c, &r.federation_perks(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "galaxy_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 0))?;
        Ok(one(c.lv(&r.galaxy_field(&c, &key)?)?))
    });
    def!(m, lua, lw, rt, "pop_factions", |c, a, r| Ok(one(ids(lua, &r.pop_factions(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "pop_faction_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.object_field(&c, "pop_factions", &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "tech_area", |c, a, r| Ok(one(c.lv(&r.tech_area(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "tech_alternatives", |c, a, r| Ok(one(texts(lua, &r.tech_alternatives(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?)?)));
    def!(m, lua, lw, rt, "tradition_category", |c, a, r| Ok(one(c.lv(&r.tradition_category(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "player_events", |c, _a, r| Ok(one(vals(&c, &r.player_events(&c)?)?)));
    def!(m, lua, lw, rt, "leader_traits", |c, a, r| Ok(one(vals(&c, &r.leader_traits(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "species_traits", |c, a, r| Ok(one(vals(&c, &r.species_traits(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "trait_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.trait_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "ideal_planet_class", |c, a, r| Ok(one(c.lv(&r.ideal_planet_class(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "planet_class_field", |c, a, r| {
        let key = key_arg(&c, &arg(&a, 1))?;
        Ok(one(c.lv(&r.planet_class_field(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    def!(m, lua, lw, rt, "orbital_station_class", |c, a, r| Ok(one(c.lv(&r.orbital_station_class(&c, &c.v(arg(&a, 0)))?)?)));
    def!(m, lua, lw, rt, "ai_strategy_count", |c, a, r| Ok(one(Value::Number(r.ai_strategy_count(&c, &c.v(arg(&a, 0)), &c.v(arg(&a, 1)))?))));
    def!(m, lua, lw, rt, "site_at", |c, a, r| {
        let kind = kind_arg(&c, &arg(&a, 0));
        Ok(one(c.lv(&r.site_at(&c, &kind, &c.v(arg(&a, 1)))?)?))
    });
    Ok(m)
}

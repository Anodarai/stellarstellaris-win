//! Planets, colonies, pop groups, districts, buildings, zones, deposits, jobs and decisions (the
//! planet package of docs/script_coverage.md): `simscript/handlers/planet.lua` (this file: the
//! helpers, lists and scope links), `planet_triggers.lua` (`planet/triggers.rs`) and
//! `planet_effects.lua` (`planet/effects.rs`). Each keyword follows the game's documentation
//! (script_documentation: triggers.log, effects.log, scopes.log) and the trigger or effect class's
//! code in the 4.5.2 Linux binary; [V] read in the code, [I] inferred.
//!
//! A planet scope's id is the planet's; a colony is its planet's `colony` (engine.world's indexes
//! `planet_colony` / `colony_planet`). Reads go to the store world (`crate::world`); writes go
//! through `engine.world`'s writers in Lua (they keep the Lua's tables of the objects), and the
//! planet engine effects are queued with `E.push` (applied by engine/script/planet.lua).
//!
//! Not here: the numeric triggers as values (`eval.TVAL`, the amount `owned_workforce`), which the
//! registry has no registration for yet; they stay in the Lua files.

mod effects;
mod triggers;

use std::rc::Rc;

use mlua::{Function, IntoLua, IntoLuaMulti, Table, Value};

use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::{Scope, ScopeData};
use crate::script::tree::Stmt;
use crate::world::{lua_tonumber, lua_tostring, Block, Value as WValue, World};

pub(super) const NO_ID: f64 = 4294967295.0;

/// `v:gsub('"', "")`
pub(super) fn unquote(s: &str) -> String {
    s.replace('"', "")
}

/// `unq(v)` of a Lua value: nil for nil / false, else its text without quotes.
pub(super) fn vtext(v: &Value) -> Option<String> {
    match v {
        Value::Nil | Value::Boolean(false) => None,
        Value::String(s) => Some(unquote(&s.to_string_lossy())),
        Value::Number(n) => Some(lua_tostring(*n)),
        Value::Integer(i) => Some(i.to_string()),
        other => Some(other.type_name().to_string()),
    }
}

/// `v == "text"` of a Lua value
pub(super) fn vis(v: &Value, text: &str) -> bool {
    matches!(v, Value::String(s) if s.as_bytes() == text.as_bytes())
}

pub(super) fn vnum(v: &Value) -> Option<f64> {
    crate::script::core::tonumber(v)
}

/// A Lua list read as `ipairs` reads it (up to the first nil); nil is an empty one.
pub(super) fn items(v: &Value) -> R<Vec<Value>> {
    let mut out = Vec::new();
    if let Value::Table(t) = v {
        let mut i = 1;
        loop {
            let x: Value = t.raw_get(i)?;
            if x.is_nil() {
                break;
            }
            out.push(x);
            i += 1;
        }
    }
    Ok(out)
}

/// The numbers of a Lua list (ids).
pub(super) fn numbers(v: &Value) -> R<Vec<f64>> {
    let mut out = Vec::new();
    if let Value::Table(t) = v {
        let mut i = 1;
        loop {
            let x: Value = t.raw_get(i)?;
            if x.is_nil() {
                break;
            }
            if let Some(n) = vnum(&x) {
                out.push(n);
            }
            i += 1;
        }
    }
    Ok(out)
}

/// The value of a block's last `key` statement (planet.lua's `params(e)`: `{ key = entry }`, a
/// later statement of the same key replaces an earlier one).
pub(super) fn param<'a>(e: &'a Stmt, key: &str) -> Option<&'a Rc<Stmt>> {
    e.value.block()?.stmts.iter().rev().find(|x| &*x.lk == key)
}

/// `p.key and p.key.value.text`
pub(super) fn param_text<'a>(e: &'a Stmt, key: &str) -> Option<&'a str> {
    param(e, key)?.value.text()
}

/// yes(e): e.value.text ~= "no"
pub(super) fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// What the planet handlers share for one call: the core and the world.
pub(super) struct P<'a> {
    pub sx: &'a Sx,
    pub w: Rc<World>,
}

impl<'a> P<'a> {
    pub fn new(sx: &'a Sx) -> R<P<'a>> {
        Ok(P { sx, w: sx.world()? })
    }

    // -----------------------------------------------------------------------------------------
    // the world's reads

    /// `world.object(store, id)`
    pub fn obj(&self, store: &str, id: Option<f64>) -> Option<Block> {
        let id = id?;
        if !(0.0..=u32::MAX as f64).contains(&id) || id.fract() != 0.0 {
            return None;
        }
        self.w.object(store, id as u32)
    }

    pub fn field(&self, b: Option<Block>, key: &str) -> Option<WValue> {
        self.w.field(b?, key)
    }

    /// `world.field(obj, key)` when it is a block
    pub fn blk(&self, b: Option<Block>, key: &str) -> Option<Block> {
        self.field(b, key)?.block()
    }

    /// `tonumber(v)`
    pub fn tonum(&self, v: Option<WValue>) -> Option<f64> {
        match v? {
            WValue::Num(n) => Some(n),
            WValue::Text(s) => lua_tonumber(self.w.str(s).as_bytes()),
            WValue::Block(_) => None,
        }
    }

    /// `tonumber(world.field(obj, key))`
    pub fn num(&self, b: Option<Block>, key: &str) -> Option<f64> {
        self.tonum(self.field(b, key))
    }

    /// `ref(world.field(obj, key))`: the id there, unless none
    pub fn id_at(&self, b: Option<Block>, key: &str) -> Option<f64> {
        self.num(b, key).filter(|&n| n != NO_ID)
    }

    /// `unq(v)`
    pub fn unq(&self, v: Option<WValue>) -> Option<String> {
        Some(match v? {
            WValue::Num(n) => lua_tostring(n),
            WValue::Text(s) => unquote(&self.w.str(s)),
            WValue::Block(_) => "table".to_string(),
        })
    }

    /// `unq(world.field(obj, key))`
    pub fn text(&self, b: Option<Block>, key: &str) -> Option<String> {
        self.unq(self.field(b, key))
    }

    /// `world.field(obj, key) == "text"`
    pub fn is(&self, b: Option<Block>, key: &str, text: &str) -> bool {
        matches!(self.field(b, key), Some(WValue::Text(s)) if self.w.str(s) == text)
    }

    /// `world.list(v)`
    pub fn list(&self, v: Option<WValue>) -> Vec<String> {
        match v {
            Some(WValue::Block(b)) => self.w.list(b),
            _ => Vec::new(),
        }
    }

    /// planet.lua's `ids(list)`: the list's ids, the empty slots left out
    pub fn ids(&self, v: Option<WValue>) -> Vec<f64> {
        self.list(v).iter().filter_map(|t| lua_tonumber(t.as_bytes())).filter(|&n| n != NO_ID).collect()
    }

    /// `ids(world.field(obj, key))`
    pub fn ids_at(&self, b: Option<Block>, key: &str) -> Vec<f64> {
        self.ids(self.field(b, key))
    }

    /// `world.blocks(v)`
    pub fn blocks(&self, v: Option<WValue>) -> Vec<Block> {
        match v {
            Some(WValue::Block(b)) => self.w.blocks(b),
            _ => Vec::new(),
        }
    }

    /// `world.fields(obj, key)`, each as `unq` gives it
    pub fn fields_text(&self, b: Option<Block>, key: &str) -> Vec<String> {
        let Some(b) = b else { return Vec::new() };
        self.w.fields(b, key).into_iter().filter_map(|i| self.unq(self.w.value(i))).collect()
    }

    /// `world.district_zones(d)`: the zone ids of a district, one per slot in slot order
    /// (4294967295 for an empty slot): 4.5's `zones`, else 4.6's `zone_slots`
    pub fn district_zones(&self, d: Option<Block>) -> Vec<f64> {
        let id = |t: &str| lua_tonumber(t.as_bytes()).unwrap_or(NO_ID);
        if let Some(zl) = self.blk(d, "zones") {
            return self.w.list(zl).iter().map(|z| id(z)).collect();
        }
        self.list(self.field(d, "zone_slots"))
            .iter()
            .map(|s| {
                let so = self.obj("zone_slots", lua_tonumber(s.as_bytes()));
                self.num(so, "zone").unwrap_or(NO_ID)
            })
            .collect()
    }

    // -----------------------------------------------------------------------------------------
    // the Lua's engine.world: its indexes, and its writers

    pub fn lw(&self) -> R<Table> {
        self.sx.module("engine.world")
    }

    /// `world.<name>(args)` in Lua
    pub fn call(&self, name: &str, args: impl IntoLuaMulti) -> R<Value> {
        let f: Function = self.lw()?.get(name)?;
        f.call(args)
    }

    /// A store block as the Lua's handle
    pub fn h(&self, b: Block) -> R<Value> {
        self.call("handle", b.0)
    }

    /// `world.meta[key]`
    pub fn meta(&self, key: &str) -> R<Value> {
        match self.lw()?.get::<Value>("meta")? {
            Value::Table(t) => t.get(key),
            _ => Ok(Value::Nil),
        }
    }

    /// `world.<index>[key]` (nil without the index, or without a key)
    pub fn index(&self, index: &str, key: Option<f64>) -> R<Option<f64>> {
        let Some(key) = key else { return Ok(None) };
        match self.lw()?.get::<Value>(index)? {
            Value::Table(t) => Ok(vnum(&t.get::<Value>(key)?)),
            _ => Ok(None),
        }
    }

    pub fn planet_of_colony(&self, cid: Option<f64>) -> R<Option<f64>> {
        self.index("colony_planet", cid)
    }

    pub fn colony_of_planet(&self, pid: Option<f64>) -> R<Option<f64>> {
        self.index("planet_colony", pid)
    }

    /// `world.set(obj, key, value[, quoted])`
    pub fn set(&self, b: Block, key: &str, value: impl IntoLua, quoted: bool) -> R<()> {
        let h = self.h(b)?;
        self.call("set", (h, key, value, quoted.then_some(true)))?;
        Ok(())
    }

    /// `world.entry(obj, key)` taken out; whether there was one
    pub fn remove_key(&self, b: Block, key: &str) -> R<bool> {
        if self.w.find_entry(b, key).is_none() {
            return Ok(false);
        }
        let h = self.h(b)?;
        let x = self.call("entry", (h.clone(), key))?;
        self.call("remove_entry", (h, x))?;
        Ok(true)
    }

    /// `world.remove_value(block, id)`
    pub fn remove_value(&self, b: Block, id: f64) -> R<()> {
        let h = self.h(b)?;
        self.call("remove_value", (h, lua_tostring(id)))?;
        Ok(())
    }

    /// `world.remove(store, id)`
    pub fn remove(&self, store: &str, id: f64) -> R<()> {
        self.call("remove", (store, id))?;
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // scopes

    pub fn data(&self, sc: &Scope) -> Rc<ScopeData> {
        self.sx.scopes.borrow().get(sc)
    }

    pub fn kind_is(&self, sc: &Scope, kind: &str) -> bool {
        self.sx.kind_is(sc, kind)
    }

    /// The scope's id, when it is a number
    pub fn id(&self, sc: &Scope) -> Option<f64> {
        match self.data(sc).id {
            crate::script::scope::Id::Num(n) => Some(n),
            _ => None,
        }
    }

    /// The id of a scope of this kind
    pub fn id_if(&self, sc: &Scope, kind: &str) -> Option<f64> {
        if self.kind_is(sc, kind) {
            self.id(sc)
        } else {
            None
        }
    }

    pub fn scope(&self, kind: &str, id: f64) -> R<Scope> {
        self.sx.sc(kind, &Value::Number(id))
    }

    pub fn scope_opt(&self, kind: &str, id: Option<f64>) -> R<Option<Scope>> {
        id.map(|i| self.scope(kind, i)).transpose()
    }

    pub fn scopes(&self, kind: &str, ids: &[f64]) -> R<Vec<Scope>> {
        ids.iter().map(|&i| self.scope(kind, i)).collect()
    }

    /// The scope's Lua table
    pub fn table(&self, sc: &Scope) -> Value {
        self.sx.scope_value(&Some(sc.clone()))
    }

    /// ctx.this
    pub fn this(&self, ctx: &Ctx) -> R<Scope> {
        self.sx.this_some(ctx)
    }

    /// ctx.this, when it is not NONE and of this kind: its id
    pub fn this_id(&self, ctx: &Ctx, kind: &str) -> R<Option<f64>> {
        let sc = self.this(ctx)?;
        Ok(if sc.is_none() { None } else { self.id_if(&sc, kind) })
    }

    /// the planet a scope is or stands for
    pub fn planet_id(&self, sc: Option<&Scope>) -> Option<f64> {
        match sc {
            Some(s) if !s.is_none() => self.id_if(s, "planet"),
            _ => None,
        }
    }

    /// the scope's planet object and its id
    pub fn planet_obj(&self, sc: Option<&Scope>) -> (Option<Block>, Option<f64>) {
        let p = self.planet_id(sc);
        (self.obj("planet", p), p)
    }

    /// the scope's colony object, the colony's id and the planet's
    pub fn colony_obj(&self, sc: Option<&Scope>) -> R<(Option<Block>, Option<f64>, Option<f64>)> {
        let p = self.planet_id(sc);
        let c = self.colony_of_planet(p)?;
        Ok((self.obj("colony", c), c, p))
    }

    /// eval.resolve(text, ctx, e): the scope found, when it is one and not NONE
    pub fn resolved(&self, text: &str, ctx: &Ctx, e: Option<&Stmt>) -> R<Option<Scope>> {
        let (_, sc) = self.sx.resolve(text, ctx, e.map(|e| &e.lua))?;
        Ok(sc.filter(|s| !s.is_none()))
    }

    /// the scope `<trigger> = <target>` names (none: None)
    pub fn target(&self, e: &Stmt, ctx: &Ctx) -> R<Option<Scope>> {
        let Some(t) = e.value.text() else { return Ok(None) };
        let (found, sc) = self.sx.resolve(t, ctx, Some(&e.lua))?;
        Ok(sc.filter(|s| found && !s.is_none()))
    }

    /// `p.<key> and p.<key>.value.text and select(2, eval.resolve(...))`, not NONE
    pub fn param_scope(&self, e: &Stmt, key: &str, ctx: &Ctx) -> R<Option<Scope>> {
        let Some(x) = param(e, key) else { return Ok(None) };
        let Some(t) = x.value.text() else { return Ok(None) };
        self.resolved(t, ctx, Some(x))
    }

    /// `p.<key> ...` resolved to a country: its id
    pub fn param_country(&self, e: &Stmt, key: &str, ctx: &Ctx) -> R<Option<f64>> {
        Ok(match self.param_scope(e, key, ctx)? {
            Some(s) => self.id_if(&s, "country"),
            None => None,
        })
    }

    /// `eval.resolve("owner", ctx, nil)`, when it is a country: its id
    pub fn owner_country(&self, ctx: &Ctx) -> R<Option<f64>> {
        Ok(match self.resolved("owner", ctx, None)? {
            Some(o) => self.id_if(&o, "country"),
            None => None,
        })
    }

    /// A LINKS entry called, as the Lua calls one link from another (the registry's, whatever it
    /// holds now)
    pub fn link(&self, name: &str, cur: &Scope, ctx: &Ctx) -> R<Option<Scope>> {
        let f: Value = self.sx.links.raw_get(name)?;
        self.sx.call_link(&f, Some(cur), ctx)
    }

    // -----------------------------------------------------------------------------------------
    // values

    /// eval.value(x.value, ctx, x)
    pub fn value(&self, x: &Stmt, ctx: &Ctx) -> R<f64> {
        self.sx.value(&x.value, ctx, Some(&x.lua))
    }

    /// `<trigger> <op> <number>` against v (false without a v)
    pub fn cmp(&self, v: Option<f64>, e: &Stmt, ctx: &Ctx) -> R<bool> {
        match v {
            None => Ok(false),
            Some(v) => Ok(e.op.compare(v, self.value(e, ctx)?)),
        }
    }

    /// a block's `value <op> <number>` against v
    pub fn cmp_param(&self, v: Option<f64>, x: Option<&Rc<Stmt>>, ctx: &Ctx) -> R<bool> {
        match (v, x) {
            (Some(v), Some(x)) => Ok(x.op.compare(v, self.value(x, ctx)?)),
            _ => Ok(false),
        }
    }

    // -----------------------------------------------------------------------------------------
    // the engine (E) and the definitions (engine.defs)

    pub fn pop_groups(&self, pid: f64) -> R<Vec<f64>> {
        let v = self.sx.e_call("pop_groups", pid)?;
        if !truthy(&v) {
            return err("bad argument #1 to 'ipairs' (table expected, got nil)");
        }
        numbers(&v)
    }

    /// `E.system_planets and E.system_planets(sys) or {}`
    pub fn system_planets(&self, sys: Option<f64>) -> R<Vec<f64>> {
        match self.sx.e_fn("system_planets")? {
            Some(f) => numbers(&f.call::<Value>(sys)?),
            None => Ok(Vec::new()),
        }
    }

    /// `E.species_of and E.species_of(sc.kind, sc.id)`
    pub fn e_species_of(&self, sc: &Scope) -> R<Option<f64>> {
        let (k, id) = self.sx.kind_id(sc)?;
        match self.sx.e_fn("species_of")? {
            Some(f) => Ok(vnum(&f.call::<Value>((k, id))?)),
            None => Ok(None),
        }
    }

    /// a species scope's species, else the scope's (E.species_of)
    pub fn species_of_scope(&self, sc: &Scope) -> R<Option<f64>> {
        if self.kind_is(sc, "species") {
            Ok(self.id(sc))
        } else {
            self.e_species_of(sc)
        }
    }

    /// `E.founder_species and E.founder_species(country)`
    pub fn founder_species(&self, country: f64) -> R<Option<f64>> {
        match self.sx.e_fn("founder_species")? {
            Some(f) => Ok(vnum(&f.call::<Value>(country)?)),
            None => Ok(None),
        }
    }

    /// `E.branch_office_owner and E.branch_office_owner("planet", pid)`
    pub fn branch_office_owner(&self, pid: Option<f64>) -> R<Option<f64>> {
        match self.sx.e_fn("branch_office_owner")? {
            Some(f) => Ok(vnum(&f.call::<Value>(("planet", pid))?)),
            None => Ok(None),
        }
    }

    pub fn defs(&self) -> R<Table> {
        self.sx.module("engine.defs")
    }

    /// `defs.get(folder, key)`: the definition's table (nil without a key or a definition)
    pub fn def_entry(&self, folder: &str, key: Option<&str>) -> R<Value> {
        let Some(key) = key else { return Ok(Value::Nil) };
        let get: Function = self.defs()?.get("get")?;
        get.call((folder, key))
    }

    /// the definition's block, or nil
    pub fn def(&self, folder: &str, key: Option<&str>) -> R<Value> {
        match self.def_entry(folder, key)? {
            Value::Table(d) => d.get("block"),
            _ => Ok(Value::Nil),
        }
    }

    /// `block and defs.field(block, key)`
    pub fn dfield(&self, block: &Value, key: &str) -> R<Value> {
        if !truthy(block) {
            return Ok(Value::Nil);
        }
        let f: Function = self.defs()?.get("field")?;
        f.call((block.clone(), key))
    }

    /// The bare values of the list `key` of a definition's block, without quotes
    pub fn def_names(&self, block: &Value, key: &str) -> R<Vec<String>> {
        let mut out = Vec::new();
        for x in items(&self.dfield(block, key)?)? {
            if let Value::Table(x) = x {
                if let Some(t) = vtext(&x.get::<Value>("text")?) {
                    out.push(t);
                }
            }
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------
    // the lists' colonies

    /// the colonies of a country's list (`owned_planets`, `controlled_colonies`: colony ids) as
    /// their planets
    fn colony_list(&self, country: Option<f64>, key: &str) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for c in self.ids_at(self.obj("country", country), key) {
            if let Some(p) = self.planet_of_colony(Some(c))? {
                out.push(p);
            }
        }
        Ok(out)
    }

    /// the colonies of a sector (its systems' colonies of the sector's owner) [I]
    fn sector_colonies(&self, sid: Option<f64>) -> R<Vec<f64>> {
        let s = self.obj("sectors", sid);
        let owner = self.id_at(s, "owner");
        let mut out = Vec::new();
        if s.is_none() {
            return Ok(out);
        }
        for sys in self.ids_at(s, "systems") {
            for pid in self.system_planets(Some(sys))? {
                let c = self.colony_of_planet(Some(pid))?;
                let p = self.obj("planet", Some(pid));
                if c.is_some() && p.is_some() && self.id_at(p, "owner") == owner {
                    out.push(pid);
                }
            }
        }
        Ok(out)
    }

    /// the colonies (as planets) under a scope: a planet's own; a country's owned; a system's; a
    /// sector's
    pub fn colonies_under(&self, sc: &Scope) -> R<Vec<f64>> {
        let id = self.id(sc);
        if self.kind_is(sc, "planet") {
            return Ok(match (self.colony_of_planet(id)?, id) {
                (Some(_), Some(i)) => vec![i],
                _ => Vec::new(),
            });
        }
        if self.kind_is(sc, "country") {
            return self.colony_list(id, "owned_planets");
        }
        if self.kind_is(sc, "system") {
            let mut out = Vec::new();
            for pid in self.system_planets(id)? {
                if self.colony_of_planet(Some(pid))?.is_some() {
                    out.push(pid);
                }
            }
            return Ok(out);
        }
        if self.kind_is(sc, "sector") {
            return self.sector_colonies(id);
        }
        Ok(Vec::new())
    }
}

/// A building of a colony: its id, its object and the zone that holds it.
pub(super) struct Building {
    pub id: f64,
    pub block: Block,
    pub zone: Option<Block>,
}

/// the date as days since 1.1.1 (360-day years)
pub(super) fn days_of(text: &str) -> Option<f64> {
    let t = unquote(text);
    let mut rest = t.as_str();
    let mut part = |dot: bool| -> Option<f64> {
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        if n == 0 {
            return None;
        }
        let v: f64 = rest[..n].parse().ok()?;
        rest = &rest[n..];
        if dot {
            rest = rest.strip_prefix('.')?;
        }
        Some(v)
    };
    let y = part(true)?;
    let m = part(true)?;
    let d = part(false)?;
    Some((y * 12.0 + m - 1.0) * 30.0 + d - 1.0)
}

impl<'a> P<'a> {
    /// `world.meta.date` as days
    pub fn today(&self) -> R<Option<f64>> {
        Ok(vtext(&self.meta("date")?).and_then(|t| days_of(&t)))
    }

    /// the colony's jobs (the planet's colony's `pop_jobs`)
    pub fn colony_jobs(&self, sc: Option<&Scope>) -> R<Vec<Block>> {
        let (c, _, _) = self.colony_obj(sc)?;
        Ok(self.ids_at(c, "pop_jobs").into_iter().filter_map(|j| self.obj("pop_jobs", Some(j))).collect())
    }

    /// the colony's buildings (its `buildings_cache`), each with the zone that holds it
    pub fn buildings(&self, c: Block) -> Vec<Building> {
        let mut zone_of: std::collections::HashMap<u64, Block> = Default::default();
        for did in self.ids_at(Some(c), "districts") {
            let d = self.obj("districts", Some(did));
            for z in self.district_zones(d) {
                if let Some(zb) = self.obj("zones", Some(z)) {
                    for b in self.ids_at(Some(zb), "buildings") {
                        zone_of.insert(b.to_bits(), zb);
                    }
                }
            }
        }
        self.ids_at(Some(c), "buildings_cache")
            .into_iter()
            .filter_map(|id| self.obj("buildings", Some(id)).map(|block| Building { id, block, zone: zone_of.get(&id.to_bits()).copied() }))
            .collect()
    }

    /// the types of the colony's holdings of `owner` (a holding: a building with `owner`)
    pub fn holdings(&self, c: Block, owner: f64) -> Vec<String> {
        self.buildings(c)
            .into_iter()
            .filter(|b| self.id_at(Some(b.block), "owner") == Some(owner))
            .filter_map(|b| self.text(Some(b.block), "type"))
            .collect()
    }

    /// a bit of the planet's flag word (CPlanet +0xcb4, saved as `binary_flags`): bit 6 deploy
    /// armies in orbit, bit 8 has a ring (+0xcb5 bit 0), bit 11 terraformed (+0xcb5 bit 3) [V the
    /// bits; I the save key: bit 6 is set on nearly every planet of the 2210 save]
    pub fn planet_bit(&self, planet: Block, bit: i32) -> bool {
        let flags = self.num(Some(planet), "binary_flags").unwrap_or(0.0);
        crate::script::value::lua_mod((flags / 2f64.powi(bit)).floor(), 2.0) == 1.0
    }

    /// points of interest: a country's `points_of_interest = { { id event_chain name desc
    /// location = { type id } } }` [I key], made by create_point_of_interest
    pub fn pois(&self, country: Option<f64>) -> Vec<Block> {
        self.blocks(self.field(self.obj("country", country), "points_of_interest"))
    }

    /// the scope's country: itself, else its owner
    pub fn scope_country(&self, ctx: &Ctx) -> R<Option<f64>> {
        let sc = self.this(ctx)?;
        if sc.is_none() {
            return Ok(None);
        }
        if self.kind_is(&sc, "country") {
            return Ok(self.id(&sc));
        }
        self.owner_country(ctx)
    }

    /// a function of engine.script.runtime, nil when it has none
    pub fn runtime(&self, name: &str) -> R<Option<Function>> {
        Ok(match self.sx.module("engine.script.runtime")?.get::<Value>(name)? {
            Value::Function(f) => Some(f),
            _ => None,
        })
    }

    /// `R.system_of(kind, id)`
    pub fn system_of(&self, kind: &str, id: Option<f64>) -> R<Option<f64>> {
        match self.runtime("system_of")? {
            Some(f) => Ok(vnum(&f.call::<Value>((kind, id))?)),
            None => Ok(None),
        }
    }
}

/// A list's or link's scope, which the Lua indexes (`sc.kind`).
fn given(sc: Option<&Scope>) -> R<&Scope> {
    match sc {
        Some(s) => Ok(s),
        None => err("attempt to index a nil value (a scope)"),
    }
}

// ---------------------------------------------------------------------------------------------
// lists (the any_ / count_ / every_ / random_ / ordered_ iterators)

/// controlled_colony (CControlledColonyList): a country's `controlled_colonies` (colony ids)
fn l_controlled_colony(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    let sc = given(sc)?;
    if !p.kind_is(sc, "country") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let l = p.colony_list(p.id(sc), "controlled_colonies")?;
    p.scopes("planet", &l)
}

/// controlled_planet (CControlledPlanetList): a country's `controlled_planets` (planet ids)
fn l_controlled_planet(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    let sc = given(sc)?;
    if !p.kind_is(sc, "country") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let l = p.ids_at(p.obj("country", p.id(sc)), "controlled_planets");
    p.scopes("planet", &l)
}

/// galaxy_planet: every planet of the game
fn l_galaxy_planet(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    p.w.all("planet").into_iter().map(|i| p.scope("planet", i as f64)).collect()
}

/// owned_colony: a country's colonies, a sector's
fn l_owned_colony(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    let sc = given(sc)?;
    let l = if p.kind_is(sc, "country") {
        p.colony_list(p.id(sc), "owned_planets")?
    } else if p.kind_is(sc, "sector") {
        p.sector_colonies(p.id(sc))?
    } else {
        Vec::new()
    };
    p.scopes("planet", &l)
}

/// owned_pop_group: the pop groups of the colonies under the scope (a planet, a country, a system,
/// a sector; a pop faction's members [I] not modelled: none)
fn l_owned_pop_group(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    let mut out = Vec::new();
    for pid in p.colonies_under(given(sc)?)? {
        for g in p.pop_groups(pid)? {
            out.push(p.scope("pop_group", g)?);
        }
    }
    Ok(out)
}

/// owned_pop_job: the colonies' pop jobs (a colony's `pop_jobs`)
fn l_owned_pop_job(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    let mut out = Vec::new();
    for pid in p.colonies_under(given(sc)?)? {
        let c = p.obj("colony", p.colony_of_planet(Some(pid))?);
        for j in p.ids_at(c, "pop_jobs") {
            out.push(p.scope("job", j)?);
        }
    }
    Ok(out)
}

/// job_pop_group: the pop groups working a job (its `pop_groups = { { pop_group amount } }`)
fn l_job_pop_group(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    let sc = given(sc)?;
    if !p.kind_is(sc, "job") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let j = p.obj("pop_jobs", p.id(sc));
    let mut out = Vec::new();
    for b in p.blocks(p.field(j, "pop_groups")) {
        if let Some(g) = p.id_at(Some(b), "pop_group") {
            out.push(p.scope("pop_group", g)?);
        }
    }
    Ok(out)
}

/// species_pop_group: every pop group of the species (key.species)
fn l_species_pop_group(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let p = P::new(sx)?;
    let sc = given(sc)?;
    if !p.kind_is(sc, "species") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let species = p.id(sc);
    let mut out = Vec::new();
    for g in p.w.all("pop_groups") {
        let o = p.obj("pop_groups", Some(g as f64));
        if o.is_some() && p.num(p.blk(o, "key"), "species") == species {
            out.push(p.scope("pop_group", g as f64)?);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// scope links

/// capital_scope: a country's capital colony (`capital`, a colony id) as its planet
fn k_capital_scope(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let cur = given(cur)?;
    if !p.kind_is(cur, "country") {
        return Ok(None);
    }
    sx.sync()?;
    let c = p.id_at(p.obj("country", p.id(cur)), "capital");
    let planet = p.planet_of_colony(c)?;
    p.scope_opt("planet", planet)
}

/// capital_star: the primary star of the capital's system (its system's star: the planet at the
/// system's center, `star`) [I]
fn k_capital_star(sx: &Sx, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let Some(cap) = p.link("capital_scope", given(cur)?, ctx)? else { return Ok(None) };
    let r = sx.module("engine.script.runtime")?;
    let Value::Function(system_of) = r.get::<Value>("system_of")? else { return Ok(None) };
    let sys: Value = system_of.call(("planet", p.id(&cap)))?;
    if !truthy(&sys) {
        return Ok(None);
    }
    let Value::Function(star_planet) = r.get::<Value>("star_planet")? else { return Ok(None) };
    let star = vnum(&star_planet.call::<Value>(sys)?);
    p.scope_opt("planet", star)
}

/// planet: the planet an object is on: a planet; a pop group's, a job's, an army's (`colony` /
/// `planet`), a deposit's holder, a leader's location, a starbase's or megastructure's `planet`
fn k_planet(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    if cur.is_some_and(|c| c.is_none()) {
        return Ok(None);
    }
    sx.sync()?;
    let cur = given(cur)?;
    let d = p.data(cur);
    let id = p.id(cur);
    let pid = match &*d.kind {
        "planet" => return Ok(Some(cur.clone())),
        "pop_group" => p.planet_of_colony(p.id_at(p.obj("pop_groups", id), "planet"))?,
        "job" => p.planet_of_colony(p.id_at(p.obj("pop_jobs", id), "planet"))?,
        "army" => p.planet_of_colony(p.id_at(p.obj("army", id), "colony"))?,
        "deposit" => {
            let h = p.blk(p.obj("deposit", id), "deposit_holder");
            if h.is_some() && p.num(h, "type") == Some(0.0) {
                p.id_at(h, "id")
            } else {
                None
            }
        }
        "leader" => {
            let loc = p.blk(p.obj("leader", id), "location");
            if loc.is_some() && p.text(loc, "type").as_deref() == Some("planet") {
                p.planet_of_colony(p.id_at(loc, "id"))?
            } else {
                None
            }
        }
        "starbase" => p.id_at(p.obj("starbases", id), "planet"),
        "megastructure" => p.id_at(p.obj("megastructures", id), "planet"),
        "site" | "archaeological_site" => p.id_at(p.blk(p.obj("sites", id), "location"), "id"),
        _ => None,
    };
    p.scope_opt("planet", pid)
}

/// planet_owner: the owner of the planet an object is on
fn k_planet_owner(sx: &Sx, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let Some(planet) = p.link("planet", given(cur)?, ctx)? else { return Ok(None) };
    let c = p.id_at(p.obj("planet", p.id(&planet)), "owner");
    p.scope_opt("country", c)
}

impl<'a> P<'a> {
    /// the planet of a `{ type = planet reference = id }` block (a leader's background, a
    /// species' home)
    pub fn carrier_ref(&self, b: Option<Block>) -> Option<f64> {
        b?;
        if self.text(b, "type").as_deref() != Some("planet") {
            return None;
        }
        self.id_at(b, "reference")
    }

    /// the planet's orbital station: (the planet, its `shipclass_orbital_station` fleet when
    /// that is a fleet)
    fn station_of(&self, cur: &Scope) -> R<(Option<Block>, Option<f64>)> {
        let pid = if self.kind_is(cur, "planet") {
            self.id(cur)
        } else if self.kind_is(cur, "colony") {
            self.planet_of_colony(self.id(cur))?
        } else {
            None
        };
        let planet = self.obj("planet", pid);
        let f = self.id_at(planet, "shipclass_orbital_station");
        Ok((planet, f.filter(|&f| self.obj("fleet", Some(f)).is_some())))
    }
}

/// background_planet / background_colony: a leader's `background_planet`
fn k_background_planet(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let cur = given(cur)?;
    if !p.kind_is(cur, "leader") {
        return Ok(None);
    }
    sx.sync()?;
    let planet = p.carrier_ref(p.blk(p.obj("leader", p.id(cur)), "background_planet"));
    p.scope_opt("planet", planet.filter(|&x| p.obj("planet", Some(x)).is_some()))
}

fn colony_through(sx: &Sx, link: &str, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let Some(planet) = p.link(link, given(cur)?, ctx)? else { return Ok(None) };
    Ok(match p.colony_of_planet(p.id(&planet))? {
        Some(_) => Some(planet),
        None => None,
    })
}

fn k_background_colony(sx: &Sx, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    colony_through(sx, "background_planet", cur, ctx)
}

/// home_planet / home_colony: a species' `home_planet` (a pop group's, a leader's: their
/// species'; a country's: its founder species') [I]
fn k_home_planet(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    let sp = p.species_of_scope(given(cur)?)?;
    let s = p.obj("species", sp);
    let planet = p.carrier_ref(p.blk(s, "home_planet"));
    p.scope_opt("planet", planet.filter(|&x| p.obj("planet", Some(x)).is_some()))
}

fn k_home_colony(sx: &Sx, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    colony_through(sx, "home_planet", cur, ctx)
}

/// branch_office_owner: the planet's branch office's owner (E.branch_office_owner)
fn k_branch_office_owner(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let cur = given(cur)?;
    if !p.kind_is(cur, "planet") || sx.e_fn("branch_office_owner")?.is_none() {
        return Ok(None);
    }
    sx.sync()?;
    let c = p.branch_office_owner(p.id(cur))?;
    p.scope_opt("country", c)
}

/// observation_outpost (a planet or its colony): CPlanet::GetOrbitalStation, the planet's
/// `shipclass_orbital_station` fleet, when it is a fleet [V].
fn k_observation_outpost(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (_, f) = p.station_of(given(cur)?)?;
    p.scope_opt("fleet", f)
}

/// observation_outpost_owner: only when the planet has an observation station
/// (HasObservationStation [V]: its `shipclass_observation_station` fleet [I the key]), the orbital
/// station fleet's controller (its `owner` [I])
fn k_observation_outpost_owner(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    sx.sync()?;
    let (planet, f) = p.station_of(given(cur)?)?;
    let obs = p.id_at(planet, "shipclass_observation_station");
    let Some(f) = f else { return Ok(None) };
    if p.obj("fleet", obs).is_none() {
        return Ok(None);
    }
    let c = p.id_at(p.obj("fleet", Some(f)), "owner");
    p.scope_opt("country", c)
}

/// last_added_deposit: the planet's last deposit (its `deposits` list's last) [I]
fn k_last_added_deposit(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let cur = given(cur)?;
    if !p.kind_is(cur, "planet") {
        return Ok(None);
    }
    sx.sync()?;
    let last = p.ids_at(p.obj("planet", p.id(cur)), "deposits").pop();
    p.scope_opt("deposit", last)
}

/// spawner_planet: an army's spawning colony (`spawning_colony`) as its planet
fn k_spawner_planet(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let p = P::new(sx)?;
    let cur = given(cur)?;
    if !p.kind_is(cur, "army") {
        return Ok(None);
    }
    sx.sync()?;
    let planet = p.planet_of_colony(p.id_at(p.obj("army", p.id(cur)), "spawning_colony"))?;
    p.scope_opt("planet", planet)
}

pub fn register(b: &mut Builder) {
    b.list("controlled_colony", l_controlled_colony);
    b.list("controlled_planet", l_controlled_planet);
    b.list("galaxy_planet", l_galaxy_planet);
    b.list("owned_colony", l_owned_colony);
    b.list("owned_pop_group", l_owned_pop_group);
    b.list("owned_pop_job", l_owned_pop_job);
    b.list("job_pop_group", l_job_pop_group);
    b.list("species_pop_group", l_species_pop_group);

    b.link("capital_scope", k_capital_scope);
    b.link("capital_star", k_capital_star);
    b.link("planet", k_planet);
    b.link("planet_owner", k_planet_owner);
    b.link("background_planet", k_background_planet);
    b.link("background_colony", k_background_colony);
    b.link("home_planet", k_home_planet);
    b.link("home_colony", k_home_colony);
    b.link("branch_office_owner", k_branch_office_owner);
    b.link("observation_outpost", k_observation_outpost);
    b.link("observation_outpost_owner", k_observation_outpost_owner);
    b.link("last_added_deposit", k_last_added_deposit);
    b.link("spawner_planet", k_spawner_planet);

    triggers::register(b);
    effects::register(b);
}

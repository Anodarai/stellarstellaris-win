//! The script keywords of starbases, megastructures, systems, bypasses (wormholes, gateways,
//! L-gates), hyperlanes, ambient objects, debris, sectors, psionic auras and borders
//! (docs/script_coverage.md; the package tmp_scriptdocs/packages/starbase.tsv). Each follows the
//! game's documentation (script_documentation: triggers.log, effects.log, scopes.log) and, where it
//! was read, the game's class (4.5.2 Linux build): [V] read in the game's code or saves, [I]
//! inferred from the documentation and the save's form. (Until 2026-12-10 this was
//! `simscript/handlers/starbase.lua`.)
//!
//! The world is read from the store (and through engine/script/runtime.lua's readers); the effects
//! are queued for engine/script/objects_starbase.lua. The save's stores: galactic_object (systems:
//! hyperlane, asteroid_belts, inner_radius, starbases, sector, storm, fleet_presence,
//! megastructures), starbase_mgr.starbases, megastructures, bypasses (type active owner = { type
//! id } lock_country lock_remaining_days is_manual_lock connections linked_to), natural_wormholes
//! (coordinate bypass), ambient_object, debris, sectors (systems local_capital owner type),
//! psionic_auras, rim_galactic_objects, clusters.
//!
//! "Nothing equals nothing" comparisons (`world.field(o, "type") == e.value.text` with both nil)
//! are kept as the Lua had them.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use mlua::{FromLuaMulti, Function, IntoLua, IntoLuaMulti, Table, Value};
use stellar_newgame::luasort;

use crate::script::core::{err, tonumber, truthy, Sx, R};
use crate::script::ctx::{Ctx, F};
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Block as Script, Stmt, Val};
use crate::world::{lua_tonumber, lua_tostring, Block, Value as V, World};

const NO_ID: f64 = 4294967295.0;
const RT: &str = "engine.script.runtime";
const DEFS: &str = "engine.defs";
const QUEUES: &str = "construction.queue_mgr.queues";
const ITEMS: &str = "construction.item_mgr.items";
const CLOSEST_PARAMS: &[&str] = &["min_steps", "max_steps", "use_bypasses", "limit"];

/// the stores of the scope kinds engine.world.KINDS does not name
fn store(kind: &str) -> &str {
    match kind {
        "bypass" => "bypasses",
        "natural_wormhole" => "natural_wormholes",
        "cosmic_storm" => "storms",
        other => other,
    }
}

/// `ref(v)` of a number: nil for none, the no-id and negative ones
fn id_of_num(n: Option<f64>) -> Option<u32> {
    n.filter(|&n| n != NO_ID && n >= 0.0 && n.fract() == 0.0 && n <= u32::MAX as f64).map(|n| n as u32)
}

fn id_of_text(s: &str) -> Option<u32> {
    id_of_num(lua_tonumber(s.as_bytes()))
}

/// `(tostring(v):gsub('"', ""))`
fn unquote_all(s: &str) -> String {
    s.replace('"', "")
}

/// engine.script.objects.unq: one pair of quotes around the text taken off
fn unquote(s: &str) -> String {
    match s.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
        Some(x) => x.to_string(),
        None => s.to_string(),
    }
}

/// starbase's unq of a Lua value
fn unq_lua(v: &Value) -> Option<String> {
    match v {
        Value::Nil => None,
        Value::String(s) => Some(unquote_all(&s.to_string_lossy())),
        Value::Number(n) => Some(lua_tostring(*n)),
        Value::Integer(i) => Some(lua_tostring(*i as f64)),
        other => Some(other.type_name().to_string()),
    }
}

/// `e.value.text ~= "no"`
fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// a block's statement `key` (the first; the key compared lowercased)
fn param<'a>(b: Option<&'a Rc<Script>>, key: &str) -> Option<&'a Rc<Stmt>> {
    b?.stmts.iter().find(|x| &*x.lk == key)
}

/// the statement's block under `key` (`type(limit) == "table"`)
fn param_block<'a>(b: Option<&'a Rc<Script>>, key: &str) -> Option<&'a Rc<Script>> {
    param(b, key)?.value.block()
}

fn param_value<'a>(b: Option<&'a Rc<Script>>, key: &str) -> Option<&'a Val> {
    param(b, key).map(|x| &x.value)
}

fn param_is(b: Option<&Rc<Script>>, key: &str, text: &str) -> bool {
    param_value(b, key).and_then(Val::text) == Some(text)
}

/// `text == <a parameter's value>` as the Lua compares them (nil == nil; a block equals no text)
fn equals_param(text: Option<&str>, p: Option<&Val>) -> bool {
    match p {
        None => text.is_none(),
        Some(Val::Text(t)) => text == Some(&*t.s),
        Some(Val::Block(_)) => false,
    }
}

/// text_of(x): the statement's text, its quotes taken off
fn text_of(x: Option<&Rc<Stmt>>) -> Option<String> {
    x?.value.text().map(unquote)
}

/// O.yes_of(x, default)
fn yes_of(x: Option<&Rc<Stmt>>, default: bool) -> bool {
    match x.and_then(|x| x.value.text()) {
        Some(t) => t == "yes",
        None => default,
    }
}

/// A command for engine/script/objects_starbase.lua: `{ type = ..., key = value, ... }`.
macro_rules! cmd {
    ($h:expr, $ty:expr $(, $k:literal : $v:expr)*) => {{
        let t = $h.sx.lua()?.create_table()?;
        t.raw_set("type", $ty)?;
        $( t.raw_set($k, $v)?; )*
        t
    }};
}

/// One handler's call: the walker and the world.
struct H<'a> {
    sx: &'a Sx,
    w: Rc<World>,
}

fn h(sx: &Sx) -> R<H<'_>> {
    Ok(H { sx, w: sx.world()? })
}

impl H<'_> {
    // -----------------------------------------------------------------------------------------
    // the world

    fn obj(&self, kind: &str, id: u32) -> Option<Block> {
        self.w.object(store(kind), id)
    }

    fn all(&self, kind: &str) -> Vec<u32> {
        self.w.all(store(kind))
    }

    fn get(&self, b: Block, key: &str) -> Option<V> {
        self.w.field(b, key)
    }

    /// world.field(o, key) where o may be nil
    fn at(&self, o: Option<Block>, key: &str) -> Option<V> {
        self.get(o?, key)
    }

    fn sub(&self, o: Option<Block>, key: &str) -> Option<Block> {
        self.at(o, key)?.block()
    }

    fn tonum(&self, v: Option<V>) -> Option<f64> {
        match v? {
            V::Num(n) => Some(n),
            V::Text(s) => self.w.num_of(s),
            V::Block(_) => None,
        }
    }

    fn num_at(&self, o: Option<Block>, key: &str) -> Option<f64> {
        self.tonum(self.at(o, key))
    }

    fn ref_at(&self, o: Option<Block>, key: &str) -> Option<u32> {
        id_of_num(self.num_at(o, key))
    }

    fn unq(&self, v: Option<V>) -> Option<String> {
        Some(match v? {
            V::Num(n) => lua_tostring(n),
            V::Text(s) => unquote_all(&self.w.str(s)),
            V::Block(_) => "table".to_string(),
        })
    }

    fn unq_at(&self, o: Option<Block>, key: &str) -> Option<String> {
        self.unq(self.at(o, key))
    }

    /// world.field(o, key) == text
    fn is(&self, o: Option<Block>, key: &str, text: &str) -> bool {
        matches!(self.at(o, key), Some(V::Text(s)) if self.w.bytes(s) == text.as_bytes())
    }

    /// world.list(world.field(o, key))
    fn list(&self, o: Option<Block>, key: &str) -> Vec<String> {
        self.sub(o, key).map(|b| self.w.list(b)).unwrap_or_default()
    }

    /// the ids of a list field
    fn refs(&self, o: Option<Block>, key: &str) -> Vec<u32> {
        self.list(o, key).iter().filter_map(|v| id_of_text(v)).collect()
    }

    fn blocks(&self, b: Option<Block>) -> Vec<Block> {
        b.map(|b| self.w.blocks(b)).unwrap_or_default()
    }

    /// `tonumber` of each of the system block's `planet` values
    fn planets(&self, s: Option<Block>) -> Vec<Option<f64>> {
        match s {
            Some(s) => self.w.fields(s, "planet").into_iter().map(|e| self.w.text_number(e)).collect(),
            None => Vec::new(),
        }
    }

    /// world.planet_colony[planet]
    fn planet_colony(&self, planet: Option<f64>) -> R<Option<u32>> {
        let Some(p) = planet else { return Ok(None) };
        let t: Table = self.sx.module("engine.world")?.get("planet_colony")?;
        let v: Value = t.get(p)?;
        Ok(tonumber(&v).map(|n| n as u32))
    }

    // -----------------------------------------------------------------------------------------
    // scopes

    fn scope(&self, kind: &str, id: u32) -> R<Scope> {
        self.sx.sc(kind, &Value::Number(id as f64))
    }

    /// the scopes of the ids that have an object
    fn scopes(&self, kind: &str, ids: &[u32]) -> R<Vec<Scope>> {
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            if self.obj(kind, id).is_some() {
                out.push(self.scope(kind, id)?);
            }
        }
        Ok(out)
    }

    /// the scope of the object, when there is one
    fn existing(&self, kind: &str, id: Option<u32>) -> R<Option<Scope>> {
        match id {
            Some(id) if self.obj(kind, id).is_some() => Ok(Some(self.scope(kind, id)?)),
            _ => Ok(None),
        }
    }

    fn kind(&self, sc: &Scope) -> Rc<str> {
        self.sx.scopes.borrow().get(sc).kind.clone()
    }

    /// the scope's id as a number
    fn id(&self, sc: &Scope) -> Option<u32> {
        self.sx.scopes.borrow().get(sc).id.num().map(|n| n as u32)
    }

    /// `sc.kind == kind and sc.id`
    fn of(&self, sc: &Scope, kind: &str) -> Option<u32> {
        if self.sx.kind_is(sc, kind) {
            self.id(sc)
        } else {
            None
        }
    }

    fn this(&self, ctx: &Ctx) -> R<Scope> {
        self.sx.this_some(ctx)
    }

    /// `ctx.this.kind == kind and ctx.this.id`
    fn this_of(&self, ctx: &Ctx, kind: &str) -> R<Option<u32>> {
        Ok(self.of(&self.this(ctx)?, kind))
    }

    fn pushed(&self, ctx: &Ctx, kind: &str, id: u32) -> R<Ctx> {
        Ok(self.sx.push(ctx, Some(self.scope(kind, id)?)))
    }

    // -----------------------------------------------------------------------------------------
    // engine/script/runtime.lua's readers

    fn rt<T: FromLuaMulti>(&self, name: &str, args: impl IntoLuaMulti) -> R<T> {
        self.sx.mcall(RT, name, args)
    }

    fn rt_id(&self, name: &str, args: impl IntoLuaMulti) -> R<Option<u32>> {
        let v: Value = self.rt(name, args)?;
        Ok(tonumber(&v).map(|n| n as u32))
    }

    fn rt_ids(&self, name: &str, args: impl IntoLuaMulti) -> R<Vec<u32>> {
        let t: Table = self.rt(name, args)?;
        let mut out = Vec::with_capacity(t.raw_len());
        for i in 1..=t.raw_len() {
            if let Some(n) = tonumber(&t.raw_get::<Value>(i)?) {
                out.push(n as u32);
            }
        }
        Ok(out)
    }

    fn hyperlanes(&self, sid: u32) -> R<Vec<u32>> {
        self.rt_ids("hyperlanes", sid)
    }

    fn system_list(&self, sid: u32, key: &str) -> R<Vec<u32>> {
        self.rt_ids("system_list", (sid, key))
    }

    fn system_owner(&self, sid: u32) -> R<Option<u32>> {
        self.rt_id("system_owner", sid)
    }

    fn fleet_owner(&self, fid: u32) -> R<Option<u32>> {
        self.rt_id("fleet_owner", fid)
    }

    fn fleet_ships(&self, fid: u32) -> R<Vec<u32>> {
        self.rt_ids("fleet_ships", fid)
    }

    fn starbase_items(&self, sb: u32, key: &str) -> R<Vec<String>> {
        self.rt("starbase_items", (sb, key))
    }

    /// R.carrier_of(kind, id) -> the carrier's kind and id
    fn carrier_of(&self, kind: impl IntoLua, id: impl IntoLua) -> R<Option<(String, Option<u32>)>> {
        let (k, i): (Option<String>, Value) = self.rt("carrier_of", (kind, id))?;
        Ok(k.map(|k| (k, tonumber(&i).map(|n| n as u32))))
    }

    fn carrier_of_scope(&self, sc: &Scope) -> R<Option<(String, Option<u32>)>> {
        let (k, id) = self.sx.kind_id(sc)?;
        self.carrier_of(k, id)
    }

    fn colony_of_scope(&self, sc: &Scope) -> R<Option<u32>> {
        let (k, id) = self.sx.kind_id(sc)?;
        self.rt_id("colony_of", (k, id))
    }

    // -----------------------------------------------------------------------------------------
    // systems

    /// a country's capital system: its `capital` colony's carrier's system (R.capital_system's
    /// walk)
    fn capital_system(&self, c: u32) -> R<Option<u32>> {
        let Some(col) = self.ref_at(self.obj("country", c), "capital") else { return Ok(None) };
        match self.carrier_of("colony", col)? {
            Some((kind, id)) => self.rt_id("system_of", (kind, id)),
            None => Ok(None),
        }
    }

    fn system_of(&self, sc: Option<&Scope>) -> R<Option<u32>> {
        let Some(sc) = sc.filter(|s| !s.is_none()) else { return Ok(None) };
        self.sx.sync()?;
        let kind = self.kind(sc);
        match &*kind {
            "bypass" => Ok(self.id(sc).and_then(|id| self.bypass_system(id))),
            "country" => match self.id(sc) {
                Some(id) => self.capital_system(id),
                None => Ok(None),
            },
            "ambient_object" | "debris" => {
                let o = self.id(sc).and_then(|id| self.obj(&kind, id));
                Ok(self.ref_at(self.sub(o, "coordinate"), "origin"))
            }
            _ => {
                let (k, id) = self.sx.kind_id(sc)?;
                self.rt_id("system_of", (k, id))
            }
        }
    }

    fn system_of_this(&self, ctx: &Ctx) -> R<Option<u32>> {
        self.system_of(self.sx.this(ctx)?.as_ref())
    }

    fn today(&self) -> R<f64> {
        let f: Value = self.sx.m.get("today")?;
        match f {
            Value::Function(f) => Ok(tonumber(&f.call::<Value>(())?).unwrap_or(0.0)),
            _ => Ok(0.0),
        }
    }

    fn rand(&self) -> R<f64> {
        let f: Function = self.sx.m.get("rand")?;
        f.call(())
    }

    // -----------------------------------------------------------------------------------------
    // bypasses: their system (the owner object's: a megastructure, owner type 6, or a natural
    // wormhole, type 7 [V: the 2210 save's lgate_base and shroud_tunnel]), their connections

    fn bypass_system(&self, bid: u32) -> Option<u32> {
        let o = self.sub(self.obj("bypass", bid), "owner")?;
        let t = self.num_at(Some(o), "type");
        let id = self.ref_at(Some(o), "id")?;
        let holder = if t == Some(6.0) {
            self.obj("megastructure", id)
        } else if t == Some(7.0) {
            self.obj("natural_wormhole", id)
        } else {
            None
        };
        self.ref_at(self.sub(holder, "coordinate"), "origin")
    }

    fn bypasses_in_system(&self, sid: u32) -> Vec<u32> {
        self.all("bypass").into_iter().filter(|&b| self.bypass_system(b) == Some(sid)).collect()
    }

    /// the bypasses a bypass leads to: its `connections` (a gateway's), its `linked_to` (a
    /// wormhole's)
    fn bypass_links(&self, bid: u32) -> Vec<u32> {
        let b = self.obj("bypass", bid);
        let mut out: Vec<u32> = self.refs(b, "connections").into_iter().filter(|&id| id != bid).collect();
        out.extend(self.ref_at(b, "linked_to"));
        out
    }

    /// the systems one jump away: the hyperlanes', with use_bypasses the active bypasses' too
    fn neighbours(&self, sid: u32, use_bypasses: bool) -> R<Vec<u32>> {
        let mut out = self.hyperlanes(sid)?;
        if use_bypasses {
            for bid in self.bypasses_in_system(sid) {
                let b = self.obj("bypass", bid);
                if b.is_some() && !self.is(b, "active", "no") {
                    for other in self.bypass_links(bid) {
                        out.extend(self.bypass_system(other));
                    }
                }
            }
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------
    // psionic auras (`psionic_auras = { psionic_auras = { { country system intensity ... } } }`):
    // each aura's country, its system and the systems it covers [I: the 2210 save has none]

    fn auras(&self) -> Vec<Block> {
        let Some(V::Block(holder)) = self.w.meta("psionic_auras") else { return Vec::new() };
        let list = match self.get(holder, "psionic_auras") {
            Some(v) => v.block(),
            None => Some(holder),
        };
        self.blocks(list)
    }

    fn aura_systems(&self, a: Block) -> Vec<u32> {
        let mut out = Vec::new();
        let s = self.ref_at(Some(a), "system");
        out.extend(s);
        out.extend(self.refs(Some(a), "systems").into_iter().filter(|&id| Some(id) != s));
        out
    }

    fn aura_of_system(&self, sid: Option<u32>) -> Option<Block> {
        let sid = sid?;
        self.auras().into_iter().find(|&a| self.aura_systems(a).contains(&sid))
    }

    // -----------------------------------------------------------------------------------------
    // lists and links' helpers

    fn coord(&self, sid: u32) -> Option<(f64, f64)> {
        let c = self.sub(self.obj("system", sid), "coordinate")?;
        Some((self.num_at(Some(c), "x").unwrap_or(0.0), self.num_at(Some(c), "y").unwrap_or(0.0)))
    }

    fn in_border(&self, sc: &Scope, sid: u32) -> R<bool> {
        if self.sx.kind_is(sc, "country") {
            return Ok(self.system_owner(sid)? == self.id(sc));
        }
        if let Some(sec) = self.of(sc, "sector") {
            return Ok(self.refs(self.obj("sector", sec), "systems").contains(&sid));
        }
        Ok(false)
    }

    /// the pre-FTL countries (country type primitive [I]) whose capital is in a system the country
    /// owns (the sector holds); observed: an observation station (the planet's
    /// shipclass_orbital_station fleet) of the country orbits that capital
    fn pre_ftl(&self, sc: &Scope, observed: bool) -> R<Vec<Scope>> {
        let country = self.sx.kind_is(sc, "country");
        if !country && !self.sx.kind_is(sc, "sector") {
            return Ok(Vec::new());
        }
        self.sx.sync()?;
        let watcher = if country { self.id(sc) } else { self.ref_at(self.id(sc).and_then(|id| self.obj("sector", id)), "owner") };
        let mut out = Vec::new();
        for cid in self.all("country") {
            let c = self.obj("country", cid);
            if self.unq_at(c, "type").as_deref() != Some("primitive") {
                continue;
            }
            let Some(sid) = self.capital_system(cid)? else { continue };
            if !self.in_border(sc, sid)? {
                continue;
            }
            let mut ok = true;
            if observed {
                ok = false;
                let carrier = match self.ref_at(c, "capital") {
                    Some(col) => self.carrier_of("colony", col)?,
                    None => None,
                };
                if let Some((kind, Some(pid))) = carrier {
                    if kind == "planet" {
                        if let Some(f) = self.ref_at(self.w.object("planet", pid), "shipclass_orbital_station") {
                            ok = self.fleet_owner(f)? == watcher;
                        }
                    }
                }
            }
            if ok {
                out.push(self.scope("country", cid)?);
            }
        }
        Ok(out)
    }

    /// a country's sectors (the sectors' `owner`)
    fn owned_sectors(&self, sc: Option<&Scope>) -> R<Vec<Scope>> {
        let Some(c) = sc.and_then(|s| self.of(s, "country")) else { return Ok(Vec::new()) };
        self.sx.sync()?;
        let mut out = Vec::new();
        for id in self.all("sector") {
            if self.ref_at(self.obj("sector", id), "owner") == Some(c) {
                out.push(self.scope("sector", id)?);
            }
        }
        Ok(out)
    }

    /// the galaxy's rim systems (`rim_galactic_objects` [V])
    fn rim_systems(&self) -> Vec<u32> {
        match self.w.meta("rim_galactic_objects") {
            Some(V::Block(b)) => self.w.list(b).iter().filter_map(|v| id_of_text(v)).collect(),
            _ => Vec::new(),
        }
    }

    /// the starbases of its waystation network (`waystation_networks = { <id> = { waystations =
    /// { <starbase> ... } } }`: CWaystationNetwork::WriteMembers [V]), itself included
    fn network_members(&self, sb: u32) -> Vec<u32> {
        for nid in self.w.all("waystation_networks") {
            let ids = self.refs(self.w.object("waystation_networks", nid), "waystations");
            if ids.contains(&sb) {
                return ids;
            }
        }
        Vec::new()
    }

    /// the systems the country's psionic auras cover
    fn systems_with_aura(&self, sc: Option<&Scope>) -> R<Vec<Scope>> {
        let Some(c) = sc.and_then(|s| self.of(s, "country")) else { return Ok(Vec::new()) };
        self.sx.sync()?;
        let mut ids = Vec::new();
        for a in self.auras() {
            if self.ref_at(Some(a), "country") == Some(c) {
                ids.extend(self.aura_systems(a));
            }
        }
        self.scopes("system", &ids)
    }

    // -----------------------------------------------------------------------------------------
    // triggers' helpers

    /// `compare(v, e.op, eval.value(e.value, ctx, e))`, false without v
    fn num_compare(&self, v: Option<f64>, e: &Stmt, ctx: &Ctx) -> R<bool> {
        match v {
            Some(v) => Ok(e.op.compare(v, self.sx.eval_value(e, ctx)?)),
            None => Ok(false),
        }
    }

    /// n against the block's `<key> <op> value`; n > 0 without one
    fn against(&self, n: f64, b: Option<&Rc<Script>>, key: &str, ctx: &Ctx) -> R<bool> {
        match param(b, key) {
            Some(x) => Ok(x.op.compare(n, self.sx.eval_value(x, ctx)?)),
            None => Ok(n > 0.0),
        }
    }

    /// a system scope's field
    fn system_field(&self, sc: &Scope, key: &str) -> Option<V> {
        self.at(self.obj("system", self.of(sc, "system")?), key)
    }

    /// the scope `<keyword> = <target>` names, or nil
    fn target(&self, e: &Stmt, ctx: &Ctx) -> R<Option<Scope>> {
        let Some(t) = e.value.text() else { return Ok(None) };
        let (found, sc) = self.sx.eval_resolve(t, ctx, e)?;
        Ok(if found { sc.filter(|s| !s.is_none()) } else { None })
    }

    fn tgt_of(&self, x: Option<&Rc<Stmt>>, ctx: &Ctx) -> R<Option<Scope>> {
        match x {
            Some(x) => self.target(x, ctx),
            None => Ok(None),
        }
    }

    fn num_of(&self, x: Option<&Rc<Stmt>>, ctx: &Ctx) -> R<Option<f64>> {
        match x {
            Some(x) => Ok(Some(self.sx.eval_value(x, ctx)?)),
            None => Ok(None),
        }
    }

    /// the systems within n jumps (the scope's system's) the limit holds for
    fn neighbor_count(&self, block: Option<&Rc<Script>>, ctx: &Ctx) -> R<Option<f64>> {
        let sid = self.system_of_this(ctx)?;
        let (Some(sid), Some(_)) = (sid, block) else { return Ok(None) };
        let maxd = self.num_of(param(block, "max_distance"), ctx)?.unwrap_or(1.0);
        let limit = param_block(block, "limit");
        let mut dist: HashMap<u32, f64> = HashMap::from([(sid, 0.0)]);
        let mut queue = vec![sid];
        let (mut i, mut n) = (0, 0u32);
        while i < queue.len() {
            let s = queue[i];
            i += 1;
            let d = dist[&s];
            if d < maxd {
                for nb in self.hyperlanes(s)? {
                    if let std::collections::hash_map::Entry::Vacant(v) = dist.entry(nb) {
                        v.insert(d + 1.0);
                        queue.push(nb);
                        let holds = match limit {
                            Some(l) => self.sx.eval_trigger(l, &self.pushed(ctx, "system", nb)?, &[])?,
                            None => true,
                        };
                        if holds {
                            n += 1;
                        }
                    }
                }
            }
        }
        Ok(Some(n as f64))
    }

    /// closest_system = { min_steps max_steps use_bypasses limit = { } ... }: the nearest system
    /// (by jumps, min..max) the limit holds for
    fn closest(&self, block: &Rc<Script>, ctx: &Ctx) -> R<Option<Scope>> {
        let Some(sid) = self.system_of_this(ctx)? else { return Ok(None) };
        let block = Some(block);
        let mn = self.num_of(param(block, "min_steps"), ctx)?.unwrap_or(0.0);
        let mx = self.num_of(param(block, "max_steps"), ctx)?.unwrap_or(999.0);
        let use_bypasses = param_is(block, "use_bypasses", "yes");
        let limit = param_block(block, "limit");
        let mut dist: HashMap<u32, f64> = HashMap::from([(sid, 0.0)]);
        let mut queue = vec![sid];
        let mut i = 0;
        while i < queue.len() {
            let s = queue[i];
            i += 1;
            let d = dist[&s];
            if d >= mn && d <= mx {
                let holds = match limit {
                    Some(l) => self.sx.eval_trigger(l, &self.pushed(ctx, "system", s)?, &[])?,
                    None => true,
                };
                if holds {
                    return Ok(Some(self.scope("system", s)?));
                }
            }
            if d < mx {
                for nb in self.neighbours(s, use_bypasses)? {
                    if let std::collections::hash_map::Entry::Vacant(v) = dist.entry(nb) {
                        v.insert(d + 1.0);
                        queue.push(nb);
                    }
                }
            }
        }
        Ok(None)
    }

    /// the starbases a count looks at: a starbase's own, a system's, a country's
    fn starbases_of(&self, sc: &Scope) -> R<Vec<u32>> {
        let kind = self.kind(sc);
        let Some(id) = self.id(sc) else { return Ok(Vec::new()) };
        match &*kind {
            "starbase" => Ok(vec![id]),
            "system" => self.system_list(id, "starbases"),
            "country" => self.rt_ids("country_starbases", id),
            _ => Ok(Vec::new()),
        }
    }

    /// the items queued for a starbase (`buildable_starbase_<kind> = { starbase_<kind> slot
    /// starbase }`)
    fn queued(&self, sb: u32, kind: &str) -> Vec<String> {
        let buildable = format!("buildable_starbase_{kind}");
        let item = format!("starbase_{kind}");
        let mut out = Vec::new();
        for (_, it) in self.w.store_objects(ITEMS) {
            let b = self.sub(Some(it), &buildable);
            if b.is_some() && self.num_at(b, "starbase") == Some(sb as f64) {
                out.extend(self.unq(self.at(b, &item).or_else(|| self.at(b, kind))));
            }
        }
        out
    }

    /// count_starbase_modules / count_starbase_buildings = { type include_being_constructed count }
    /// (a country, a system, a starbase): its starbases' modules (buildings) of the type, or all
    fn count_items(&self, key: &str, kind: &str, block: Option<&Rc<Script>>, ctx: &Ctx) -> R<Option<f64>> {
        if block.is_none() {
            return Ok(None);
        }
        self.sx.sync()?;
        let ty = param_value(block, "type");
        let building = param_is(block, "include_being_constructed", "yes");
        let mut n = 0u32;
        for sb in self.starbases_of(&self.this(ctx)?)? {
            for k in self.starbase_items(sb, key)? {
                if ty.is_none() || equals_param(Some(&unquote_all(&k)), ty) {
                    n += 1;
                }
            }
            if building {
                for k in self.queued(sb, kind) {
                    if ty.is_none() || equals_param(Some(&k), ty) {
                        n += 1;
                    }
                }
            }
        }
        Ok(Some(n as f64))
    }

    /// a definition (engine.defs)
    fn def(&self, folder: &str, name: &str) -> R<Option<Table>> {
        self.sx.mcall(DEFS, "get", (folder, name))
    }

    /// defs.field(d.block, key)
    fn def_field(&self, d: &Table, key: &str) -> R<Value> {
        let block: Value = d.get("block")?;
        self.sx.mcall(DEFS, "field", (block, key))
    }

    /// a module or building of the starbase with the remote collection modifier
    /// (waystation_remote_collection_add [I])
    fn remote_collection(&self, sb: u32) -> R<bool> {
        for (key, folder) in [("modules", "common/starbase_modules"), ("buildings", "common/starbase_buildings")] {
            for k in self.starbase_items(sb, key)? {
                let Some(d) = self.def(folder, &unquote_all(&k))? else { continue };
                if let Value::Table(m) = self.def_field(&d, "station_modifier")? {
                    for i in 1..=m.raw_len() {
                        let Value::Table(x) = m.raw_get::<Value>(i)? else { continue };
                        if !truthy(&x.raw_get::<Value>("op")?) {
                            continue;
                        }
                        let Value::Table(k) = x.raw_get::<Value>("key")? else { continue };
                        if k.raw_get::<String>("text")?.contains("remote_collection") {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    /// the base skill (`level`, without bonus_skill_level) of its colonies' governors (the
    /// colony's `governor` [V: the 2212 save]) the limit holds for, summed
    /// (CGovernorsSkillInSystemTrigger::GetTriggerValue 0x3c39ca0: CGalacticObject::ForEachColony,
    /// the limit evaluated per governor [V the walk; I the sum])
    fn governors_skill(&self, block: Option<&Rc<Script>>, ctx: &Ctx) -> R<Option<f64>> {
        let Some(sid) = self.this_of(ctx, "system")? else { return Ok(None) };
        self.sx.sync()?;
        let limit = param_block(block, "limit");
        let s = self.obj("system", sid);
        let mut cols: Vec<u32> = self.list(s, "colonies").iter().filter_map(|v| lua_tonumber(v.as_bytes())).map(|n| n as u32).collect();
        if cols.is_empty() {
            for p in self.planets(s) {
                cols.extend(self.planet_colony(p)?);
            }
        }
        let mut total = 0.0;
        for col in cols {
            let Some(g) = self.ref_at(self.obj("colony", col), "governor") else { continue };
            let Some(l) = self.obj("leader", g) else { continue };
            let holds = match limit {
                Some(x) => self.sx.eval_trigger(x, &self.pushed(ctx, "leader", g)?, &[])?,
                None => true,
            };
            if holds {
                total += self.num_at(Some(l), "level").unwrap_or(0.0);
            }
        }
        Ok(Some(total))
    }

    /// the active gateways of the galaxy (bypass type gateway, active), or an owner's
    fn active_gateways(&self, owner: Option<u32>) -> R<f64> {
        let mut n = 0u32;
        for bid in self.all("bypass") {
            let b = self.obj("bypass", bid);
            if b.is_some() && self.unq_at(b, "type").as_deref() == Some("gateway") && self.is(b, "active", "yes") {
                match owner {
                    None => n += 1,
                    Some(o) => {
                        if let Some(sid) = self.bypass_system(bid) {
                            if self.system_owner(sid)? == Some(o) {
                                n += 1;
                            }
                        }
                    }
                }
            }
        }
        Ok(n as f64)
    }

    fn mega(&self, sc: &Scope) -> Option<Block> {
        self.obj("megastructure", self.of(sc, "megastructure")?)
    }

    fn bypass_block(&self, sc: &Scope) -> Option<Block> {
        self.obj("bypass", self.of(sc, "bypass")?)
    }

    /// a country's, ship's, megastructure's or species' `graphical_culture` (a megastructure's
    /// owner's; a species' class's [I])
    fn culture_of(&self, sc: Option<&Scope>) -> R<Option<String>> {
        let Some(sc) = sc.filter(|s| !s.is_none()) else { return Ok(None) };
        let kind = self.kind(sc);
        let id = self.id(sc);
        let o = match &*kind {
            "megastructure" => {
                let owner = self.ref_at(id.and_then(|id| self.obj("megastructure", id)), "owner");
                owner.and_then(|c| self.obj("country", c))
            }
            "species" => {
                let cls = self.unq_at(id.and_then(|id| self.obj("species", id)), "class");
                let Some(cls) = cls else { return Ok(None) };
                let Some(d) = self.def("common/species_classes", &cls)? else { return Ok(None) };
                return Ok(unq_lua(&self.def_field(&d, "graphical_culture")?));
            }
            other => {
                let kinds: Table = self.sx.module("engine.world")?.get("KINDS")?;
                let name: Option<String> = kinds.get(other)?;
                id.and_then(|id| self.obj(name.as_deref().unwrap_or(other), id))
            }
        };
        Ok(self.unq_at(o, "graphical_culture"))
    }

    /// total_system_workforce_with_job_tag = { tags = { } limit = { } value } (a system): the
    /// workforce of its colonies' jobs carrying every tag, the colonies the limit holds for [I]
    fn workforce_total(&self, block: Option<&Rc<Script>>, ctx: &Ctx) -> R<Option<f64>> {
        let (Some(sid), Some(_)) = (self.this_of(ctx, "system")?, block) else { return Ok(None) };
        self.sx.sync()?;
        // (the tags are the script's own block: its bare values)
        let mut tags = Vec::new();
        if let Some(tb) = param_block(block, "tags") {
            let t = self.sx.lh(&tb.lua)?;
            for i in 1..=t.raw_len() {
                let Value::Table(x) = t.raw_get::<Value>(i)? else { continue };
                if let Some(s) = x.raw_get::<Option<String>>("text")? {
                    tags.push(unquote_all(&s));
                }
            }
        }
        let limit = param_block(block, "limit");
        let mut total = 0.0;
        for p in self.planets(self.obj("system", sid)) {
            let Some(col) = self.planet_colony(p)? else { continue };
            if let Some(l) = limit {
                if !self.sx.eval_trigger(l, &self.pushed(ctx, "colony", col)?, &[])? {
                    continue;
                }
            }
            for jid in self.w.all("pop_jobs") {
                let Some(j) = self.w.object("pop_jobs", jid) else { continue };
                if self.num_at(Some(j), "planet") != Some(col as f64) {
                    continue;
                }
                let d = match self.unq_at(Some(j), "type") {
                    Some(jt) => self.def("common/pop_jobs", &jt)?,
                    None => None,
                };
                let mut have = HashSet::new();
                if let Some(d) = &d {
                    if let Value::Table(t) = self.def_field(d, "tags")? {
                        for i in 1..=t.raw_len() {
                            let Value::Table(x) = t.raw_get::<Value>(i)? else { continue };
                            if let Some(s) = x.raw_get::<Option<String>>("text")? {
                                have.insert(unquote_all(&s));
                            }
                        }
                    }
                }
                if !tags.is_empty() && tags.iter().all(|t| have.contains(t)) {
                    total += self.num_at(Some(j), "workforce").unwrap_or(0.0);
                }
            }
        }
        Ok(Some(total))
    }

    // -----------------------------------------------------------------------------------------
    // effects' helpers

    /// queued to the engine (eval.objects.push) and applied at once
    fn engine(&self, t: Table) -> R<()> {
        let objects: Table = self.sx.m.get("objects")?;
        let push: Function = objects.get("push")?;
        push.call::<()>(t)?;
        self.sx.sync()
    }

    fn script_work(&self) -> R<()> {
        let n: f64 = self.sx.stats.raw_get("script")?;
        self.sx.stats.raw_set("script", n + 1.0)
    }

    /// `ctx.this ~= NONE and ctx.this.kind == kind`: the scope's id, as the Lua has it
    fn this_id(&self, ctx: &Ctx, kind: &str) -> R<Option<Value>> {
        let this = self.this(ctx)?;
        if !this.is_none() && self.sx.kind_is(&this, kind) {
            Ok(Some(self.sx.id_of(&this)?))
        } else {
            Ok(None)
        }
    }

    fn getvar(&self, sc: &Option<Scope>, name: &str) -> R<Option<f64>> {
        let f: Function = self.sx.m.get("getvar")?;
        Ok(tonumber(&f.call::<Value>((self.sx.scope_value(sc), name))?))
    }

    fn setvar(&self, ctx: &Ctx, name: &str, v: f64) -> R<()> {
        let f: Function = self.sx.m.get("setvar")?;
        f.call((self.sx.scope_value(&self.sx.this(ctx)?), name, v))
    }

    fn new_handle(&self) -> R<Value> {
        self.sx.e_call("new_handle", ())
    }

    /// E.resolve(h), when it names an object
    fn resolve_handle(&self, h: &Value) -> R<Option<Value>> {
        let id = self.sx.e_call("resolve", h.clone())?;
        Ok(truthy(&id).then_some(id))
    }

    /// `p.effect`'s block run in the new object
    fn run_in(&self, effect: Option<&Rc<Script>>, kind: &str, id: &Value, ctx: &Ctx) -> R<()> {
        match effect {
            Some(b) => {
                let sc = self.sx.sc(kind, id)?;
                self.sx.eval_effect(b, &self.sx.push(ctx, Some(sc)), &[])
            }
            None => Ok(()),
        }
    }

    fn country_param(&self, x: Option<&Rc<Stmt>>, ctx: &Ctx) -> R<Option<u32>> {
        Ok(self.tgt_of(x, ctx)?.and_then(|t| self.of(&t, "country")))
    }

    /// the planet a station goes to: a planet's (a colony's carrier), a system's star
    fn station_planet(&self, ctx: &Ctx) -> R<Option<u32>> {
        let this = self.this(ctx)?;
        if this.is_none() {
            return Ok(None);
        }
        self.sx.sync()?;
        if let Some(sid) = self.of(&this, "system") {
            return self.rt_id("star_planet", sid);
        }
        Ok(match self.carrier_of_scope(&this)? {
            Some((kind, id)) if kind == "planet" => id,
            _ => None,
        })
    }

    /// the place of a moved or spawned system: a system min_jumps..max_jumps from the scope's (one
    /// drawn), then min_distance..max_distance from it at a drawn angle [I]; no system
    /// (no_scope): the galaxy's centre
    fn place(&self, p: Option<&Rc<Script>>, ctx: &Ctx) -> R<(f64, f64)> {
        let base = self.system_of_this(ctx)?;
        let (mut x, mut y) = (0.0, 0.0);
        if let Some(base) = base {
            let lo = self.num_of(param(p, "min_jumps"), ctx)?.unwrap_or(0.0);
            let hi = self.num_of(param(p, "max_jumps"), ctx)?.unwrap_or(0.0);
            let mut dist: HashMap<u32, f64> = HashMap::from([(base, 0.0)]);
            let mut queue = vec![base];
            let mut at = Vec::new();
            let mut i = 0;
            while i < queue.len() {
                let s = queue[i];
                i += 1;
                let d = dist[&s];
                if d >= lo && d <= hi {
                    at.push(s);
                }
                if d < hi {
                    for n in self.hyperlanes(s)? {
                        if let std::collections::hash_map::Entry::Vacant(v) = dist.entry(n) {
                            v.insert(d + 1.0);
                            queue.push(n);
                        }
                    }
                }
            }
            let pick = if at.is_empty() {
                base
            } else {
                let k = ((self.rand()? * at.len() as f64).floor() as usize + 1).min(at.len());
                at[k - 1]
            };
            (x, y) = self.coord(pick).unwrap_or((0.0, 0.0));
        }
        let dmin = self.num_of(param(p, "min_distance"), ctx)?.unwrap_or(0.0);
        let dmax = self.num_of(param(p, "max_distance"), ctx)?.unwrap_or(0.0);
        let d = dmin + self.rand()? * crate::script::value::lua_max(0.0, dmax - dmin);
        let a = self.rand()? * 2.0 * std::f64::consts::PI;
        Ok((x + d * a.cos(), y + d * a.sin()))
    }

    /// the store and ids of the objects a graphical effect writes
    fn graphical_targets(&self, sc: &Scope) -> R<(String, Table)> {
        let lua = self.sx.lua()?;
        let kind = self.kind(sc);
        if &*kind == "fleet" {
            let ships: Table = match self.id(sc) {
                Some(id) => self.rt("fleet_ships", id)?,
                None => lua.create_table()?,
            };
            return Ok(("ship".to_string(), ships));
        }
        let ids = lua.create_table()?;
        if &*kind == "starbase" {
            let s = self.id(sc).and_then(|id| self.obj("starbase", id));
            if let Some(st) = self.ref_at(s, "station") {
                ids.raw_set(1, st)?;
            }
            return Ok(("ship".to_string(), ids));
        }
        ids.raw_set(1, self.sx.id_of(sc)?)?;
        Ok((kind.to_string(), ids))
    }

    /// the colony of the scope and its system
    fn colony_and_system(&self, ctx: &Ctx) -> R<(Option<u32>, Option<u32>)> {
        let this = self.this(ctx)?;
        if this.is_none() {
            return Ok((None, None));
        }
        self.sx.sync()?;
        let col = self.colony_of_scope(&this)?;
        Ok((col, self.system_of(Some(&this))?))
    }
}

// ---------------------------------------------------------------------------------------------
// lists (each gives every_ / random_ / ordered_ / any_ / count_ <name>)

/// the scope a list is asked in, which the Lua indexes
fn list_scope(sc: Option<&Scope>) -> R<&Scope> {
    match sc {
        Some(s) => Ok(s),
        None => err("attempt to index local 'sc' (a nil value)"),
    }
}

/// every object of a kind
fn every(sx: &Sx, kind: &str) -> R<Vec<Scope>> {
    let h = h(sx)?;
    sx.sync()?;
    h.scopes(kind, &h.all(kind))
}

/// ambient_object: every ambient object (the `ambient_object` store)
fn l_ambient_object(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    every(sx, "ambient_object")
}

/// bypass: every bypass of the galaxy
fn l_bypass(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    every(sx, "bypass")
}

/// galaxy_sector: every sector
fn l_galaxy_sector(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    every(sx, "sector")
}

/// megastructure: every megastructure of the galaxy
fn l_megastructure(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    every(sx, "megastructure")
}

/// available_debris (a country): the debris of the special projects available to it (the debris'
/// `country` / `countries` [I]: a debris without them counts for every country)
fn l_available_debris(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(c) = sc.and_then(|s| h.of(s, "country")) else { return Ok(Vec::new()) };
    sx.sync()?;
    let mut out = Vec::new();
    for id in h.all("debris") {
        let Some(d) = h.obj("debris", id) else { continue };
        let own = h.ref_at(Some(d), "country");
        let listed = h.list(Some(d), "countries");
        if (own.is_none() && listed.is_empty()) || own == Some(c) || listed.iter().any(|v| id_of_text(v) == Some(c)) {
            out.push(h.scope("debris", id)?);
        }
    }
    Ok(out)
}

/// bypass_in_system (a system): the bypasses whose holder is in it
fn l_bypass_in_system(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(sid) = h.of(list_scope(sc)?, "system") else { return Ok(Vec::new()) };
    sx.sync()?;
    h.scopes("bypass", &h.bypasses_in_system(sid))
}

/// country_neighbor_to_system (a system): the owners of the systems one jump away, bypasses
/// included (the documentation), each once
fn l_country_neighbor_to_system(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(sid) = h.of(list_scope(sc)?, "system") else { return Ok(Vec::new()) };
    sx.sync()?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for s2 in h.neighbours(sid, true)? {
        if let Some(o) = h.system_owner(s2)? {
            if !seen.contains(&o) && h.obj("country", o).is_some() {
                seen.insert(o);
                out.push(h.scope("country", o)?);
            }
        }
    }
    Ok(out)
}

/// neighbor_system_euclidean (a system): the systems nearest to it by distance (not by
/// hyperlanes), nearest first, within NGameplay's SYSTEM_BOTTLENECK_RADIUS-like radius [I: the
/// systems within 2 x the mean hyperlane length of it]
fn l_neighbor_system_euclidean(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(me) = h.of(list_scope(sc)?, "system") else { return Ok(Vec::new()) };
    sx.sync()?;
    let Some((x0, y0)) = h.coord(me) else { return Ok(Vec::new()) };
    let lanes = h.blocks(h.sub(h.obj("system", me), "hyperlane"));
    let mut total = 0.0;
    for &l in &lanes {
        total += h.num_at(Some(l), "length").unwrap_or(0.0);
    }
    let radius = 2.0 * if lanes.is_empty() { 30.0 } else { total / lanes.len() as f64 };
    let mut near = Vec::new();
    for sid in h.all("system") {
        if sid == me {
            continue;
        }
        if let Some((x, y)) = h.coord(sid) {
            let d = ((x - x0) * (x - x0) + (y - y0) * (y - y0)).sqrt();
            if d <= radius {
                near.push((sid, d));
            }
        }
    }
    luasort::sort_by(&mut near, |a, b| a.1 < b.1).map_err(|_| mlua::Error::RuntimeError("invalid order function for sorting".into()))?;
    near.into_iter().map(|(sid, _)| h.scope("system", sid)).collect()
}

/// pre_ftl_within_border / observed_pre_ftl_within_border (a country or a sector)
fn l_pre_ftl_within_border(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    h(sx)?.pre_ftl(list_scope(sc)?, false)
}

fn l_observed_pre_ftl_within_border(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    h(sx)?.pre_ftl(list_scope(sc)?, true)
}

/// owned_sector (a country): its sectors
fn l_owned_sector(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    h(sx)?.owned_sectors(sc)
}

/// rim_system: the galaxy's rim systems
fn l_rim_system(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    sx.sync()?;
    h.scopes("system", &h.rim_systems())
}

/// starbase_in_network (a starbase): the starbases of its waystation network
fn l_starbase_in_network(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(sb) = h.of(list_scope(sc)?, "starbase") else { return Ok(Vec::new()) };
    sx.sync()?;
    h.scopes("starbase", &h.network_members(sb))
}

/// starbase_in_system (a system): its `starbases` [V]
fn l_starbase_in_system(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(sid) = h.of(list_scope(sc)?, "system") else { return Ok(Vec::new()) };
    sx.sync()?;
    h.scopes("starbase", &h.system_list(sid, "starbases")?)
}

/// a cosmic storm's list of systems [I: no storm in the 2210 save]
fn storm_systems(sx: &Sx, sc: Option<&Scope>, key: &str) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let sc = list_scope(sc)?;
    if !sx.kind_is(sc, "cosmic_storm") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    let st = h.id(sc).and_then(|id| h.obj("cosmic_storm", id));
    h.scopes("system", &h.refs(st, key))
}

fn l_system_within_storm(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    storm_systems(sx, sc, "systems")
}

fn l_system_added_to_storm(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    storm_systems(sx, sc, "systems_added")
}

fn l_system_removed_from_storm(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    storm_systems(sx, sc, "systems_removed")
}

/// system_with_aura (a country): the systems its psionic auras cover
fn l_system_with_aura(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    h(sx)?.systems_with_aura(sc)
}

/// system_in_cluster: the systems of the cluster the scope's system is in (`clusters = { { id
/// position radius objects = { } } }` [V])
fn l_system_in_cluster(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let h = h(sx)?;
    let Some(sid) = h.system_of(sc)? else { return Ok(Vec::new()) };
    let holder = h.w.meta("clusters").and_then(V::block);
    for c in h.blocks(holder) {
        let ids = h.refs(Some(c), "objects");
        if ids.contains(&sid) {
            return h.scopes("system", &ids);
        }
    }
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------------------------
// scope links

/// the scope a link is followed from, which the Lua indexes
fn link_scope(cur: Option<&Scope>) -> R<&Scope> {
    match cur {
        Some(s) => Ok(s),
        None => err("attempt to index local 'cur' (a nil value)"),
    }
}

/// aura_owner (a system): the country of the psionic aura covering it
fn k_aura_owner(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let h = h(sx)?;
    let cur = link_scope(cur)?;
    if !sx.kind_is(cur, "system") {
        return Ok(None);
    }
    sx.sync()?;
    let c = h.ref_at(h.aura_of_system(h.id(cur)), "country");
    h.existing("country", c)
}

/// last_created_system / last_created_ambient_object: the game's last created (the save's
/// top-level `last_created_system`, `last_created_ambient_object` [V]; this run's own creations
/// first)
fn last_created(sx: &Sx, ctx: &Ctx, name: &str, kind: &str) -> R<Option<Scope>> {
    let h = h(sx)?;
    let created = match sx.field(ctx, F::Created)? {
        Value::Table(t) => t.get::<Value>(kind)?,
        _ => Value::Nil,
    };
    if truthy(&created) && sx.e_fn("resolve")?.is_some() {
        sx.sync()?;
        if let Some(id) = h.resolve_handle(&created)? {
            if let Some(s) = h.existing(kind, tonumber(&id).map(|n| n as u32))? {
                return Ok(Some(s));
            }
        }
    }
    let id = id_of_num(h.tonum(h.w.meta(name)));
    h.existing(kind, id)
}

fn k_last_created_system(sx: &Sx, _: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    last_created(sx, ctx, "last_created_system", "system")
}

fn k_last_created_ambient_object(sx: &Sx, _: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    last_created(sx, ctx, "last_created_ambient_object", "ambient_object")
}

/// lock_country (a bypass): the country that locked it (`lock_country` [V])
fn k_lock_country(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let h = h(sx)?;
    let cur = link_scope(cur)?;
    if !sx.kind_is(cur, "bypass") {
        return Ok(None);
    }
    let c = h.ref_at(h.bypass_block(cur), "lock_country");
    h.existing("country", c)
}

/// mining_station (a planet, a colony, a ship carrier): the mining station fleet in its orbit
/// (the planet's `shipclass_orbital_station` whose class is shipclass_mining_station [I])
fn k_mining_station(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let h = h(sx)?;
    if cur.is_some_and(|c| c.is_none()) {
        return Ok(None);
    }
    sx.sync()?;
    let Some((kind, Some(pid))) = h.carrier_of_scope(link_scope(cur)?)? else { return Ok(None) };
    if kind != "planet" {
        return Ok(None);
    }
    let Some(f) = h.ref_at(h.w.object("planet", pid), "shipclass_orbital_station") else { return Ok(None) };
    let fl = h.obj("fleet", f);
    if fl.is_some() && h.unq_at(fl, "ship_class").as_deref() == Some("shipclass_mining_station") {
        return Ok(Some(h.scope("fleet", f)?));
    }
    Ok(None)
}

/// system_star (any object in a system; a country: its capital's system): the system's primary
/// star (R.star_planet: CGalacticObject::GetStarPlanetObject)
fn k_system_star(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let h = h(sx)?;
    let Some(sid) = h.system_of(cur)? else { return Ok(None) };
    match h.rt_id("star_planet", sid)? {
        Some(p) => Ok(Some(h.scope("planet", p)?)),
        None => Ok(None),
    }
}

/// target_system (a cosmic storm): the system it heads to (`target` [I])
fn k_target_system(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let h = h(sx)?;
    let cur = link_scope(cur)?;
    if !sx.kind_is(cur, "cosmic_storm") {
        return Ok(None);
    }
    let st = h.id(cur).and_then(|id| h.obj("cosmic_storm", id));
    let s = id_of_num(h.tonum(h.at(st, "target").or_else(|| h.at(st, "target_system"))));
    h.existing("system", s)
}

/// owner (a bypass): the owner of its holder, a megastructure's `owner`, else its system's owner
/// [I]; the other scopes: the link before this one (installed only over one: an owner resolved
/// elsewhere is not shadowed)
fn k_owner(sx: &Sx, cur: Option<&Scope>, ctx: &Ctx) -> R<Option<Scope>> {
    let h = h(sx)?;
    let cur = link_scope(cur)?;
    if let Some(bid) = h.of(cur, "bypass") {
        let o = h.sub(h.obj("bypass", bid), "owner");
        let mut c = None;
        if o.is_some() && h.num_at(o, "type") == Some(6.0) {
            let m = h.ref_at(o, "id").and_then(|id| h.obj("megastructure", id));
            c = h.ref_at(m, "owner");
        }
        if c.is_none() {
            if let Some(sid) = h.bypass_system(bid) {
                c = h.system_owner(sid)?;
            }
        }
        return h.existing("country", c);
    }
    match sx.prev("LINKS", "owner") {
        Some(f) => sx.call_link(&Value::Function(f), Some(cur), ctx),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------------------------
// triggers

/// has_asteroid_belt = yes/no (a system): an `asteroid_belts` entry
fn t_has_asteroid_belt(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let b = h.system_field(&this, "asteroid_belts").and_then(V::block);
    Ok(!h.blocks(b).is_empty() == yes(e))
}

/// num_asteroid_belts <op> n (a system)
fn t_num_asteroid_belts(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let b = h.system_field(&this, "asteroid_belts").and_then(V::block);
    h.num_compare(Some(h.blocks(b).len() as f64), e, ctx)
}

/// inner_radius <op> n (a system): its `inner_radius` [V]
fn t_inner_radius(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let v = h.tonum(h.system_field(&h.this(ctx)?, "inner_radius"));
    h.num_compare(v, e, ctx)
}

/// num_planets_in_system <op> n (a system): its planets (the stars included [I])
fn t_num_planets_in_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sid) = h.this_of(ctx, "system")? else { return Ok(false) };
    let n = h.planets(h.obj("system", sid)).len();
    h.num_compare(Some(n as f64), e, ctx)
}

/// num_galaxy_systems <op> n: the galaxy's systems
fn t_num_galaxy_systems(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    sx.sync()?;
    let n = h.all("system").len();
    h.num_compare(Some(n as f64), e, ctx)
}

/// is_rim_system = yes/no (a system): in `rim_galactic_objects`
fn t_is_rim_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let on = h.id(&this).is_some_and(|id| h.rim_systems().contains(&id));
    Ok(on == yes(e))
}

/// is_bridge = yes/no (a system): one of its hyperlanes has `bridge = yes` [V: the save's lanes]
fn t_is_bridge(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sid) = h.this_of(ctx, "system")? else { return Ok(false) };
    let on = h.blocks(h.sub(h.obj("system", sid), "hyperlane")).into_iter().any(|l| h.is(Some(l), "bridge", "yes"));
    Ok(on == yes(e))
}

/// has_presence = yes/no (a system): fleets, a starbase, a megastructure or a colonized planet
fn t_has_presence(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sid) = h.this_of(ctx, "system")? else { return Ok(false) };
    sx.sync()?;
    let mut on = !h.system_list(sid, "fleet_presence")?.is_empty()
        || h.rt_id("primary_starbase", sid)?.is_some()
        || !h.system_list(sid, "megastructures")?.is_empty();
    if !on {
        for p in h.planets(h.obj("system", sid)) {
            if h.planet_colony(p)?.is_some() {
                on = true;
                break;
            }
        }
    }
    Ok(on == yes(e))
}

/// has_environmental_effects (a system): a cosmic storm in it, a nebula over it, or its star
/// class's modifier [I]
fn t_has_environmental_effects(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let sid = h.id(&this);
    let mut on = id_of_num(h.tonum(h.system_field(&this, "storm"))).is_some();
    if !on {
        // in a nebula: the save's top-level `nebula` entries
        if let (Some(root), Some(sid)) = (h.w.root(), sid) {
            on = h.w.fields(root, "nebula").into_iter().filter_map(|i| h.w.block_of(i)).any(|n| {
                h.w.fields(n, "galactic_object").into_iter().any(|g| h.w.text_number(g) == Some(sid as f64))
            });
        }
    }
    if !on {
        if let Some(cls) = h.unq(h.system_field(&this, "star_class")) {
            if let Some(d) = h.def("common/star_classes", &cls)? {
                on = !h.def_field(&d, "modifier")?.is_nil();
            }
        }
    }
    Ok(on == yes(e))
}

/// is_on_border (a system): owned, with a neighbour (one jump) owned by no one or by another [I]
fn t_is_on_border(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sid) = h.this_of(ctx, "system")? else { return Ok(false) };
    sx.sync()?;
    let mut on = false;
    if let Some(o) = h.system_owner(sid)? {
        for s2 in h.hyperlanes(sid)? {
            if h.system_owner(s2)? != Some(o) {
                on = true;
                break;
            }
        }
    }
    Ok(on == yes(e))
}

/// is_bottleneck_system = yes/no (a system): leaving it, the systems within
/// NGameplay.SYSTEM_BOTTLENECK_RADIUS jumps split into more than one part [I]
fn t_is_bottleneck_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sid) = h.this_of(ctx, "system")? else { return Ok(false) };
    sx.sync()?;
    let radius: f64 = h.rt("define", ("NGameplay", "SYSTEM_BOTTLENECK_RADIUS", 4))?;
    // the systems within the radius, the scope left out
    let mut dist: HashMap<u32, f64> = HashMap::from([(sid, 0.0)]);
    let mut queue = vec![sid];
    let mut i = 0;
    while i < queue.len() {
        let s = queue[i];
        i += 1;
        let d = dist[&s];
        if d < radius {
            for n in h.hyperlanes(s)? {
                if let std::collections::hash_map::Entry::Vacant(v) = dist.entry(n) {
                    v.insert(d + 1.0);
                    queue.push(n);
                }
            }
        }
    }
    let mut parts = 0;
    let mut seen = HashSet::from([sid]);
    for start in h.hyperlanes(sid)? {
        if seen.insert(start) {
            parts += 1;
            let mut st = vec![start];
            while let Some(s) = st.pop() {
                for n in h.hyperlanes(s)? {
                    if dist.contains_key(&n) && seen.insert(n) {
                        st.push(n);
                    }
                }
            }
        }
    }
    Ok((parts > 1) == yes(e))
}

/// num_neighbor_systems = { max_distance = n limit = { ... } } <op> n
fn t_num_neighbor_systems(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let block = e.value.block();
    match h.neighbor_count(block, ctx)? {
        Some(n) => h.against(n, block, "count", ctx),
        None => Ok(false),
    }
}

/// closest_system = { min_steps max_steps use_bypasses limit = { } <triggers> }: the nearest
/// system the limit holds for, then the other triggers in it; false without one
fn t_closest_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(block) = e.value.block() else { return Ok(false) };
    let h = h(sx)?;
    sx.sync()?;
    match h.closest(block, ctx)? {
        Some(s) => sx.eval_trigger(block, &sx.push(ctx, Some(s)), CLOSEST_PARAMS),
        None => Ok(false),
    }
}

fn count_starbase(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str, kind: &str) -> R<bool> {
    let h = h(sx)?;
    let block = e.value.block();
    match h.count_items(key, kind, block, ctx)? {
        Some(n) => h.against(n, block, "count", ctx),
        None => Ok(false),
    }
}

fn t_count_starbase_modules(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    count_starbase(sx, e, ctx, "modules", "module")
}

fn t_count_starbase_buildings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    count_starbase(sx, e, ctx, "buildings", "building")
}

/// is_starbase_building_module / _building = <key> (a starbase): an item of it queued
fn building_item(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<bool> {
    let h = h(sx)?;
    let (Some(sb), Some(text)) = (h.this_of(ctx, "starbase")?, e.value.text()) else { return Ok(false) };
    sx.sync()?;
    Ok(h.queued(sb, kind).iter().any(|k| k == text))
}

fn t_is_starbase_building_module(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    building_item(sx, e, ctx, "module")
}

fn t_is_starbase_building_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    building_item(sx, e, ctx, "building")
}

/// is_starbase_type = <type> (a starbase): its `type` [V: the save's sshipyard, sfortress ...]
fn t_is_starbase_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let o = h.this_of(ctx, "starbase")?.and_then(|sb| h.obj("starbase", sb));
    Ok(o.is_some() && h.unq_at(o, "type").as_deref() == e.value.text())
}

/// starbase_buildable_is_in_queue_before = { first second } (a starbase): first queued ahead of
/// second (true with only the first queued)
fn t_starbase_buildable_is_in_queue_before(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let (Some(sb), Some(block)) = (h.this_of(ctx, "starbase")?, e.value.block()) else { return Ok(false) };
    sx.sync()?;
    let (first, second) = (param_value(Some(block), "first"), param_value(Some(block), "second"));
    let q = h.ref_at(h.obj("starbase", sb), "build_queue");
    let qb = q.and_then(|q| h.w.object(QUEUES, q));
    let (mut i1, mut i2) = (None, None);
    for (i, v) in h.list(qb, "items").iter().enumerate() {
        let item = lua_tonumber(v.as_bytes()).and_then(|n| h.w.object(ITEMS, n as u32));
        let Some(it) = item else { continue };
        for kind in ["module", "building", "upgrade"] {
            let b = h.sub(Some(it), &format!("buildable_starbase_{kind}"));
            if b.is_some() {
                let k = h.unq_at(b, &format!("starbase_{kind}"));
                if equals_param(k.as_deref(), first) && i1.is_none() {
                    i1 = Some(i);
                }
                if equals_param(k.as_deref(), second) && i2.is_none() {
                    i2 = Some(i);
                }
            }
        }
    }
    Ok(match (i1, i2) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(a), Some(b)) => a < b,
    })
}

/// used_defense_platform_capacity_percent <op> f (a starbase): the platforms (its station fleet's
/// other ships) over starbase_defense_platform_capacity_add
fn t_used_defense_platform_capacity_percent(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sb) = h.this_of(ctx, "starbase")? else { return Ok(false) };
    sx.sync()?;
    let station = h.ref_at(h.obj("starbase", sb), "station");
    let fid = match station {
        Some(s) => h.rt_id("ship_fleet", s)?,
        None => None,
    };
    let used = match fid {
        Some(f) => (h.fleet_ships(f)?.len() as f64 - 1.0).max(0.0),
        None => 0.0,
    };
    let mut cap = 0.0;
    let package: Table = sx.lua()?.globals().get("package")?;
    let loaded: Table = package.get("loaded")?;
    if let Value::Table(econ) = loaded.get::<Value>("engine.economy")? {
        if let Value::Function(f) = econ.get::<Value>("modifiers")? {
            if let Value::Table(m) = f.call::<Value>(("starbase", sb))? {
                cap = tonumber(&m.get::<Value>("starbase_defense_platform_capacity_add")?).unwrap_or(0.0);
            }
        }
    }
    h.num_compare(Some(if cap > 0.0 { used / cap } else { 0.0 }), e, ctx)
}

/// num_starbases <op> n (a country): the starbases it owns
fn t_num_starbases(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(c) = h.this_of(ctx, "country")? else { return Ok(false) };
    sx.sync()?;
    let n = h.rt_ids("country_starbases", c)?.len();
    h.num_compare(Some(n as f64), e, ctx)
}

/// used_starbase_capacity / max_starbase_capacity <op> n (a country): CCountry::
/// CalcStarbaseCapacityUsed, CalcStarbaseCapacity (R)
fn capacity(sx: &Sx, e: &Stmt, ctx: &Ctx, reader: &str) -> R<bool> {
    let h = h(sx)?;
    let Some(c) = h.this_of(ctx, "country")? else { return Ok(false) };
    sx.sync()?;
    let v: f64 = h.rt(reader, c)?;
    h.num_compare(Some(v), e, ctx)
}

fn t_used_starbase_capacity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    capacity(sx, e, ctx, "starbase_capacity_used")
}

fn t_max_starbase_capacity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    capacity(sx, e, ctx, "starbase_capacity")
}

/// starbase_network_size <op> n (a starbase): its waystation network's starbases
fn t_starbase_network_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sb) = h.this_of(ctx, "starbase")? else { return Ok(false) };
    sx.sync()?;
    let n = h.network_members(sb).len();
    h.num_compare(Some(n as f64), e, ctx)
}

/// waystation_has_remote_collection = yes/no (a starbase)
fn t_waystation_has_remote_collection(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sb) = h.this_of(ctx, "starbase")? else { return Ok(false) };
    sx.sync()?;
    Ok(h.remote_collection(sb)? == yes(e))
}

/// waystation_network_has_remote_collection = yes/no (a starbase): any of its network's
fn t_waystation_network_has_remote_collection(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(sb) = h.this_of(ctx, "starbase")? else { return Ok(false) };
    sx.sync()?;
    let mut on = false;
    for m in h.network_members(sb) {
        if h.remote_collection(m)? {
            on = true;
            break;
        }
    }
    Ok(on == yes(e))
}

/// is_preferred_starbase_weapons = <weapon type> (a country): its
/// ai_starbase_weapon_preference_override, else ai_weapon_preference_override [V: the save's
/// country fields]
fn t_is_preferred_starbase_weapons(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let o = h.this_of(ctx, "country")?.and_then(|c| h.obj("country", c));
    let (Some(_), Some(text)) = (o, e.value.text()) else { return Ok(false) };
    let p = h.unq_at(o, "ai_starbase_weapon_preference_override").or_else(|| h.unq_at(o, "ai_weapon_preference_override"));
    Ok(p.as_deref() == Some(text))
}

/// num_sectors <op> n (a country): its sectors
fn t_num_sectors(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    if h.this_of(ctx, "country")?.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let n = h.owned_sectors(Some(&h.this(ctx)?))?.len();
    h.num_compare(Some(n as f64), e, ctx)
}

/// has_sector_type = <type> (a sector): its `type` [V]
fn t_has_sector_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(id) = h.this_of(ctx, "sector")? else { return Ok(false) };
    let s = h.obj("sector", id);
    Ok(s.is_some() && h.unq_at(s, "type").as_deref() == e.value.text())
}

/// governors_skill_in_system = { limit = { <leader triggers> } value <op> n } | <op> n (a system)
fn t_governors_skill_in_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let block = e.value.block();
    let Some(n) = h.governors_skill(block, ctx)? else { return Ok(false) };
    match block {
        None => h.num_compare(Some(n), e, ctx),
        Some(_) => h.against(n, block, "value", ctx),
    }
}

/// is_bypass_type = <type> (a bypass): its `type` [V]
fn t_is_bypass_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let b = h.bypass_block(&h.this(ctx)?);
    Ok(b.is_some() && h.unq_at(b, "type").as_deref() == e.value.text())
}

/// has_lock = yes/no (a bypass): `lock_country` set [V]
fn t_has_lock(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let b = h.bypass_block(&h.this(ctx)?);
    if b.is_none() {
        return Ok(false);
    }
    Ok(h.ref_at(b, "lock_country").is_some() == yes(e))
}

/// can_lock_be_renewed = yes/no (a bypass): locked, not by hand, its days running [I]
fn t_can_lock_be_renewed(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let b = h.bypass_block(&h.this(ctx)?);
    if b.is_none() {
        return Ok(false);
    }
    let on = h.ref_at(b, "lock_country").is_some() && !h.is(b, "is_manual_lock", "yes");
    Ok(on == yes(e))
}

/// num_active_gateways <op> n: the active gateways of the galaxy
fn t_num_active_gateways(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    sx.sync()?;
    let n = h.active_gateways(None)?;
    h.num_compare(Some(n), e, ctx)
}

fn t_num_owned_active_gateways(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let Some(c) = h.this_of(ctx, "country")? else { return Ok(false) };
    sx.sync()?;
    let n = h.active_gateways(Some(c))?;
    h.num_compare(Some(n), e, ctx)
}

/// lgate_enabled: the game's setup enables L-Gates (the galaxy's `lgate_enabled`, else a bypass
/// of type lgate exists [I])
fn t_lgate_enabled(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let v: Value = h.rt("galaxy_field", "lgate_enabled")?;
    let on = match v {
        Value::Nil => h.all("bypass").into_iter().any(|bid| h.unq_at(h.obj("bypass", bid), "type").as_deref() == Some("lgate")),
        Value::String(s) => s.as_bytes() == b"yes".as_slice(),
        _ => false,
    };
    Ok(on == yes(e))
}

/// owns_any_bypass = <type> (a country): a system it owns holds a bypass of the type
fn t_owns_any_bypass(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let (Some(c), Some(text)) = (h.this_of(ctx, "country")?, e.value.text()) else { return Ok(false) };
    sx.sync()?;
    for bid in h.all("bypass") {
        let b = h.obj("bypass", bid);
        if b.is_some() && h.unq_at(b, "type").as_deref() == Some(text) {
            if let Some(sid) = h.bypass_system(bid) {
                if h.system_owner(sid)? == Some(c) {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// has_seen_any_bypass = <type> (a country): its `seen_bypass_types` [V]
fn t_has_seen_any_bypass(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let o = h.this_of(ctx, "country")?.and_then(|c| h.obj("country", c));
    let (Some(_), Some(text)) = (o, e.value.text()) else { return Ok(false) };
    Ok(h.list(o, "seen_bypass_types").iter().any(|v| unquote_all(v) == text))
}

/// has_seen_specific_bypass = <bypass> (a country): its `seen_bypasses` [I]
fn t_has_seen_specific_bypass(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let o = h.this_of(ctx, "country")?.and_then(|c| h.obj("country", c));
    let t = h.target(e, ctx)?;
    let (Some(_), Some(t)) = (o, t) else { return Ok(false) };
    let Some(bid) = h.of(&t, "bypass") else { return Ok(false) };
    Ok(h.refs(o, "seen_bypasses").contains(&bid))
}

/// is_upgrading = yes/no (a megastructure: an upgrade under way, `upgrade` / its build queue has
/// an item [I]; a fleet: a ship of it upgrading, `upgrade_progress` > 0 [I])
fn t_is_upgrading(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let sc = h.this(ctx)?;
    let mut on;
    if sx.kind_is(&sc, "megastructure") {
        let m = h.mega(&sc);
        if m.is_none() {
            return Ok(false);
        }
        on = h.at(m, "upgrade").is_some() || h.at(m, "upgrade_finish_date").is_some();
        let qb = h.ref_at(m, "build_queue").and_then(|q| h.w.object(QUEUES, q));
        if qb.is_some() && !h.list(qb, "items").is_empty() {
            on = true;
        }
    } else if let Some(fid) = h.of(&sc, "fleet") {
        sx.sync()?;
        on = h.fleet_ships(fid)?.into_iter().any(|s| h.num_at(h.obj("ship", s), "upgrade_progress").unwrap_or(0.0) > 0.0);
    } else {
        return Ok(false);
    }
    Ok(on == yes(e))
}

/// `^(%d+)%.(%d+)%.(%d+)$` as days since 0.1.1
fn date_days(d: &str) -> Option<f64> {
    let mut parts = d.split('.');
    let mut next = || {
        let p = parts.next()?;
        if p.is_empty() || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        p.parse::<f64>().ok()
    };
    let (y, mo, da) = (next()?, next()?, next()?);
    if parts.next().is_some() {
        return None;
    }
    Some(y * 360.0 + (mo - 1.0) * 30.0 + da - 1.0)
}

/// upgrade_days_left <op> n (a megastructure): the days to its upgrade's end
/// (`upgrade_finish_date` [I]; none: 0)
fn t_upgrade_days_left(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let m = h.mega(&h.this(ctx)?);
    if m.is_none() {
        return Ok(false);
    }
    let mut left = 0.0;
    if let Some(t) = h.unq_at(m, "upgrade_finish_date").and_then(|d| date_days(&d)) {
        left = crate::script::value::lua_max(0.0, t - h.today()?);
    }
    h.num_compare(Some(left), e, ctx)
}

/// has_overclock = <type> (a megastructure): its `overclock` [I]
fn t_has_overclock(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let m = h.mega(&h.this(ctx)?);
    Ok(m.is_some() && h.unq_at(m, "overclock").as_deref() == e.value.text())
}

/// has_overclock_cooldown = yes/no (a megastructure): its `overclock_cooldown` date ahead of
/// today [I]
fn t_has_overclock_cooldown(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let m = h.mega(&h.this(ctx)?);
    if m.is_none() {
        return Ok(false);
    }
    let until = h.num_at(m, "overclock_cooldown_day").unwrap_or(-1.0);
    Ok((until > h.today()?) == yes(e))
}

/// graphical_culture = <key> / <target> (a country, ship, megastructure, species): its
/// `graphical_culture` against the key or the target's
fn t_graphical_culture(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let mine = h.culture_of(sx.this(ctx)?.as_ref())?;
    let (Some(mine), Some(text)) = (mine, e.value.text()) else { return Ok(false) };
    match h.target(e, ctx)? {
        Some(t) => Ok(h.culture_of(Some(&t))? == Some(mine)),
        None => Ok(mine == text),
    }
}

/// has_psionic_aura = yes/no/<type> (a system)
fn t_has_psionic_aura(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let a = h.aura_of_system(h.id(&this));
    Ok(match e.value.text() {
        Some("yes") => a.is_some(),
        Some("no") => a.is_none(),
        v => a.is_some() && h.unq_at(a, "type").as_deref() == v,
    })
}

/// is_aura_intensity_level = n (a system): its aura's intensity level [I]
fn t_is_aura_intensity_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let a = h.aura_of_system(h.id(&this));
    let lvl = h.tonum(h.at(a, "intensity_level").or_else(|| h.at(a, "level")).or_else(|| h.at(a, "intensity")));
    h.num_compare(lvl, e, ctx)
}

/// monthly_intensity_increase <op> f (a system): its aura's monthly increase [I]
fn t_monthly_intensity_increase(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let v = h.num_at(h.aura_of_system(h.id(&this)), "monthly_intensity_increase").unwrap_or(0.0);
    h.num_compare(Some(v), e, ctx)
}

/// count_systems_with_aura <op> n (a country): the systems its auras cover
fn t_count_systems_with_aura(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    if h.this_of(ctx, "country")?.is_none() {
        return Ok(false);
    }
    let n = h.systems_with_aura(Some(&h.this(ctx)?))?.len();
    h.num_compare(Some(n as f64), e, ctx)
}

/// count_end_cycle_systems <op> n: the systems under an End Cycle aura (the crisis country's) [I]
fn t_count_end_cycle_systems(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let mut n = 0;
    for a in h.auras() {
        if h.unq_at(Some(a), "type").is_some_and(|t| t.contains("end_cycle")) {
            n += h.aura_systems(a).len();
        }
    }
    h.num_compare(Some(n as f64), e, ctx)
}

/// is_storm_active_in_storm_sector (a system): a storm exists whose sector (the storm's
/// `storm_sector` [I]) is the system's
fn t_is_storm_active_in_storm_sector(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if !sx.kind_is(&this, "system") {
        return Ok(false);
    }
    let mine = h.system_field(&this, "storm_sector");
    let on = h.all("cosmic_storm").into_iter().any(|id| {
        let st = h.obj("cosmic_storm", id);
        st.is_some() && (mine.is_none() || h.at(st, "storm_sector") == mine)
    });
    Ok(on == yes(e))
}

/// can_access_system = <system> (a fleet): the system's owner none, the fleet's owner, or one
/// whose borders are open to it (no closed_borders relation [I])
fn t_can_access_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let t = h.target(e, ctx)?;
    let (Some(fid), Some(sid)) = (h.this_of(ctx, "fleet")?, t.and_then(|t| h.of(&t, "system"))) else { return Ok(false) };
    sx.sync()?;
    let o = h.system_owner(sid)?;
    let mine = h.fleet_owner(fid)?;
    if o.is_none() || o == mine {
        return Ok(true);
    }
    // the owner's relation towards the fleet's owner (engine.diplomacy: CRelation's flags)
    let closed: Value = sx.mcall("engine.diplomacy", "flag", (o, mine, "closed_borders"))?;
    Ok(!truthy(&closed))
}

/// is_system_locked = yes/no (a planet carrier, a colony, a ship carrier, a fleet): its
/// `system_locked` [I]
fn t_is_system_locked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let sc = h.this(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    let o = if sx.kind_is(&sc, "fleet") {
        h.id(&sc).and_then(|id| h.obj("fleet", id))
    } else {
        match h.carrier_of_scope(&sc)? {
            Some((kind, Some(id))) => h.obj(&kind, id),
            _ => None,
        }
    };
    if o.is_none() {
        return Ok(false);
    }
    Ok(h.is(o, "system_locked", "yes") == yes(e))
}

/// planet_devastation <op> n (a planet, colony, ship carrier): the colony's `devastation` [I]
fn t_planet_devastation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let col = h.colony_of_scope(&h.this(ctx)?)?;
    let v = h.num_at(col.and_then(|c| h.obj("colony", c)), "devastation").unwrap_or(0.0);
    h.num_compare(Some(v), e, ctx)
}

fn t_total_system_workforce_with_job_tag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let block = e.value.block();
    match h.workforce_total(block, ctx)? {
        Some(n) => h.against(n, block, "value", ctx),
        None => Ok(false),
    }
}

/// must_scavenge = yes/no (a debris): its `must_scavenge` [I]
fn t_must_scavenge(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let d = h.this_of(ctx, "debris")?.and_then(|id| h.obj("debris", id));
    if d.is_none() {
        return Ok(false);
    }
    Ok(h.is(d, "must_scavenge", "yes") == yes(e))
}

/// is_system_connected_to_relay_network = <system> (a system): a path of systems with hyper
/// relays (a megastructure of type hyper_relay*) from the target to the scope's owner's capital
/// [I]
fn t_is_system_connected_to_relay_network(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let h = h(sx)?;
    let t = match h.target(e, ctx)? {
        Some(t) => Some(t),
        None => sx.this(ctx)?,
    };
    let Some(tid) = t.and_then(|t| h.of(&t, "system")) else { return Ok(false) };
    sx.sync()?;
    let from = h.this_of(ctx, "system")?.unwrap_or(tid);
    let Some(owner) = h.system_owner(from)? else { return Ok(false) };
    let Some(cap) = h.capital_system(owner)? else { return Ok(false) };
    let relay = |sid: u32| -> R<bool> {
        for m in h.system_list(sid, "megastructures")? {
            let ty: Option<String> = h.rt("megastructure_type", m)?;
            if ty.is_some_and(|t| t.contains("hyper_relay")) {
                return Ok(true);
            }
        }
        Ok(false)
    };
    if !relay(tid)? {
        return Ok(false);
    }
    let mut seen = HashSet::from([tid]);
    let mut st = vec![tid];
    while let Some(s) = st.pop() {
        if s == cap {
            return Ok(true);
        }
        for n in h.hyperlanes(s)? {
            if !seen.contains(&n) && (relay(n)? || n == cap) {
                seen.insert(n);
                st.push(n);
            }
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------------------------
// effects (engine/script/objects_starbase.lua applies the queued ones)

/// add_variable = { which value } (change_variable's sum)
fn e_add_variable(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    let Some(which) = text_of(param(p, "which")) else { return Ok(()) };
    h.script_work()?;
    let cur = h.getvar(&sx.this(ctx)?, &which)?.unwrap_or(0.0);
    let add = h.num_of(param(p, "value"), ctx)?.unwrap_or(0.0);
    h.setvar(ctx, &which, cur + add)
}

/// round_variable_to_closest = { which value } (to the nearest multiple)
fn e_round_variable_to_closest(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    let which = text_of(param(p, "which"));
    let step = h.num_of(param(p, "value"), ctx)?;
    let (Some(which), Some(step)) = (which, step) else { return Ok(()) };
    if step == 0.0 {
        return Ok(());
    }
    h.script_work()?;
    let v = h.getvar(&sx.this(ctx)?, &which)?.unwrap_or(0.0);
    h.setvar(ctx, &which, (v / step + 0.5).floor() * step)
}

/// set_variable_to_random_value = { which min max rounded } (the scope's draw [I])
fn e_set_variable_to_random_value(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    let Some(which) = text_of(param(p, "which")) else { return Ok(()) };
    let lo = h.num_of(param(p, "min"), ctx)?.unwrap_or(0.0);
    let hi = h.num_of(param(p, "max"), ctx)?.unwrap_or(1.0);
    h.script_work()?;
    let mut v = lo + h.rand()? * (hi - lo);
    if param_is(p, "rounded", "yes") {
        v = (v + 0.5).floor();
    }
    h.setvar(ctx, &which, v)
}

/// set_saved_date = { key days_from_present expires } (a flag named key, its date saved in the
/// variable of that name as days since 0.1.1 [I])
fn e_set_saved_date(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    let Some(key) = text_of(param(p, "key")) else { return Ok(()) };
    h.script_work()?;
    let expires = h.num_of(param(p, "expires"), ctx)?;
    sx.store_call("set_flag", (sx.scope_value(&sx.this(ctx)?), key.as_str(), expires))?;
    let today = h.today()?;
    let days = h.num_of(param(p, "days_from_present"), ctx)?.unwrap_or(0.0);
    h.setvar(ctx, &key, today + days)
}

/// set_spawn_system_batch = begin/end: the game batches spawn_system's map work; no state of its
/// own (the documentation)
fn e_set_spawn_system_batch(sx: &Sx, e: &Stmt, _: &Ctx) -> R<()> {
    if matches!(e.value.text(), Some("begin" | "end")) {
        h(sx)?.script_work()?;
    }
    Ok(())
}

/// closest_system = { min_steps max_steps use_bypasses limit <effects> }: the effects in the
/// nearest system the limit holds for
fn e_closest_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(block) = e.value.block() else { return Ok(()) };
    let h = h(sx)?;
    sx.sync()?;
    match h.closest(block, ctx)? {
        Some(s) => sx.eval_effect(block, &sx.push(ctx, Some(s)), CLOSEST_PARAMS),
        None => Ok(()),
    }
}

/// set_starbase_<kind> = { slot <kind> }
fn set_item(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "starbase")? else { return Ok(()) };
    let p = e.value.block();
    let item = text_of(param(p, kind));
    let slot = h.num_of(param(p, "slot"), ctx)?;
    let (Some(item), Some(slot)) = (item, slot) else { return Ok(()) };
    h.engine(cmd!(h, "set_starbase_item", "id": id, "kind": kind, "slot": slot, "item": item))
}

/// remove_starbase_<kind> = { slot (default all) <kind> }
fn remove_item(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "starbase")? else { return Ok(()) };
    let p = e.value.block();
    let slot = match param(p, "slot") {
        Some(x) if x.value.text() != Some("all") => h.num_of(Some(x), ctx)?,
        _ => None,
    };
    h.engine(cmd!(h, "remove_starbase_item", "id": id, "kind": kind, "slot": slot, "item": text_of(param(p, kind))))
}

/// remove_random_starbase_<kind> = { type count }
fn remove_random_item(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "starbase")? else { return Ok(()) };
    let p = e.value.block();
    let item = text_of(param(p, "type"));
    let count = h.num_of(param(p, "count"), ctx)?.unwrap_or(1.0);
    h.engine(cmd!(h, "remove_starbase_item", "id": id, "kind": kind, "item": item, "random": true, "count": count))
}

fn e_set_starbase_module(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_item(sx, e, ctx, "module")
}
fn e_set_starbase_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_item(sx, e, ctx, "building")
}
fn e_remove_starbase_module(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    remove_item(sx, e, ctx, "module")
}
fn e_remove_starbase_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    remove_item(sx, e, ctx, "building")
}
fn e_remove_random_starbase_module(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    remove_random_item(sx, e, ctx, "module")
}
fn e_remove_random_starbase_building(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    remove_random_item(sx, e, ctx, "building")
}

fn component(sx: &Sx, e: &Stmt, ctx: &Ctx, add: bool) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "starbase")? else { return Ok(()) };
    let Some(c) = text_of(param(e.value.block(), "component")) else { return Ok(()) };
    h.engine(cmd!(h, "starbase_component", "id": id, "component": c, "add": add))
}

fn e_add_starbase_component(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    component(sx, e, ctx, true)
}
fn e_remove_starbase_component(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    component(sx, e, ctx, false)
}

fn e_set_starbase_size(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let (Some(id), Some(text)) = (h.this_id(ctx, "starbase")?, e.value.text()) else { return Ok(()) };
    h.engine(cmd!(h, "set_starbase_size", "id": id, "size": unquote_all(text)))
}

fn set_ai_ratio(sx: &Sx, e: &Stmt, ctx: &Ctx, what: &str) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "country")? else { return Ok(()) };
    let v = sx.eval_value(e, ctx)?;
    h.engine(cmd!(h, "ai_starbase_override", "id": id, "what": what, "value": v, "quoted": false))
}

fn e_set_ai_starbase_armor_ratio(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_ai_ratio(sx, e, ctx, "armor_ratio")
}
fn e_set_ai_starbase_shields_ratio(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_ai_ratio(sx, e, ctx, "shields_ratio")
}
fn e_set_ai_starbase_weapon_preference(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "country")? else { return Ok(()) };
    let Some(text) = e.value.text() else { return Ok(()) };
    h.engine(cmd!(h, "ai_starbase_override", "id": id, "what": "weapon_preference", "value": unquote_all(text), "quoted": true))
}

fn clear_ai(sx: &Sx, e: &Stmt, ctx: &Ctx, what: &str) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "country")? else { return Ok(()) };
    if e.value.text() != Some("yes") {
        return Ok(());
    }
    h.engine(cmd!(h, "ai_starbase_override", "id": id, "what": what))
}

fn e_clear_ai_starbase_armor_ratio(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    clear_ai(sx, e, ctx, "armor_ratio")
}
fn e_clear_ai_starbase_shields_ratio(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    clear_ai(sx, e, ctx, "shields_ratio")
}
fn e_clear_ai_starbase_weapon_preference(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    clear_ai(sx, e, ctx, "weapon_preference")
}

fn e_add_seen_bypass_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let (Some(id), Some(text)) = (h.this_id(ctx, "country")?, e.value.text()) else { return Ok(()) };
    h.engine(cmd!(h, "add_seen_bypass", "id": id, "bypass_type": unquote_all(text)))
}

fn e_add_seen_bypass(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let t = h.target(e, ctx)?;
    let Some(id) = h.this_id(ctx, "country")? else { return Ok(()) };
    let Some(bid) = t.and_then(|t| h.of(&t, "bypass")) else { return Ok(()) };
    h.engine(cmd!(h, "add_seen_bypass", "id": id, "bypass": bid))
}

fn e_set_closed_borders(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "country")? else { return Ok(()) };
    let p = e.value.block();
    let Some(who) = h.country_param(param(p, "who"), ctx)? else { return Ok(()) };
    let status = yes_of(param(p, "status"), true);
    let forced = h.num_of(param(p, "forced"), ctx)?;
    h.engine(cmd!(h, "set_closed_borders", "id": id, "who": who, "status": status, "forced": forced))
}

/// add_hyperlane / remove_hyperlane = { from to }
fn hyperlane(sx: &Sx, e: &Stmt, ctx: &Ctx, ty: &str) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    let a = h.tgt_of(param(p, "from"), ctx)?;
    let b = h.tgt_of(param(p, "to"), ctx)?;
    let sa = match &a {
        Some(a) => h.system_of(Some(a))?,
        None => None,
    };
    let sb = match &b {
        Some(b) => h.system_of(Some(b))?,
        None => None,
    };
    let (Some(from), Some(to)) = (sa, sb) else { return Ok(()) };
    h.engine(cmd!(h, ty, "from": from, "to": to))
}

fn e_add_hyperlane(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    hyperlane(sx, e, ctx, "add_hyperlane")
}
fn e_remove_hyperlane(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    hyperlane(sx, e, ctx, "remove_hyperlane")
}

/// add_asteroid_belt / set_asteroid_belt = { type radius }
fn asteroid_belt(sx: &Sx, e: &Stmt, ctx: &Ctx, set: bool) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "system")? else { return Ok(()) };
    let p = e.value.block();
    let belt = text_of(param(p, "type"));
    let radius = h.num_of(param(p, "radius"), ctx)?;
    let (Some(belt), Some(radius)) = (belt, radius) else { return Ok(()) };
    h.engine(cmd!(h, "asteroid_belt", "id": id, "belt": belt, "radius": radius, "set": set))
}

fn e_add_asteroid_belt(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    asteroid_belt(sx, e, ctx, false)
}
fn e_set_asteroid_belt(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    asteroid_belt(sx, e, ctx, true)
}

fn e_set_star_class(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let (Some(id), Some(text)) = (h.this_id(ctx, "system")?, e.value.text()) else { return Ok(()) };
    h.engine(cmd!(h, "set_star_class", "id": id, "class": unquote_all(text)))
}

fn mega_target(h: &H, e: &Stmt, ctx: &Ctx) -> R<Option<u32>> {
    Ok(h.target(e, ctx)?.and_then(|t| h.of(&t, "megastructure")))
}

fn e_remove_megastructure(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    match mega_target(&h, e, ctx)? {
        Some(m) => h.engine(cmd!(h, "remove_megastructure", "id": m)),
        None => Ok(()),
    }
}

fn e_destroy_ambient_object(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    match h.target(e, ctx)?.and_then(|t| h.of(&t, "ambient_object")) {
        Some(id) => h.engine(cmd!(h, "destroy_ambient_object", "id": id)),
        None => Ok(()),
    }
}

fn e_activate_gateway(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    match mega_target(&h, e, ctx)? {
        Some(m) => h.engine(cmd!(h, "activate_gateway", "id": m)),
        None => Ok(()),
    }
}

fn e_link_to(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let m = mega_target(&h, e, ctx)?;
    match (h.this_id(ctx, "megastructure")?, m) {
        (Some(id), Some(m)) => h.engine(cmd!(h, "link_to", "id": id, "target": m)),
        _ => Ok(()),
    }
}

/// create_bypass = { owner type effect }: the effect runs in the new bypass
fn e_create_bypass(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "megastructure")? else { return Ok(()) };
    let p = e.value.block();
    let Some(ty) = text_of(param(p, "type")) else { return Ok(()) };
    let handle = h.new_handle()?;
    h.engine(cmd!(h, "create_bypass", "id": id, "bypass_type": ty, "handle": handle.clone()))?;
    match h.resolve_handle(&handle)? {
        Some(new) => h.run_in(param_block(p, "effect"), "bypass", &new, ctx),
        None => Ok(()),
    }
}

fn e_lock_bypass(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "bypass")? else { return Ok(()) };
    let p = e.value.block();
    let Some(country) = h.country_param(param(p, "country"), ctx)? else { return Ok(()) };
    let duration = h.num_of(param(p, "duration"), ctx)?;
    h.engine(cmd!(h, "lock_bypass", "id": id, "country": country, "duration": duration))
}

fn e_renew_bypass_lock(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    match h.this_id(ctx, "bypass")? {
        Some(id) if e.value.text() == Some("yes") => h.engine(cmd!(h, "lock_bypass", "id": id, "renew": true)),
        _ => Ok(()),
    }
}

fn e_upgrade_megastructure_to(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    match (h.this_id(ctx, "megastructure")?, e.value.text()) {
        (Some(id), Some(to)) => h.engine(cmd!(h, "upgrade_megastructure", "id": id, "to": unquote_all(to))),
        _ => Ok(()),
    }
}

fn e_finish_upgrade(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    match h.this_id(ctx, "megastructure")? {
        Some(id) if e.value.text() == Some("yes") => h.engine(cmd!(h, "upgrade_megastructure", "id": id, "finish": true)),
        _ => Ok(()),
    }
}

fn e_set_halted(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let days = sx.eval_value(e, ctx)?;
    match h.this_id(ctx, "megastructure")? {
        Some(id) => h.engine(cmd!(h, "set_halted", "id": id, "days": days)),
        None => Ok(()),
    }
}

fn e_set_overclock(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "megastructure")? else { return Ok(()) };
    let (oc, cooldown) = match e.value.text() {
        Some(t) => (Some(unquote_all(t)), true),
        None => {
            let p = e.value.block();
            (text_of(param(p, "overclock")), yes_of(param(p, "cooldown"), true))
        }
    };
    match oc {
        Some(oc) => h.engine(cmd!(h, "set_overclock", "id": id, "overclock": oc, "cooldown": cooldown)),
        None => Ok(()),
    }
}

/// set_owner of a megastructure (the other scopes: the handlers before this one)
fn e_set_owner(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    if let Some(id) = h.this_id(ctx, "megastructure")? {
        return match h.target(e, ctx)?.and_then(|t| h.of(&t, "country")) {
            Some(c) => h.engine(cmd!(h, "set_megastructure_owner", "id": id, "country": c)),
            None => Ok(()),
        };
    }
    match sx.prev("EFF", "set_owner") {
        Some(f) => f.call((sx.lh(&e.lua)?, sx.twin(ctx)?, &*e.lk)),
        None => Ok(()),
    }
}

// the graphical side

fn graphical_field(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str, kinds: &[&str]) -> R<()> {
    let h = h(sx)?;
    let sc = h.this(ctx)?;
    let Some(text) = e.value.text() else { return Ok(()) };
    if sc.is_none() || !kinds.contains(&&*h.kind(&sc)) {
        return Ok(());
    }
    sx.sync()?;
    let (store, ids) = h.graphical_targets(&sc)?;
    h.engine(cmd!(h, "set_object_field", "store": store, "ids": ids, "key": key, "value": unquote_all(text), "quoted": true))
}

fn e_set_graphical_culture(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    graphical_field(sx, e, ctx, "graphical_culture", &["megastructure", "country", "ship", "fleet", "starbase"])
}

fn e_set_animation_state(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    graphical_field(sx, e, ctx, "animation_state", &["megastructure", "ship", "fleet"])
}

fn no_or_yes(e: &Stmt) -> &'static str {
    if yes(e) {
        "yes"
    } else {
        "no"
    }
}

fn e_trigger_megastructure_icon(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "planet")? else { return Ok(()) };
    h.engine(cmd!(h, "set_object_field", "store": "planet", "id": id, "key": "trigger_megastructure_icon", "value": no_or_yes(e)))
}

// colonies, sectors

fn e_set_system_locked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if this.is_none() {
        return Ok(());
    }
    sx.sync()?;
    let Some((kind, id)) = h.carrier_of_scope(&this)? else { return Ok(()) };
    h.engine(cmd!(h, "set_object_field", "store": kind, "id": id, "key": "system_locked", "value": no_or_yes(e)))
}

fn e_set_sector_capital(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text() != Some("yes") {
        return Ok(());
    }
    let h = h(sx)?;
    let (col, sid) = h.colony_and_system(ctx)?;
    let sec = h.ref_at(sid.and_then(|s| h.obj("system", s)), "sector");
    match (col, sec) {
        (Some(col), Some(sec)) => h.engine(cmd!(h, "set_sector_capital", "sector": sec, "colony": col)),
        _ => Ok(()),
    }
}

fn e_create_sector(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text() != Some("yes") {
        return Ok(());
    }
    let h = h(sx)?;
    let (col, sid) = h.colony_and_system(ctx)?;
    let owner = match sid {
        Some(s) => h.system_owner(s)?,
        None => None,
    };
    match (col, sid, owner) {
        (Some(col), Some(sid), Some(owner)) => h.engine(cmd!(h, "create_sector", "system": sid, "colony": col, "owner": owner)),
        _ => Ok(()),
    }
}

/// add_planet_devastation = n: the planet's `devastation` (0..100 [I])
fn e_add_planet_devastation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let n = sx.eval_value(e, ctx)?;
    let this = h.this(ctx)?;
    if this.is_none() {
        return Ok(());
    }
    sx.sync()?;
    let Some((kind, Some(id))) = h.carrier_of_scope(&this)? else { return Ok(()) };
    let p = if kind == "planet" { h.obj("planet", id) } else { None };
    if p.is_none() {
        return Ok(());
    }
    let v = crate::script::value::lua_max(0.0, crate::script::value::lua_min(100.0, h.num_at(p, "devastation").unwrap_or(0.0) + n));
    h.engine(cmd!(h, "set_object_field", "store": "planet", "id": id, "key": "devastation", "value": v))
}

// psionic auras

fn aura_effect(sx: &Sx, e: &Stmt, ctx: &Ctx, op: &str) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "system")? else { return Ok(()) };
    let t = cmd!(h, "psionic_aura", "op": op, "system": id);
    match op {
        "spawn" => {
            // { country } (the documentation) or { owner type } (vanillas: the auras type)
            let p = e.value.block();
            let Some(c) = h.country_param(param(p, "country").or_else(|| param(p, "owner")), ctx)? else { return Ok(()) };
            t.raw_set("country", c)?;
            t.raw_set("aura_type", text_of(param(p, "type")))?;
        }
        "set" | "add" => t.raw_set("value", sx.eval_value(e, ctx)?)?,
        _ => {
            if e.value.text() != Some("yes") {
                return Ok(());
            }
        }
    }
    h.engine(t)
}

fn e_spawn_psionic_aura(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    aura_effect(sx, e, ctx, "spawn")
}
fn e_destroy_psionic_aura(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    aura_effect(sx, e, ctx, "destroy")
}
fn e_set_aura_intensity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    aura_effect(sx, e, ctx, "set")
}
fn e_add_aura_intensity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    aura_effect(sx, e, ctx, "add")
}

// stations, nebulas, systems made or moved, debris

/// create_starbase = { owner size design module building effect } (a planet, a system: its
/// star): the effect runs in the new starbase
fn e_create_starbase(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    let c = h.country_param(param(p, "owner"), ctx)?;
    let pid = h.station_planet(ctx)?;
    let (Some(c), Some(pid)) = (c, pid) else { return Ok(()) };
    let handle = h.new_handle()?;
    h.engine(cmd!(h, "create_starbase", "country": c, "planet": pid, "size": text_of(param(p, "size")),
        "design": text_of(param(p, "design")), "module": text_of(param(p, "module")),
        "building": text_of(param(p, "building")), "handle": handle.clone()))?;
    match h.resolve_handle(&handle)? {
        Some(new) => h.run_in(param_block(p, "effect"), "starbase", &new, ctx),
        None => Ok(()),
    }
}

/// create_mining_station = { owner } (a planet; an astral rift has no orbital station here)
fn e_create_mining_station(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let this = h.this(ctx)?;
    if this.is_none() || sx.kind_is(&this, "astral_rift") {
        return Ok(());
    }
    let c = h.country_param(param(e.value.block(), "owner"), ctx)?;
    let pid = h.station_planet(ctx)?;
    match (c, pid) {
        (Some(c), Some(pid)) => h.engine(cmd!(h, "create_mining_station", "country": c, "planet": pid)),
        _ => Ok(()),
    }
}

/// create_nebula = { name radius effect } (a system): the effect in every system of the nebula
fn e_create_nebula(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "system")? else { return Ok(()) };
    let p = e.value.block();
    let radius = h.num_of(param(p, "radius"), ctx)?.unwrap_or(100.0);
    let t = cmd!(h, "create_nebula", "id": id, "name": text_of(param(p, "name")), "radius": radius);
    h.engine(t.clone())?;
    // (the applier leaves the nebula's systems in the command)
    if let (Value::Table(systems), Some(effect)) = (t.get::<Value>("systems")?, param_block(p, "effect")) {
        for i in 1..=systems.raw_len() {
            let sid: Value = systems.raw_get(i)?;
            h.run_in(Some(effect), "system", &sid, ctx)?;
        }
    }
    Ok(())
}

/// move_system = { target min_jumps max_jumps min_distance max_distance hyperlane
/// reset_terra_incognita } (a system): placed relative to the target's system
fn e_move_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "system")? else { return Ok(()) };
    let p = e.value.block();
    let Some(t) = h.tgt_of(param(p, "target"), ctx)? else { return Ok(()) };
    sx.sync()?;
    let (x, y) = h.place(p, &sx.push(ctx, Some(t)))?;
    h.engine(cmd!(h, "move_system", "id": id, "x": x, "y": y, "hyperlane": yes_of(param(p, "hyperlane"), false)))
}

/// spawn_system = { min_jumps max_jumps min_distance max_distance initializer hyperlane
/// is_discovered } (relative to the scope): the initializer's star class (`class`; random or
/// none: drawn by the star classes' spawn_odds [I]); last_created_system
fn e_spawn_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let p = e.value.block();
    sx.sync()?;
    let (x, y) = h.place(p, ctx)?;
    let init = text_of(param(p, "initializer"));
    let d = match &init {
        Some(i) if i != "random" => h.def("common/solar_system_initializers", i)?,
        _ => None,
    };
    let (mut cls, name) = match &d {
        Some(d) => (unq_lua(&h.def_field(d, "class")?), h.def_field(d, "name")?),
        None => (None, Value::Nil),
    };
    let known = match &cls {
        Some(c) if c != "random" => h.def("common/star_classes", c)?.is_some(),
        _ => false,
    };
    if !known {
        let folder: Table = sx.mcall(DEFS, "folder", "common/star_classes")?;
        let mut pool: Vec<(Vec<u8>, f64)> = Vec::new();
        let mut total = 0.0;
        for pair in folder.pairs::<mlua::String, Table>() {
            let (k, sd) = pair?;
            let w = tonumber(&h.def_field(&sd, "spawn_odds")?).unwrap_or(0.0);
            if w > 0.0 {
                pool.push((k.as_bytes().to_vec(), w));
                // (summed in pairs' order, before the sort: float addition is order-dependent)
                total += w;
            }
        }
        pool.sort_by(|a, b| a.0.cmp(&b.0));
        let mut roll = h.rand()? * total;
        for (k, w) in &pool {
            roll -= w;
            if roll <= 0.0 {
                cls = Some(String::from_utf8_lossy(k).into_owned());
                break;
            }
        }
    }
    let name = match &name {
        Value::String(s) => Some(unquote_all(&s.to_string_lossy())),
        _ => None,
    };
    let handle = h.new_handle()?;
    h.engine(cmd!(h, "spawn_system", "x": x, "y": y, "star_class": cls, "initializer": init, "name": name,
        "hyperlane": yes_of(param(p, "hyperlane"), true), "handle": handle.clone()))?;
    if h.resolve_handle(&handle)?.is_some() {
        let objects: Table = sx.m.get("objects")?;
        let created: Function = objects.get("created")?;
        created.call::<()>((sx.twin(ctx)?, "system", handle))?;
    }
    Ok(())
}

/// spawn_custom_debris = { for should_add_ship_to_debris must_scavenge must_reanimate
/// must_research reset_killed_ship_designs reset_killed_ship_stockpile } (a fleet): a debris of
/// the fleet's ships the trigger holds for (all without one), for the country
fn e_spawn_custom_debris(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let Some(id) = h.this_id(ctx, "fleet")? else { return Ok(()) };
    let p = e.value.block();
    let Some(c) = h.country_param(param(p, "for"), ctx)? else { return Ok(()) };
    sx.sync()?;
    let cond = param_block(p, "should_add_ship_to_debris");
    let mut ships = Vec::new();
    for sid in h.fleet_ships(tonumber(&id).unwrap_or(0.0) as u32)? {
        let holds = match cond {
            Some(b) => sx.eval_trigger(b, &h.pushed(ctx, "ship", sid)?, &[])?,
            None => true,
        };
        if holds {
            ships.push(sid);
        }
    }
    let ships = sx.lua()?.create_sequence_from(ships)?;
    h.engine(cmd!(h, "spawn_debris", "fleet": id, "country": c, "ships": ships,
        "must_scavenge": yes_of(param(p, "must_scavenge"), false), "must_reanimate": yes_of(param(p, "must_reanimate"), false),
        "must_research": yes_of(param(p, "must_research"), false)))
}

/// destroy_and_spawn_debris_for = <country> (a ship or a fleet): its debris, then it is destroyed
fn e_destroy_and_spawn_debris_for(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let h = h(sx)?;
    let t = h.target(e, ctx)?;
    let Some(c) = t.and_then(|t| h.of(&t, "country")) else { return Ok(()) };
    let this = h.this(ctx)?;
    if this.is_none() {
        return Ok(());
    }
    sx.sync()?;
    if let Some(ship) = h.of(&this, "ship") {
        if let Some(fid) = h.rt_id("ship_fleet", ship)? {
            let ships = sx.lua()?.create_sequence_from([ship])?;
            return h.engine(cmd!(h, "spawn_debris", "fleet": fid, "ship": ship, "country": c, "ships": ships, "destroy": true));
        }
    } else if let Some(fid) = h.of(&this, "fleet") {
        let ships: Table = h.rt("fleet_ships", fid)?;
        return h.engine(cmd!(h, "spawn_debris", "fleet": fid, "country": c, "ships": ships, "destroy": true));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// values (complex_trigger_modifier's `trigger = <name> parameters = { }`: eval.TVAL, e.value the
// parameter block): the number each trigger compares

/// `e.value`, when it is a block
fn parameters(sx: &Sx, e: Option<&Table>) -> R<Option<Rc<Script>>> {
    let Some(e) = e else { return err("attempt to index local 'e' (a nil value)") };
    match e.get::<Value>("value")? {
        Value::Table(v) if v.get::<Value>("text")?.is_nil() => Ok(Some(sx.block(&v)?)),
        _ => Ok(None),
    }
}

fn v_count_starbase_modules(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let p = parameters(sx, e)?;
    h(sx)?.count_items("modules", "module", p.as_ref(), ctx)
}

fn v_count_starbase_buildings(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let p = parameters(sx, e)?;
    h(sx)?.count_items("buildings", "building", p.as_ref(), ctx)
}

fn v_num_neighbor_systems(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let p = parameters(sx, e)?;
    h(sx)?.neighbor_count(p.as_ref(), ctx)
}

fn v_total_system_workforce_with_job_tag(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let p = parameters(sx, e)?;
    h(sx)?.workforce_total(p.as_ref(), ctx)
}

fn v_governors_skill_in_system(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let p = parameters(sx, e)?;
    h(sx)?.governors_skill(p.as_ref(), ctx)
}

fn v_num_galaxy_systems(sx: &Sx, _: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    let h = h(sx)?;
    sx.sync()?;
    Ok(Some(h.all("system").len() as f64))
}

/// check_modifier_value (`modifier`): the scope's modifier value, as the trigger reads it
/// (E.modifier, the graph brought up to date first: engine.script.objects.fresh)
fn v_check_modifier_value(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let p = parameters(sx, e)?;
    let Some(name) = param_value(p.as_ref(), "modifier").and_then(Val::text) else { return Ok(None) };
    let this = sx.this(ctx)?;
    if this.as_ref().is_some_and(Scope::is_none) || sx.e_fn("modifier")?.is_none() {
        return Ok(None);
    }
    sx.sync()?;
    let objects = sx.module("engine.script.objects")?;
    if let Value::Function(f) = objects.get::<Value>("fresh")? {
        f.call::<()>(())?;
    }
    let (k, id) = sx.kind_id(&sx.this_some(ctx)?)?;
    let v = sx.e_call("modifier", (k, id, name))?;
    Ok(Some(tonumber(&v).unwrap_or(0.0)))
}

/// `I.CREATED_KIND.system`: last_created_system's kind (spawn_system's)
fn setup(sx: &Sx) -> R<()> {
    if !truthy(&sx.created_kind.raw_get::<Value>("system")?) {
        sx.created_kind.raw_set("system", "system")?;
    }
    Ok(())
}

pub fn register(b: &mut Builder) {
    b.setup(setup);

    b.list("ambient_object", l_ambient_object);
    b.list("available_debris", l_available_debris);
    b.list("bypass", l_bypass);
    b.list("bypass_in_system", l_bypass_in_system);
    b.list("country_neighbor_to_system", l_country_neighbor_to_system);
    b.list("galaxy_sector", l_galaxy_sector);
    b.list("megastructure", l_megastructure);
    b.list("neighbor_system_euclidean", l_neighbor_system_euclidean);
    b.list("pre_ftl_within_border", l_pre_ftl_within_border);
    b.list("observed_pre_ftl_within_border", l_observed_pre_ftl_within_border);
    b.list("owned_sector", l_owned_sector);
    b.list("rim_system", l_rim_system);
    b.list("starbase_in_network", l_starbase_in_network);
    b.list("starbase_in_system", l_starbase_in_system);
    b.list("system_within_storm", l_system_within_storm);
    b.list("system_added_to_storm", l_system_added_to_storm);
    b.list("system_removed_from_storm", l_system_removed_from_storm);
    b.list("system_with_aura", l_system_with_aura);
    b.list("system_in_cluster", l_system_in_cluster);

    b.link("aura_owner", k_aura_owner);
    b.link("last_created_system", k_last_created_system);
    b.link("last_created_ambient_object", k_last_created_ambient_object);
    b.link("lock_country", k_lock_country);
    b.link("mining_station", k_mining_station);
    b.link("system_star", k_system_star);
    b.link("target_system", k_target_system);
    b.link_over("owner", k_owner);

    b.trigger("has_asteroid_belt", t_has_asteroid_belt);
    b.trigger("num_asteroid_belts", t_num_asteroid_belts);
    b.trigger("inner_radius", t_inner_radius);
    b.trigger("num_planets_in_system", t_num_planets_in_system);
    b.trigger("num_galaxy_systems", t_num_galaxy_systems);
    b.trigger("is_rim_system", t_is_rim_system);
    b.trigger("is_bridge", t_is_bridge);
    b.trigger("has_presence", t_has_presence);
    b.trigger("has_environmental_effects", t_has_environmental_effects);
    b.trigger("is_on_border", t_is_on_border);
    b.trigger("is_bottleneck_system", t_is_bottleneck_system);
    b.trigger("num_neighbor_systems", t_num_neighbor_systems);
    b.trigger("closest_system", t_closest_system);
    b.trigger("count_starbase_modules", t_count_starbase_modules);
    b.trigger("count_starbase_buildings", t_count_starbase_buildings);
    b.trigger("is_starbase_building_module", t_is_starbase_building_module);
    b.trigger("is_starbase_building_building", t_is_starbase_building_building);
    b.trigger("is_starbase_type", t_is_starbase_type);
    b.trigger("starbase_buildable_is_in_queue_before", t_starbase_buildable_is_in_queue_before);
    b.trigger("used_defense_platform_capacity_percent", t_used_defense_platform_capacity_percent);
    b.trigger("num_starbases", t_num_starbases);
    b.trigger("used_starbase_capacity", t_used_starbase_capacity);
    b.trigger("max_starbase_capacity", t_max_starbase_capacity);
    b.trigger("starbase_network_size", t_starbase_network_size);
    b.trigger("waystation_has_remote_collection", t_waystation_has_remote_collection);
    b.trigger("waystation_network_has_remote_collection", t_waystation_network_has_remote_collection);
    b.trigger("is_preferred_starbase_weapons", t_is_preferred_starbase_weapons);
    b.trigger("num_sectors", t_num_sectors);
    b.trigger("has_sector_type", t_has_sector_type);
    b.trigger("governors_skill_in_system", t_governors_skill_in_system);
    b.trigger("is_bypass_type", t_is_bypass_type);
    b.trigger("has_lock", t_has_lock);
    b.trigger("can_lock_be_renewed", t_can_lock_be_renewed);
    b.trigger("num_active_gateways", t_num_active_gateways);
    b.trigger("num_owned_active_gateways", t_num_owned_active_gateways);
    b.trigger("lgate_enabled", t_lgate_enabled);
    b.trigger("owns_any_bypass", t_owns_any_bypass);
    b.trigger("has_seen_any_bypass", t_has_seen_any_bypass);
    b.trigger("has_seen_specific_bypass", t_has_seen_specific_bypass);
    b.trigger("is_upgrading", t_is_upgrading);
    b.trigger("upgrade_days_left", t_upgrade_days_left);
    b.trigger("has_overclock", t_has_overclock);
    b.trigger("has_overclock_cooldown", t_has_overclock_cooldown);
    b.trigger("graphical_culture", t_graphical_culture);
    b.trigger("has_psionic_aura", t_has_psionic_aura);
    b.trigger("is_aura_intensity_level", t_is_aura_intensity_level);
    b.trigger("monthly_intensity_increase", t_monthly_intensity_increase);
    b.trigger("count_systems_with_aura", t_count_systems_with_aura);
    b.trigger("count_end_cycle_systems", t_count_end_cycle_systems);
    b.trigger("is_storm_active_in_storm_sector", t_is_storm_active_in_storm_sector);
    b.trigger("can_access_system", t_can_access_system);
    b.trigger("is_system_locked", t_is_system_locked);
    b.trigger("planet_devastation", t_planet_devastation);
    b.trigger("total_system_workforce_with_job_tag", t_total_system_workforce_with_job_tag);
    b.trigger("must_scavenge", t_must_scavenge);
    b.trigger("is_system_connected_to_relay_network", t_is_system_connected_to_relay_network);

    b.effect("add_variable", e_add_variable);
    b.effect("round_variable_to_closest", e_round_variable_to_closest);
    b.effect("set_variable_to_random_value", e_set_variable_to_random_value);
    b.effect("set_saved_date", e_set_saved_date);
    b.effect("set_spawn_system_batch", e_set_spawn_system_batch);
    b.effect("closest_system", e_closest_system);
    b.effect("set_starbase_module", e_set_starbase_module);
    b.effect("set_starbase_building", e_set_starbase_building);
    b.effect("remove_starbase_module", e_remove_starbase_module);
    b.effect("remove_starbase_building", e_remove_starbase_building);
    b.effect("remove_random_starbase_module", e_remove_random_starbase_module);
    b.effect("remove_random_starbase_building", e_remove_random_starbase_building);
    b.effect("add_starbase_component", e_add_starbase_component);
    b.effect("remove_starbase_component", e_remove_starbase_component);
    b.effect("set_starbase_size", e_set_starbase_size);
    b.effect("set_ai_starbase_armor_ratio", e_set_ai_starbase_armor_ratio);
    b.effect("set_ai_starbase_shields_ratio", e_set_ai_starbase_shields_ratio);
    b.effect("set_ai_starbase_weapon_preference", e_set_ai_starbase_weapon_preference);
    b.effect("clear_ai_starbase_armor_ratio", e_clear_ai_starbase_armor_ratio);
    b.effect("clear_ai_starbase_shields_ratio", e_clear_ai_starbase_shields_ratio);
    b.effect("clear_ai_starbase_weapon_preference", e_clear_ai_starbase_weapon_preference);
    b.effect("add_seen_bypass_type", e_add_seen_bypass_type);
    b.effect("add_seen_bypass", e_add_seen_bypass);
    b.effect("set_closed_borders", e_set_closed_borders);
    b.effect("add_hyperlane", e_add_hyperlane);
    b.effect("remove_hyperlane", e_remove_hyperlane);
    b.effect("add_asteroid_belt", e_add_asteroid_belt);
    b.effect("set_asteroid_belt", e_set_asteroid_belt);
    b.effect("set_star_class", e_set_star_class);
    b.effect("delete_megastructure", e_remove_megastructure);
    b.effect("remove_megastructure", e_remove_megastructure);
    b.effect("destroy_ambient_object", e_destroy_ambient_object);
    b.effect("activate_gateway", e_activate_gateway);
    b.effect("link_to", e_link_to);
    b.effect("create_bypass", e_create_bypass);
    b.effect("lock_bypass", e_lock_bypass);
    b.effect("renew_bypass_lock", e_renew_bypass_lock);
    b.effect("upgrade_megastructure_to", e_upgrade_megastructure_to);
    b.effect("finish_upgrade", e_finish_upgrade);
    b.effect("set_halted", e_set_halted);
    b.effect("set_overclock", e_set_overclock);
    b.effect("set_owner", e_set_owner);
    b.effect("set_graphical_culture", e_set_graphical_culture);
    b.effect("set_animation_state", e_set_animation_state);
    b.effect("trigger_megastructure_icon", e_trigger_megastructure_icon);
    b.effect("set_system_locked", e_set_system_locked);
    b.effect("set_sector_capital", e_set_sector_capital);
    b.effect("create_sector", e_create_sector);
    b.effect("add_planet_devastation", e_add_planet_devastation);
    b.effect("spawn_psionic_aura", e_spawn_psionic_aura);
    b.effect("destroy_psionic_aura", e_destroy_psionic_aura);
    b.effect("set_aura_intensity", e_set_aura_intensity);
    b.effect("add_aura_intensity", e_add_aura_intensity);
    b.effect("create_starbase", e_create_starbase);
    b.effect("create_mining_station", e_create_mining_station);
    b.effect("create_nebula", e_create_nebula);
    b.effect("move_system", e_move_system);
    b.effect("spawn_system", e_spawn_system);
    b.effect("spawn_custom_debris", e_spawn_custom_debris);
    b.effect("destroy_and_spawn_debris_for", e_destroy_and_spawn_debris_for);

    b.value("count_starbase_modules", v_count_starbase_modules);
    b.value("count_starbase_buildings", v_count_starbase_buildings);
    b.value("num_neighbor_systems", v_num_neighbor_systems);
    b.value("total_system_workforce_with_job_tag", v_total_system_workforce_with_job_tag);
    b.value("governors_skill_in_system", v_governors_skill_in_system);
    b.value("num_galaxy_systems", v_num_galaxy_systems);
    b.value_absent("check_modifier_value", v_check_modifier_value);
}

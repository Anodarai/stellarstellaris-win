//! The keywords of events, situations, anomalies, archaeology, relics, special projects, first
//! contacts, astral rifts, cosmic storms, the grand archive's exhibits and specimens, missions and
//! event chains (docs/script_events.md): `simscript/handlers/events.lua`, `events_effects.lua` and
//! `events_create.lua`, ported. Installed as the area `events` (`handlers::AREAS`), where
//! `events.lua` was in `handlers/init.lua`'s load order.
//!
//! Each keyword's class in the Linux 4.5.2 build is named in its comment with [V] (read in the
//! binary) or [I] (from the game's script documentation and the save's fields, CX::WriteMembers'
//! names). The world is the save (engine.world): a handler reads and writes the fields the game
//! writes, so a save written after it has the change.
//!
//! The objects of these scopes and their stores in the save:
//!   archaeological_site  archaeological_sites = { sites = { id = { location type index clues ... } } }
//!   astral_rift          astral_rifts = { rifts = { id = { coordinate owner explorer leader ... } } }
//!   cosmic_storm         storms = { storms = { id = { type cosmic_storm_start_position ... } } }
//!   cosmic_storm_influence_field  storm_influence_fields = { storm_influence_fields = { id = { center
//!                        radius influence ... } } }
//!   mission              missions = { id = { mission scope status operator issuer ... } }
//!   exhibit              exhibits = { id = { exhibit_state activated specimen } }
//!   first_contact, situation  (engine/first_contact.lua, engine/situations.lua)
//!
//! Here: the helpers the parts share (the Lua's `M`, `eval._events`). `lists.rs`: the lists and
//! links; `triggers.rs`: the triggers and their values; `effects.rs` (`events_effects.lua`):
//! situations, relics, event chain counters, archaeological sites' stages, astral rifts, cosmic
//! storms, missions; `create.rs` (`events_create.lua`): the effects that make, finish or remove
//! objects.
//!
//! The world is read and written through `engine/script`'s layer ([`lw`]): store blocks read in
//! Rust, blocks being built as Lua tables (`local b = {}` then `world.append(b, ...)`, given to
//! `world.create`), and every write through `engine.world`'s own Lua writers, so the store world's
//! behaviour (and its quirks) are the Lua's. Draws go through `engine.script.creation`'s `draw`
//! (CCrudeRandom::GetInteger), in the Lua's order. The engine modules called (`engine.situations`,
//! `engine.first_contact`, `engine.systems`, `simscript.events`, `engine.defs`) are still Lua.

mod create;
mod effects;
mod lists;
mod triggers;

use std::rc::Rc;

use mlua::{Function, Lua, Table, Value};

use crate::engine::script::lw::{self, Lw, C, V};
use crate::script::core::{truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::{Id, Scope};
use crate::script::tree::Stmt;
use crate::world::{lua_tostring, World};

pub fn register(b: &mut Builder) {
    b.setup(setup);
    lists::register(b);
    triggers::register(b);
    effects::register(b);
    create::register(b);
}

/// The save's "no object" id.
pub(crate) const NO_ID: f64 = 4294967295.0;

/// The scope kinds of these objects and their stores (inner names: two are nested in the save).
const STORES: &[(&str, Option<&str>, &str)] = &[
    ("archaeological_site", Some("archaeological_sites"), "sites"),
    ("astral_rift", Some("astral_rifts"), "rifts"),
    ("cosmic_storm", Some("storms"), "storms"),
    ("cosmic_storm_influence_field", Some("storm_influence_fields"), "storm_influence_fields"),
    ("mission", None, "missions"),
    ("exhibit", None, "exhibits"),
];

/// `world.KINDS[kind] = world.KINDS[kind] or <store>` (at the module's load)
fn setup(sx: &Sx) -> R<()> {
    let w: Table = sx.module("engine.world")?;
    let kinds: Table = w.get("KINDS")?;
    for &(kind, _, inner) in STORES {
        let cur: Value = kinds.get(kind)?;
        if !truthy(&cur) {
            kinds.set(kind, inner)?;
        }
    }
    Ok(())
}

/// The layer for this area's Lua state (its own: `engine/script`'s is not reachable from here).
struct EvLw(Rc<Lw>);

/// `unq(text)`: the surrounding quotes taken off
pub(crate) fn unq(t: &str) -> &str {
    lw::unq(t)
}

/// `unq(e.value.text)` as a value: nil for a block
pub(crate) fn etext(e: &Stmt) -> V {
    match e.value.text() {
        Some(t) => V::s(unq(t)),
        None => V::Nil,
    }
}

/// `want_yes(e)`: e.value.text ~= "no"
pub(crate) fn want_yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// `param(block, key)`: the block's first statement whose key, lowercased, is `key`
pub(crate) fn param<'s>(e: &'s Stmt, key: &str) -> Option<&'s Stmt> {
    e.value.block()?.stmts.iter().find(|x| &*x.lk == key).map(|x| &**x)
}

/// `param_text(block, key)`: its text without quotes
pub(crate) fn param_text(e: &Stmt, key: &str) -> Option<String> {
    param(e, key).and_then(|x| x.value.text()).map(|t| unq(t).to_string())
}

/// `tostring(v)` of a value read from the world
pub(crate) fn tostr(v: &V) -> Option<String> {
    match v {
        V::Num(n) => Some(lua_tostring(*n)),
        V::Str(s) => Some(s.to_string()),
        V::Nil => Some("nil".into()),
        V::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// `unq(a) == b` of two values (b already without quotes)
pub(crate) fn unq_eq(a: &V, b: &V) -> bool {
    a.unq().lua_eq(b)
}

/// `v == "text"`
pub(crate) fn is_text(v: &V, t: &str) -> bool {
    v.eq_str(t)
}

/// The handlers' view: the walker, the world layer.
pub(crate) struct Ex<'a> {
    pub sx: &'a Sx,
    pub c: C,
}

impl<'a> Ex<'a> {
    pub fn new(sx: &'a Sx) -> R<Ex<'a>> {
        let lua = sx.lua()?;
        let have = lua.app_data_ref::<EvLw>().map(|l| l.0.clone());
        let l = match have {
            Some(l) => l,
            None => {
                let src: lw::WorldSrc = Rc::new(|lua: &Lua| Ok(Some(Rc::new(World::new(crate::script::store_of(lua)?, Some(lua.weak()))?))));
                let l = Lw::new(&lua, src)?;
                lua.set_app_data(EvLw(l.clone()));
                l
            }
        };
        let c = l.cx(&lua)?;
        Ok(Ex { sx, c })
    }

    pub fn lua(&self) -> &Lua {
        &self.c.lua
    }

    // --- the Lua that remains -----------------------------------------------------------------

    /// require(name)
    pub fn module(&self, name: &'static str) -> R<Table> {
        self.sx.module(name)
    }

    /// `local ok, m = pcall(require, name)`: the module when it loads
    pub fn try_module(&self, name: &str) -> Option<Table> {
        let require: Function = self.lua().globals().get("require").ok()?;
        match require.call::<Value>(name) {
            Ok(Value::Table(t)) => Some(t),
            _ => None,
        }
    }

    /// require(module)[name](args), an error as the Lua's when there is none
    pub fn mcall<T: mlua::FromLuaMulti>(&self, module: &'static str, name: &str, args: impl mlua::IntoLuaMulti) -> R<T> {
        let f: Function = self.module(module)?.get(name)?;
        f.call(args)
    }

    /// `eval.today()`
    pub fn today(&self) -> R<f64> {
        let f: Function = self.sx.m.get("today")?;
        let v: Value = f.call(())?;
        crate::script::core::num(&v)
    }

    /// `eval.new_ctx(this, from, targets, file)`
    pub fn new_ctx(&self, this: Option<&Scope>, from: Option<&Scope>, targets: Value, file: Value) -> R<Ctx> {
        let f: Function = self.sx.m.get("new_ctx")?;
        let t: Table = f.call((self.scope_lv(this), self.scope_lv(from), targets, file))?;
        Ok(Ctx::from_lua(t))
    }

    /// `eval.new_ctx(this)`
    pub fn ctx_of_scope(&self, this: &Scope) -> R<Ctx> {
        self.new_ctx(Some(this), None, Value::Nil, Value::Nil)
    }

    /// `eval.trigger(block, ctx)` of a definition's block
    pub fn trigger(&self, b: &V, ctx: &Ctx) -> R<bool> {
        if let V::T(t) = b {
            let blk = self.sx.block(t)?;
            return self.sx.eval_trigger(&blk, ctx, &[]);
        }
        let f: Function = self.sx.m.get("trigger")?;
        Ok(truthy(&f.call::<Value>((self.c.lv(b)?, self.sx.twin(ctx)?))?))
    }

    /// `eval.effect(block, ctx)` of a definition's block
    pub fn effect(&self, b: &V, ctx: &Ctx) -> R<()> {
        if let V::T(t) = b {
            let blk = self.sx.block(t)?;
            return self.sx.eval_effect(&blk, ctx, &[]);
        }
        let f: Function = self.sx.m.get("effect")?;
        f.call((self.c.lv(b)?, self.sx.twin(ctx)?))
    }

    /// `eval.value(v, ctx, e)` with Lua values (a definition's)
    pub fn value_lua(&self, v: Value, ctx: &Ctx, e: Value) -> R<Value> {
        let f: Function = self.sx.m.get("value")?;
        f.call((v, self.sx.twin(ctx)?, e))
    }

    /// `tonumber(eval.value(e.value, ctx, e)) or 0`
    pub fn num(&self, e: &Stmt, ctx: &Ctx) -> R<f64> {
        self.sx.eval_value(e, ctx)
    }

    /// `int(e, ctx)`: the value truncated towards zero
    pub fn int(&self, e: &Stmt, ctx: &Ctx) -> R<f64> {
        let v = self.num(e, ctx)?;
        Ok(if v >= 0.0 { v.floor() } else { -(-v).floor() })
    }

    /// `pick(n)`: one draw, 1..n (the game's CCrudeRandom::GetInteger: engine.script.creation's
    /// draw); nil for n <= 0
    pub fn pick(&self, n: f64) -> R<Option<f64>> {
        if n <= 0.0 {
            return Ok(None);
        }
        let d: Value = self.mcall("engine.script.creation", "draw", ())?;
        let d = crate::script::core::num(&d)?;
        // (Lua's %: a - floor(a/b)*b)
        Ok(Some(d - (d / n).floor() * n + 1.0))
    }

    // --- scopes -------------------------------------------------------------------------------

    pub fn scope(&self, kind: &str, id: f64) -> R<Scope> {
        self.sx.sc(kind, &Value::Number(id))
    }

    pub fn scope_lv(&self, sc: Option<&Scope>) -> Value {
        self.sx.scope_value(&sc.cloned())
    }

    pub fn kind(&self, sc: &Scope) -> Rc<str> {
        self.sx.scopes.borrow().get(sc).kind.clone()
    }

    /// `sc.id` as a number (an id that is not one matches no object)
    pub fn id(&self, sc: &Scope) -> Option<f64> {
        match &self.sx.scopes.borrow().get(sc).id {
            Id::Num(n) => Some(*n),
            _ => None,
        }
    }

    /// `sc.id` as the Lua holds it
    pub fn id_v(&self, sc: &Scope) -> R<V> {
        Ok(self.c.v(self.sx.id_of(sc)?))
    }

    /// `sc and sc ~= NONE and sc.kind == kind`
    pub fn is(&self, sc: Option<&Scope>, kind: &str) -> bool {
        matches!(sc, Some(s) if !s.is_none() && self.sx.kind_is(s, kind))
    }

    /// `sc.kind == kind` of a scope the Lua indexes (NONE's kind too)
    pub fn kind_is(&self, sc: &Scope, kind: &str) -> bool {
        self.sx.kind_is(sc, kind)
    }

    /// `ctx.this`
    pub fn this(&self, ctx: &Ctx) -> R<Option<Scope>> {
        self.sx.this(ctx)
    }

    /// `ctx.this`, which the Lua indexes
    pub fn this_some(&self, ctx: &Ctx) -> R<Scope> {
        self.sx.this_some(ctx)
    }

    /// `world.object(kind, id)`
    pub fn object(&self, kind: &str, id: f64) -> R<V> {
        self.c.obj(kind, id)
    }

    /// `world.object(kind, id)` of an optional id
    pub fn object_of(&self, kind: &str, id: Option<f64>) -> R<V> {
        self.c.obj_of(kind, id)
    }

    /// `obj(sc, kind)`: the scope's object when it is of that kind
    pub fn obj(&self, sc: Option<&Scope>, kind: &str) -> R<V> {
        if !self.is(sc, kind) {
            return Ok(V::Nil);
        }
        match self.id(sc.expect("checked")) {
            Some(id) => self.object(kind, id),
            None => Ok(V::Nil),
        }
    }

    /// `country_of(sc)`: the country's id and block
    pub fn country_of(&self, sc: Option<&Scope>) -> R<Option<(f64, V)>> {
        let Some(sc) = sc else { return Ok(None) };
        if sc.is_none() || !self.sx.kind_is(sc, "country") {
            return Ok(None);
        }
        let Some(id) = self.id(sc) else {
            // (a country scope whose id is not a number: no object)
            return Ok(None);
        };
        Ok(Some((id, self.object("country", id)?)))
    }

    /// `country_of(ctx.this)` with a block (`local _, c = country_of(ctx.this); if not c`)
    pub fn this_country(&self, ctx: &Ctx) -> R<Option<(f64, V)>> {
        let this = self.this(ctx)?;
        Ok(self.country_of(this.as_ref())?.filter(|(_, c)| c.truthy()))
    }

    /// `country_of(ctx.this)`'s id alone (`local cid = country_of(ctx.this)`)
    pub fn this_country_id(&self, ctx: &Ctx) -> R<Option<f64>> {
        let this = self.this(ctx)?;
        Ok(self.country_of(this.as_ref())?.map(|(id, _)| id))
    }

    /// `M.country_id_of(c)`: a country block's id
    pub fn country_id_of(&self, c: &V) -> R<Option<f64>> {
        for id in self.c.all("country")? {
            if self.object("country", id)?.lua_eq(c) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// `target(text, ctx, e)`: the scope a statement's value names
    pub fn target(&self, text: Option<&str>, ctx: &Ctx, e: &Stmt) -> R<Option<Scope>> {
        let Some(t) = text else { return Ok(None) };
        let (found, sc) = self.sx.eval_resolve(t, ctx, e)?;
        Ok(if found { sc.filter(|s| !s.is_none()) } else { None })
    }

    /// `target(x.value.text, ctx, x)` of a parameter
    pub fn target_of(&self, x: Option<&Stmt>, ctx: &Ctx) -> R<Option<Scope>> {
        match x {
            Some(x) => self.target(x.value.text(), ctx, x),
            None => Ok(None),
        }
    }

    // --- the world ----------------------------------------------------------------------------

    pub fn field(&self, o: &V, key: &str) -> R<V> {
        self.c.field(o, key)
    }

    /// `tonumber(world.field(o, key))`
    pub fn fnum(&self, o: &V, key: &str) -> R<Option<f64>> {
        Ok(self.field(o, key)?.num())
    }

    /// `ref(world.field(o, key))`: a number that is not the "no object" id
    pub fn fref(&self, o: &V, key: &str) -> R<Option<f64>> {
        Ok(rf(&self.field(o, key)?))
    }

    /// `unq(world.field(o, key))`
    pub fn funq(&self, o: &V, key: &str) -> R<V> {
        Ok(self.field(o, key)?.unq())
    }

    /// `world.field(o, key) == "text"`
    pub fn fis(&self, o: &V, key: &str, text: &str) -> R<bool> {
        Ok(is_text(&self.field(o, key)?, text))
    }

    /// `world.all(kind)`
    pub fn all(&self, kind: &str) -> R<Vec<f64>> {
        self.c.all(kind)
    }

    /// `all_of(kind)`: the ids of the kind's objects not to be killed
    pub fn all_of(&self, kind: &str) -> R<Vec<f64>> {
        let mut out = Vec::new();
        for id in self.all(kind)? {
            let o = self.object(kind, id)?;
            if o.truthy() && !self.fis(&o, "to_be_killed", "yes")? {
                out.push(id);
            }
        }
        Ok(out)
    }

    pub fn scopes(&self, kind: &str, ids: &[f64]) -> R<Vec<Scope>> {
        ids.iter().map(|&id| self.scope(kind, id)).collect()
    }

    /// `meta(key)`: the save's top-level field (`world.meta[key]`, else the tree's)
    pub fn meta(&self, key: &str) -> R<V> {
        let m = self.c.meta(key)?;
        if m.truthy() {
            return Ok(m);
        }
        let tree = self.c.wget("tree")?;
        if !tree.truthy() {
            return Ok(tree);
        }
        self.field(&tree, key)
    }

    /// `module_of(c, name, create)`: a country's modules block
    pub fn module_of(&self, c: &V, name: &str, create: bool) -> R<V> {
        let mut m = self.field(c, "modules")?;
        if !m.is_block() {
            if !create {
                return Ok(V::Nil);
            }
            m = self.c.child(c, "modules")?;
        }
        let b = self.field(&m, name)?;
        if b.is_block() {
            return Ok(b);
        }
        if !create {
            return Ok(V::Nil);
        }
        self.c.child(&m, name)
    }

    /// `archive(c, create)`: the grand archive module
    pub fn archive(&self, c: &V, create: bool) -> R<V> {
        self.module_of(c, "grand_archive_module", create)
    }

    /// `events_block(c, create)`: the country's events (CCountryEventManager)
    pub fn events_block(&self, c: &V, create: bool) -> R<V> {
        let b = self.field(c, "events")?;
        if b.is_block() {
            return Ok(b);
        }
        if !create {
            return Ok(V::Nil);
        }
        self.c.child(c, "events")
    }

    /// `world.field(o, key)` made a block when it is not one (`if type(b) ~= "table" then b =
    /// world.child(o, key) end`)
    pub fn child_block(&self, o: &V, key: &str) -> R<V> {
        let b = self.field(o, key)?;
        if b.is_block() {
            return Ok(b);
        }
        self.c.child(o, key)
    }

    /// `id_list(b, key)`: `key = { 1 2 3 }`
    pub fn id_list(&self, b: &V, key: &str) -> R<Vec<f64>> {
        let l = self.field(b, key)?;
        let mut out = Vec::new();
        if l.is_block() {
            for x in self.c.entries(&l)? {
                if x.key.is_none() {
                    if let Some(n) = x.text.as_deref().and_then(|t| crate::world::lua_tonumber(t.as_bytes())) {
                        out.push(n);
                    }
                }
            }
        }
        Ok(out)
    }

    /// `text_list(b, key)`: `key = { "a" "b" }`
    pub fn text_list(&self, b: &V, key: &str) -> R<Vec<String>> {
        let l = self.field(b, key)?;
        let mut out = Vec::new();
        if l.is_block() {
            for x in self.c.entries(&l)? {
                if x.key.is_none() {
                    if let Some(t) = x.text.as_deref() {
                        out.push(unq(t).to_string());
                    }
                }
            }
        }
        Ok(out)
    }

    /// `origin_of(b, key)`: a coordinate's system
    pub fn origin_of(&self, b: &V, key: &str) -> R<Option<f64>> {
        let c = self.field(b, key)?;
        if !c.is_block() {
            return Ok(None);
        }
        self.fref(&c, "origin")
    }

    /// `system_xy(id)`
    pub fn system_xy(&self, id: f64) -> R<Option<(f64, f64)>> {
        let g = self.object("system", id)?;
        let c = if g.truthy() { self.field(&g, "coordinate")? } else { V::Nil };
        if !c.is_block() {
            return Ok(None);
        }
        Ok(Some((self.fnum(&c, "x")?.unwrap_or(0.0), self.fnum(&c, "y")?.unwrap_or(0.0))))
    }

    /// `field_center_system(f)`
    pub fn field_center_system(&self, f: &V) -> R<Option<f64>> {
        let Some(c) = self.fref(f, "center")? else { return Ok(None) };
        let p = self.object("planet", c)?;
        if !p.truthy() {
            return Ok(None);
        }
        Ok(self.c.path(&p, &["coordinate", "origin"])?.num())
    }

    /// `field_systems(f)`: its center's system and the systems within its radius of it
    pub fn field_systems(&self, f: &V) -> R<Vec<f64>> {
        let mut out = Vec::new();
        let Some(center) = self.field_center_system(f)? else { return Ok(out) };
        let cxy = self.system_xy(center)?;
        let r = self.fnum(f, "radius")?.unwrap_or(0.0);
        for id in self.all("system")? {
            let xy = self.system_xy(id)?;
            if let (Some((x, y)), Some((cx, cy))) = (xy, cxy) {
                if (x - cx).powi(2) + (y - cy).powi(2) <= r * r {
                    out.push(id);
                }
            }
        }
        Ok(out)
    }

    /// `cmp(v, e, ctx)`: `<trigger> <op> <value>` on a number (nil: false)
    pub fn cmp(&self, v: Option<f64>, e: &Stmt, ctx: &Ctx) -> R<bool> {
        let Some(v) = v else { return Ok(false) };
        if e.value.text().is_none() {
            let Some(x) = param(e, "value") else { return Ok(false) };
            let b = self.sx.eval_value(x, ctx)?;
            return Ok(x.op.compare(v, b));
        }
        let b = self.sx.eval_value(e, ctx)?;
        Ok(e.op.compare(v, b))
    }

    // --- writes (engine.world's) --------------------------------------------------------------

    pub fn set(&self, o: &V, key: &str, v: V) -> R<()> {
        self.c.set(o, key, &v)
    }

    pub fn set_num(&self, o: &V, key: &str, n: f64) -> R<()> {
        self.c.set(o, key, &V::Num(n))
    }

    pub fn set_str(&self, o: &V, key: &str, t: &str) -> R<()> {
        self.c.set(o, key, &V::s(t))
    }

    /// `set_quoted(o, key, text)`: `world.set(o, key, text, true)`
    pub fn set_quoted(&self, o: &V, key: &str, t: &str) -> R<()> {
        self.c.set_q(o, key, &V::s(t), true)
    }

    /// `world.append(b, key, v)`
    pub fn append(&self, b: &V, key: &str, v: V) -> R<V> {
        self.c.append(b, key, &v)
    }

    pub fn append_num(&self, b: &V, key: &str, n: f64) -> R<V> {
        self.c.append(b, key, &V::Num(n))
    }

    pub fn append_str(&self, b: &V, key: &str, t: &str) -> R<V> {
        self.c.append(b, key, &V::s(t))
    }

    /// `world.append(b, key, text, true)`
    pub fn append_quoted(&self, b: &V, key: &str, t: &str) -> R<V> {
        self.c.append_q(b, key, &V::s(t), true)
    }

    /// `local b = {}`
    pub fn new_block(&self) -> R<V> {
        self.c.new_block()
    }

    /// A Lua list of values: `{ x1, x2 }` (bare tokens `{ text }` or blocks)
    pub fn list_of(&self, items: Vec<V>) -> R<V> {
        let t = self.lua().create_table_with_capacity(items.len(), 0)?;
        for (i, x) in items.iter().enumerate() {
            t.raw_set(i + 1, self.c.lv(x)?)?;
        }
        Ok(V::T(t))
    }

    /// `{ text = s }`
    pub fn token(&self, s: &str) -> R<V> {
        let t = self.lua().create_table_with_capacity(0, 1)?;
        t.raw_set("text", s)?;
        Ok(V::T(t))
    }

    /// `world.create(kind, id, b)`
    pub fn create(&self, kind: &str, id: f64, b: &V) -> R<V> {
        self.c.wcall("create", (kind, id, self.c.lv(b)?))
    }

    /// `world.remove(kind, id)`
    pub fn remove(&self, kind: &str, id: f64) -> R<()> {
        self.c.wcall("remove", (kind, id))?;
        Ok(())
    }

    /// `world.next_index(kind)`
    pub fn next_index(&self, kind: &str) -> R<f64> {
        let v = self.c.wcall("next_index", kind)?;
        Ok(v.num().unwrap_or(0.0))
    }

    /// `M.next_id(kind)`: one past the highest id
    pub fn next_id(&self, kind: &str) -> R<f64> {
        let mut max = -1.0;
        for id in self.all(kind)? {
            if id > max {
                max = id;
            }
        }
        Ok(max + 1.0)
    }

    /// The Lua that is kept as Lua: the few writes that pass an entry view to a writer.
    fn helpers(&self) -> R<Table> {
        let f = self.sx.lua_fn("events.helpers", HELPERS)?;
        let t: Table = f.call(())?;
        Ok(t)
    }

    /// `M.set_block(o, key, block)`: `key = { ... }` of an object replaced
    pub fn set_block(&self, o: &V, key: &str, block: &V) -> R<()> {
        let f: Function = self.helpers()?.get("set_block")?;
        f.call((self.c.lv(o)?, key, self.c.lv(block)?))
    }

    /// `local e = world.entry(o, key); if e then world.remove_entry(o, e) end`
    pub fn remove_first(&self, o: &V, key: &str) -> R<()> {
        let f: Function = self.helpers()?.get("remove_first")?;
        f.call((self.c.lv(o)?, key))
    }

    /// `{ text = tostring(v or 0) }`
    pub fn text_of(&self, v: &V) -> R<Value> {
        let f: Function = self.helpers()?.get("text_of")?;
        f.call(self.c.lv(v)?)
    }

    /// `world.append_value(b, v, quoted)`
    pub fn append_value(&self, b: &V, v: &V, quoted: bool) -> R<()> {
        if quoted {
            self.c.wcall("append_value", (self.c.lv(b)?, self.c.lv(v)?, true))?;
        } else {
            self.c.wcall("append_value", (self.c.lv(b)?, self.c.lv(v)?))?;
        }
        Ok(())
    }

    /// `M.holder(kind)`: a store's holder, registered with engine.world when the save has it
    /// empty (world.ensure_store only finds top-level ones: these are nested)
    pub fn holder(&self, kind: &str) -> R<V> {
        let w = &self.c.w;
        let kinds: Table = w.get("KINDS")?;
        let name: Value = kinds.get(kind)?;
        let store_blocks: Table = w.get("store_blocks")?;
        if !name.is_nil() {
            let have: Value = store_blocks.get(name.clone())?;
            if truthy(&have) {
                return Ok(self.c.v(have));
            }
        }
        let s = STORES.iter().find(|s| s.0 == kind);
        let tree = self.c.wget("tree")?;
        let Some(&(_, outer_key, inner)) = s else { return Ok(V::Nil) };
        if !tree.truthy() {
            return Ok(V::Nil);
        }
        let Some(outer_key) = outer_key else {
            return self.c.wcall("ensure_store", kind);
        };
        let mut outer = V::Nil;
        for e in self.c.entries(&tree)? {
            if e.key_is(outer_key) && e.is_block() {
                outer = e.value;
                break;
            }
        }
        if !outer.truthy() {
            let lua = self.lua();
            let o = lua.create_table()?;
            let k = lua.create_table()?;
            k.raw_set("text", outer_key)?;
            let ent = lua.create_table()?;
            ent.raw_set("key", k)?;
            ent.raw_set("op", "=")?;
            ent.raw_set("value", o.clone())?;
            // (world.tree[#world.tree + 1] = ...: a store handle raises here, as the Lua did)
            self.c.push_raw(&tree, Value::Table(ent))?;
            outer = V::T(o);
        }
        let mut holder = self.field(&outer, inner)?;
        if !holder.is_block() {
            holder = self.c.child(&outer, inner)?;
        }
        for t in ["stores", "ids", "entries"] {
            let tt: Table = w.get(t)?;
            let cur: Value = tt.get(name.clone())?;
            let v = if truthy(&cur) { cur } else { Value::Table(self.lua().create_table()?) };
            tt.set(name.clone(), v)?;
        }
        store_blocks.set(name, self.c.lv(&holder)?)?;
        Ok(holder)
    }

    /// `M.on_action(name, scope, from)`: an on_action of the game (simscript.events), this =
    /// scope, from = from's scope
    pub fn on_action(&self, name: &str, scope: &Scope, from: Option<&Scope>) -> R<()> {
        let Some(ev) = self.try_module("simscript.events") else { return Ok(()) };
        let Value::Function(f) = ev.get::<Value>("on_action")? else { return Ok(()) };
        let ctx = match from {
            Some(fr) => Value::Table(self.sx.twin(&self.ctx_of_scope(fr)?)?),
            None => Value::Nil,
        };
        f.call((name, self.scope_lv(Some(scope)), ctx))
    }

    /// `date_text(day)`: a day count as the save's date text (360 days a year)
    pub fn date_text(day: f64) -> String {
        let y = (day / 360.0).floor();
        let r = day - y * 360.0;
        format!("{}.{:02}.{:02}", y as i64, (r / 30.0).floor() as i64 + 1, (r - (r / 30.0).floor() * 30.0) as i64 + 1)
    }

    // --- definitions (engine.defs) ------------------------------------------------------------

    /// `defs.get(folder, key)`
    pub fn def(&self, folder: &str, key: &str) -> R<Option<Table>> {
        self.c.def(folder, key)
    }

    /// `key and defs.get(folder, key)` with the key as the Lua has it (a number read from the
    /// world stays a number)
    pub fn def_v(&self, folder: &str, key: &V) -> R<Option<Table>> {
        if !key.truthy() {
            return Ok(None);
        }
        let f: Function = self.module("engine.defs")?.get("get")?;
        Ok(match f.call::<Value>((folder, self.c.lv(key)?))? {
            Value::Table(t) => Some(t),
            _ => None,
        })
    }

    /// `situations.type(key)` (engine.situations): the type record `{ block, start_value, stages,
    /// ... }`, or nil
    pub fn situation_type(&self, key: &V) -> R<Option<Table>> {
        let f: Function = self.module("engine.situations")?.get("type")?;
        Ok(match f.call::<Value>(self.c.lv(key)?)? {
            Value::Table(t) => Some(t),
            _ => None,
        })
    }

    /// `d.block`
    pub fn dblock(&self, d: &Table) -> R<V> {
        self.c.get(d, "block")
    }

    /// `d.file`
    pub fn dfile(d: &Table) -> R<Value> {
        d.get("file")
    }

    /// `defs.field(b, key)`
    pub fn dfield(&self, b: &V, key: &str) -> R<V> {
        self.c.dfield(b, key)
    }

    /// `defs.get("common/defines", "NGameplay")`'s `key` as a number, or the default
    pub fn define(&self, key: &str, default: f64) -> R<f64> {
        let Some(g) = self.def("common/defines", "NGameplay")? else { return Ok(default) };
        let b = self.dblock(&g)?;
        Ok(self.dfield(&b, key)?.num().unwrap_or(default))
    }

    /// `keys(folder)`: a folder's definition keys, sorted
    pub fn keys(&self, folder: &str) -> R<Vec<String>> {
        let mut out: Vec<String> = self.c.def_folder(folder)?.into_iter().map(|(k, _)| k.to_string()).collect();
        out.sort();
        Ok(out)
    }
}

/// `ref(v)`: a number that is not the "no object" id
pub(crate) fn rf(v: &V) -> Option<f64> {
    v.num().filter(|&n| n != NO_ID)
}

const HELPERS: &str = r#"
local world = require("engine.world")
local H = {}
function H.set_block(o, key, block)
    local e = world.entry(o, key)
    if e then world.set_entry(o, e, block) else world.append(o, key, block) end
end
function H.remove_first(o, key)
    local e = world.entry(o, key)
    if e then world.remove_entry(o, e) end
end
function H.text_of(v) return { text = tostring(v or 0) } end
return function() return H end
"#;

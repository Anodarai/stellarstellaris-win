//! `engine.script.event_save` in Rust: the event state the save keeps, read into the script layer
//! and kept in the save's form as it changes (docs/script_creation.md "Delayed events"):
//!
//! - delayed events: a planet's `delayed_event = { event days scope }`, a country's in
//!   `modules = { standard_event_module = { delayed_event = { } } }` (CDelayedEvent::WriteMembers;
//!   the managers of CPlanet and CStandardEventCountryModule), loaded into simscript.events with
//!   their scopes; their `days` counted down, the fired ones taken out, new ones of those scopes
//!   written;
//! - the global event targets: the save's top-level `saved_event_target = { type id name }`.
//!
//! A scope block (CEventScope::WriteMembers): type, id, opener_id, random = { <seed> <position> },
//! random_allowed, root = { }, from = { }, saved_event_target = { type id opener_id name }.
//!
//! The module is a Lua table as before (`loaded`, `stats` are fields other Lua reads); entries,
//! scopes and scope records stay Lua tables (simscript.events and the handlers own them). The
//! Lua's `slice.tick` calls in `load` are gone (Rust cannot yield).

use std::cell::RefCell;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, err, one, Lw, C, R, V};
use crate::world::lua_tostring;

const NO_ID: f64 = 4294967295.0;

struct St {
    lw: Rc<Lw>,
    /// the module table
    m: Table,
    /// simscript.events, given to `install`
    events: RefCell<Option<Table>>,
}

/// `KIND[t] or t`: the save's scope type names to the script layer's kinds.
fn kind_of(t: V) -> V {
    if t.eq_str("galactic_object") {
        V::s("system")
    } else {
        t
    }
}

/// `TYPE[k] or k`
fn type_of(k: Value) -> Value {
    match &k {
        Value::String(s) if s.as_bytes() == b"system" => Value::Nil,
        _ => k,
    }
}

fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

/// `t.kind ~= "none"` of a table value (nil kind is not "none").
fn kind_not_none(v: &Value) -> R<bool> {
    match v {
        Value::Table(t) => Ok(!matches!(t.get::<Value>("kind")?, Value::String(s) if s.as_bytes() == b"none")),
        Value::Nil | Value::Boolean(false) => err("attempt to index a nil value (field 'kind')"),
        _ => err("attempt to index a non-table value (field 'kind')"),
    }
}

fn tget(v: &Value, k: &str) -> R<Value> {
    match v {
        Value::Table(t) => t.get(k),
        _ => err(format!("attempt to index a {} value (field '{k}')", v.type_name())),
    }
}

impl St {
    fn eval(&self, c: &C) -> R<Table> {
        c.require("simscript.eval")
    }

    fn sr(&self, c: &C) -> R<Table> {
        c.require("engine.script.scope_random")
    }

    fn stat(&self, key: &str) -> R<()> {
        let s: Table = self.m.get("stats")?;
        let n: f64 = s.get(key)?;
        s.set(key, n + 1.0)
    }

    /// `eval.S(kind, id)`
    fn scope(&self, c: &C, ev: &Table, kind: V, id: f64) -> R<Value> {
        let s: Function = ev.get("S")?;
        s.call((c.lv(&kind)?, id))
    }

    /// a scope block -> { this, rng, from_rec (the from scope, the same form), root (the same
    /// form), targets }
    fn parse_scope(&self, c: &C, ev: &Table, sr: &Table, b: &V) -> R<Value> {
        if !b.is_block() {
            return Ok(Value::Nil);
        }
        let t = c.field(b, "type")?.unq();
        let id = c.field(b, "id")?.num();
        let out = c.lua.create_table()?;
        out.set("targets", c.lua.create_table()?)?;
        let this = match id {
            Some(id) if t.truthy() && !t.eq_str("none") => self.scope(c, ev, kind_of(t), id)?,
            _ => ev.get("NONE")?,
        };
        out.set("this", this)?;
        let r = c.field(b, "random")?;
        if r.is_block() {
            let v = c.list(&r)?;
            let s0 = match v.first() {
                Some(s) => c.str(s)?,
                None => Value::Nil,
            };
            let s1 = match v.get(1) {
                Some(s) => c.str(s)?,
                None => Value::Nil,
            };
            let from_save: Function = sr.get("from_save")?;
            out.set("rng", from_save.call::<Value>((s0, s1))?)?;
        }
        out.set("from_rec", self.parse_scope(c, ev, sr, &c.field(b, "from")?)?)?;
        out.set("root", self.parse_scope(c, ev, sr, &c.field(b, "root")?)?)?;
        let targets: Table = out.get("targets")?;
        for st in c.fields(b, "saved_event_target")? {
            if st.is_block() {
                let tt = c.field(&st, "type")?.unq();
                let tid = c.field(&st, "id")?.num();
                let name = c.field(&st, "name")?.unq();
                if let Some(tid) = tid {
                    if tt.truthy() && name.truthy() {
                        targets.set(c.lv(&name)?, self.scope(c, ev, kind_of(tt), tid)?)?;
                    }
                }
            }
        }
        Ok(Value::Table(out))
    }

    /// the day index of the save's date (as eval.today counts: 360-day years, 30-day months)
    fn save_day(&self, c: &C, ev: &Table) -> R<f64> {
        let d = match c.meta("date")? {
            V::Str(s) => s.to_string(),
            V::Num(n) => lua_tostring(n),
            V::Nil | V::Bool(false) => String::new(),
            other => return err(format!("event_save: a save date of type {}", super::lw::vtype(&other))),
        };
        let d = d.replace('"', "");
        let mut parts = d.splitn(3, '.');
        let num = |s: Option<&str>| -> Option<f64> {
            let s = s?;
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s.parse::<f64>().ok()
        };
        let y = num(parts.next());
        let m = num(parts.next());
        // the day: its leading digits (the pattern is anchored only at the start)
        let dd = parts.next().and_then(|s| {
            let n = s.bytes().take_while(|b| b.is_ascii_digit()).count();
            num(Some(&s[..n]))
        });
        match (y, m, dd) {
            (Some(y), Some(m), Some(dd)) => Ok(y * 360.0 + (m - 1.0) * 30.0 + dd - 1.0),
            _ => {
                let today: Function = ev.get("today")?;
                today.call(())
            }
        }
    }

    fn entry_of(&self, c: &C, ev: &Table, sr: &Table, block: &V, holder: &V, day0: f64) -> R<Option<Table>> {
        let id = c.field(block, "event")?.unq();
        let days = c.field(block, "days")?.num().unwrap_or(0.0);
        let sc = self.parse_scope(c, ev, sr, &c.field(block, "scope")?)?;
        let Value::Table(sc) = sc else {
            return Ok(None);
        };
        if !id.truthy() {
            return Ok(None);
        }
        let none: Value = ev.get("NONE")?;
        let f: Value = sc.get("from_rec")?;
        let e = c.lua.create_table()?;
        e.set("id", c.lv(&id)?)?;
        e.set("days", days)?;
        let this: Value = sc.get("this")?;
        e.set("scope", this.clone())?;
        e.set("from", if truthy(&f) { tget(&f, "this")? } else { none.clone() })?;
        let ff = if truthy(&f) {
            let fr = tget(&f, "from_rec")?;
            if truthy(&fr) {
                tget(&fr, "this")?
            } else {
                Value::Nil
            }
        } else {
            Value::Nil
        };
        e.set("fromfrom", if truthy(&ff) { ff } else { none })?;
        e.set("from_rec", f)?;
        let root: Value = sc.get("root")?;
        e.set("root", if truthy(&root) { tget(&root, "this")? } else { this })?;
        e.set("targets", sc.get::<Value>("targets")?)?;
        let rng: Value = sc.get("rng")?;
        e.set("rng", if truthy(&rng) { rng } else { sr.get::<Function>("default")?.call::<Value>(())? })?;
        e.set("block", c.lv(block)?)?;
        e.set("holder", c.lv(holder)?)?;
        // counted from the save's day (the save is read when the first event is, maybe a day later)
        e.set("due", day0 + days)?;
        Ok(Some(e))
    }

    /// the blocks that hold an object's delayed events
    fn holder_of(&self, c: &C, kind: &Value, id: &Value, create: bool) -> R<V> {
        let id = c.v(id.clone()).num();
        let kind = match kind {
            Value::String(s) => s.to_string_lossy(),
            _ => return Ok(V::Nil),
        };
        if kind == "country" {
            let co = c.obj_of("country", id)?;
            let modules = if co.truthy() { c.field(&co, "modules")? } else { co };
            if !modules.is_block() {
                return Ok(V::Nil);
            }
            let mut m = c.field(&modules, "standard_event_module")?;
            if !m.is_block() && create {
                m = c.child(&modules, "standard_event_module")?;
            }
            return Ok(if m.is_block() { m } else { V::Nil });
        } else if kind == "planet" {
            return c.obj_of("planet", id);
        }
        Ok(V::Nil)
    }

    fn queue(&self, entry: &Table) -> R<()> {
        let events = self.events.borrow().clone();
        let Some(events) = events else {
            return err("engine.script.event_save: load before install");
        };
        let q: Function = events.get("queue_entry")?;
        let scope: Table = entry.get("scope")?;
        q.call::<()>((scope.get::<Value>("key")?, entry.clone()))
    }

    fn load(&self, c: &C) -> R<()> {
        if truthy(&self.m.get::<Value>("loaded")?) || !c.wget("tree")?.truthy() {
            return Ok(());
        }
        self.m.set("loaded", true)?;
        let ev = self.eval(c)?;
        let sr = self.sr(c)?;
        let day0 = self.save_day(c, &ev)?;
        let country = c.str("country")?;
        for cid in c.all("country")? {
            let h = self.holder_of(c, &country, &Value::Number(cid), false)?;
            for b in c.fields(&h, "delayed_event")? {
                if !b.is_block() {
                    continue;
                }
                if let Some(entry) = self.entry_of(c, &ev, &sr, &b, &h, day0)? {
                    self.queue(&entry)?;
                    self.stat("delayed")?;
                }
            }
        }
        for pid in c.all("planet")? {
            let h = c.obj("planet", pid)?;
            for b in c.fields(&h, "delayed_event")? {
                if !b.is_block() {
                    continue;
                }
                if let Some(entry) = self.entry_of(c, &ev, &sr, &b, &h, day0)? {
                    self.queue(&entry)?;
                    self.stat("delayed")?;
                }
            }
        }
        let tree = c.wget("tree")?;
        let state: Table = ev.get("state")?;
        let globals: Table = state.get("global_targets")?;
        for e in c.entries(&tree)? {
            if e.key_is("saved_event_target") && e.is_block() {
                let t = c.field(&e.value, "type")?.unq();
                let id = c.field(&e.value, "id")?.num();
                let name = c.field(&e.value, "name")?.unq();
                if let Some(id) = id {
                    if t.truthy() && name.truthy() {
                        globals.set(c.lv(&name)?, self.scope(c, &ev, kind_of(t), id)?)?;
                        self.stat("targets")?;
                    }
                }
            }
        }
        Ok(())
    }

    /// a scope block for the save: the scope, its random state, its root when another object, its
    /// from chain (records { this, rng, from_rec }; a from scope the script layer has no state
    /// for: a default scope's [I]), the saved event targets
    fn scope_block(&self, c: &C, sr: &Table, sc: &Value, rng: &Value, from_rec: &Value, root: &Value, targets: &Value) -> R<Table> {
        let tostring: Function = c.lua.globals().get("tostring")?;
        let b = c.lua.create_table()?;
        let bv = V::T(b.clone());
        let kind = tget(sc, "kind")?;
        let ty = match type_of(kind.clone()) {
            Value::Nil => c.str("galactic_object")?,
            other => other,
        };
        c.append(&bv, "type", &c.v(ty))?;
        let id = tget(sc, "id")?;
        c.append(&bv, "id", &if truthy(&id) { c.v(id) } else { V::Num(NO_ID) })?;
        c.append(&bv, "opener_id", &V::Num(NO_ID))?;
        let r = if truthy(rng) { rng.clone() } else { sr.get::<Function>("default")?.call::<Value>(())? };
        let seed: Value = tostring.call(tget(&r, "seed")?)?;
        let pos: Value = tostring.call(tget(&r, "pos")?)?;
        let list = c.lua.create_table()?;
        for (i, s) in [seed, pos].into_iter().enumerate() {
            let x = c.lua.create_table()?;
            x.set("text", s)?;
            list.raw_set(i + 1, x)?;
        }
        c.append(&bv, "random", &V::T(list))?;
        c.append(&bv, "random_allowed", &V::s("yes"))?;
        if truthy(root) && root.to_pointer() != sc.to_pointer() && kind_not_none(root)? {
            let rb = self.scope_block(c, sr, root, &Value::Nil, &Value::Nil, &Value::Nil, &Value::Nil)?;
            c.append(&bv, "root", &V::T(rb))?;
        }
        if truthy(from_rec) {
            let this = tget(from_rec, "this")?;
            if truthy(&this) && kind_not_none(&this)? {
                let fb = self.scope_block(c, sr, &this, &tget(from_rec, "rng")?, &tget(from_rec, "from_rec")?, &Value::Nil, &Value::Nil)?;
                c.append(&bv, "from", &V::T(fb))?;
            }
        }
        if let Value::Table(ts) = targets {
            let mut names: Vec<Value> = Vec::new();
            for pair in ts.pairs::<Value, Value>() {
                names.push(pair?.0);
            }
            sort_names(&mut names)?;
            for name in names {
                let t: Value = ts.get(name.clone())?;
                if truthy(&t) && kind_not_none(&t)? {
                    let st = c.lua.create_table()?;
                    let sv = V::T(st.clone());
                    let k = tget(&t, "kind")?;
                    let ty = match type_of(k) {
                        Value::Nil => c.str("galactic_object")?,
                        other => other,
                    };
                    c.append(&sv, "type", &c.v(ty))?;
                    c.append(&sv, "id", &c.v(tget(&t, "id")?))?;
                    c.append(&sv, "opener_id", &V::Num(NO_ID))?;
                    c.append_q(&sv, "name", &c.v(name), true)?;
                    c.append(&bv, "saved_event_target", &sv)?;
                }
            }
        } else if truthy(targets) {
            return err(format!("bad argument #1 to 'pairs' (table expected, got {})", targets.type_name()));
        }
        Ok(b)
    }

    fn on_queued(&self, c: &C, entry: &Table) -> R<()> {
        let scope: Value = entry.get("scope")?;
        let h = self.holder_of(c, &tget(&scope, "kind")?, &tget(&scope, "id")?, true)?;
        if !h.truthy() {
            return Ok(());
        }
        let sr = self.sr(c)?;
        let b = c.lua.create_table()?;
        let bv = V::T(b.clone());
        c.append_q(&bv, "event", &c.v(entry.get("id")?), true)?;
        c.append(&bv, "days", &c.v(entry.get("days")?))?;
        let mut from_rec: Value = entry.get("from_rec")?;
        if !truthy(&from_rec) {
            let from: Value = entry.get("from")?;
            if truthy(&from) && kind_not_none(&from)? {
                let r = c.lua.create_table()?;
                r.set("this", from)?;
                let ff: Value = entry.get("fromfrom")?;
                if truthy(&ff) {
                    let x = c.lua.create_table()?;
                    x.set("this", ff)?;
                    r.set("from_rec", x)?;
                }
                from_rec = Value::Table(r);
            }
        }
        let sb = self.scope_block(c, &sr, &scope, &entry.get("rng")?, &from_rec, &entry.get("root")?, &entry.get("targets")?)?;
        c.append(&bv, "scope", &V::T(sb))?;
        c.append(&h, "delayed_event", &bv)?;
        entry.set("block", b)?;
        entry.set("holder", c.lv(&h)?)?;
        self.stat("written")
    }

    fn on_tick(&self, c: &C, entry: &Table, days: Value) -> R<()> {
        let block: Value = entry.get("block")?;
        if truthy(&block) {
            c.wcall("set", (block, "days", days))?;
        }
        Ok(())
    }

    fn on_removed(&self, c: &C, entry: &Table) -> R<()> {
        let block: Value = entry.get("block")?;
        let holder: Value = entry.get("holder")?;
        if !truthy(&block) || !truthy(&holder) {
            return Ok(());
        }
        let h = c.v(holder);
        for e in c.entries(&h)?.into_iter().rev() {
            if e.key_is("delayed_event") && c.wcall("same", (c.lv(&e.value)?, block.clone()))?.truthy() {
                c.remove_entry(&h, e.pos)?;
                self.stat("removed")?;
                break;
            }
        }
        Ok(())
    }

    /// the save's scope block of a context (event chains, special projects): this, its random
    /// state (a copy), its from chain, root and saved targets
    fn ctx_block(&self, c: &C, ctx: &Table) -> R<Table> {
        let ev = self.eval(c)?;
        let sr = self.sr(c)?;
        let scope_rng: Value = ev.get("scope_rng")?;
        let rng = match scope_rng {
            Value::Function(f) => {
                let r: Value = f.call(ctx.clone())?;
                sr.get::<Function>("copy")?.call::<Value>(r)?
            }
            v if truthy(&v) => return err("attempt to call a non-function value (field 'scope_rng')"),
            _ => Value::Nil,
        };
        let mut from_rec: Value = ctx.get("from_rec")?;
        if !truthy(&from_rec) {
            let from: Value = ctx.get("from")?;
            if truthy(&from) && kind_not_none(&from)? {
                let r = c.lua.create_table()?;
                r.set("this", from)?;
                let ff: Value = ctx.get("fromfrom")?;
                if truthy(&ff) && kind_not_none(&ff)? {
                    let x = c.lua.create_table()?;
                    x.set("this", ff)?;
                    r.set("from_rec", x)?;
                }
                from_rec = Value::Table(r);
            }
        }
        self.scope_block(c, &sr, &ctx.get("this")?, &rng, &from_rec, &ctx.get("root")?, &ctx.get("targets")?)
    }

    fn report(&self) -> R<String> {
        let s: Table = self.m.get("stats")?;
        let n = |k: &str| -> R<i64> { Ok(s.get::<f64>(k)? as i64) };
        Ok(format!(
            "event save: {} delayed events loaded, {} global event targets; {} written, {} removed",
            n("delayed")?,
            n("targets")?,
            n("written")?,
            n("removed")?
        ))
    }
}

/// `table.sort(names)` with Lua's `<`: strings by bytes, numbers by value; mixed is an error.
fn sort_names(names: &mut [Value]) -> R<()> {
    let all_str = names.iter().all(|v| matches!(v, Value::String(_)));
    let all_num = names.iter().all(|v| matches!(v, Value::Number(_) | Value::Integer(_)));
    if all_str {
        names.sort_by(|a, b| match (a, b) {
            (Value::String(a), Value::String(b)) => a.as_bytes().cmp(&b.as_bytes()),
            _ => std::cmp::Ordering::Equal,
        });
        Ok(())
    } else if all_num {
        let f = |v: &Value| match v {
            Value::Number(n) => *n,
            Value::Integer(i) => *i as f64,
            _ => 0.0,
        };
        names.sort_by(|a, b| f(a).partial_cmp(&f(b)).unwrap_or(std::cmp::Ordering::Equal));
        Ok(())
    } else {
        err("attempt to compare two different types (table.sort of event target names)")
    }
}

fn table_arg(args: &MultiValue, i: usize, f: &str) -> R<Table> {
    match arg(args, i) {
        Value::Table(t) => Ok(t),
        v => err(format!("engine.script.event_save.{f}: a table expected, got {}", v.type_name())),
    }
}

/// The Lua module (`engine.script.event_save`).
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    // the modules the Lua required when it loaded, in its order
    let require: Function = lua.globals().get("require")?;
    require.call::<Value>("engine.world")?;
    require.call::<Value>("engine.slice")?;
    require.call::<Value>("simscript.eval")?;
    require.call::<Value>("engine.script.scope_random")?;

    let m = lua.create_table()?;
    m.set("loaded", false)?;
    let stats = lua.create_table()?;
    for k in ["delayed", "targets", "written", "removed"] {
        stats.set(k, 0.0)?;
    }
    m.set("stats", stats)?;
    let st = Rc::new(St { lw: lw.clone(), m: m.clone(), events: RefCell::new(None) });

    macro_rules! f {
        ($name:literal, |$s:ident, $c:ident, $a:ident| $body:expr) => {{
            let $s = st.clone();
            m.set(
                $name,
                lua.create_function(move |lua, $a: MultiValue| {
                    let $c = $s.lw.cx(lua)?;
                    $body
                })?,
            )?;
        }};
    }
    f!("parse_scope", |s, c, a| {
        let ev = s.eval(&c)?;
        let sr = s.sr(&c)?;
        Ok(one(s.parse_scope(&c, &ev, &sr, &c.v(arg(&a, 0)))?))
    });
    f!("load", |s, c, a| {
        let _ = &a;
        s.load(&c)?;
        Ok(MultiValue::new())
    });
    f!("on_queued", |s, c, a| {
        s.on_queued(&c, &table_arg(&a, 0, "on_queued")?)?;
        Ok(MultiValue::new())
    });
    f!("on_tick", |s, c, a| {
        s.on_tick(&c, &table_arg(&a, 0, "on_tick")?, arg(&a, 1))?;
        Ok(MultiValue::new())
    });
    f!("on_removed", |s, c, a| {
        s.on_removed(&c, &table_arg(&a, 0, "on_removed")?)?;
        Ok(MultiValue::new())
    });
    f!("scope_block", |s, c, a| {
        let sr = s.sr(&c)?;
        Ok(one(Value::Table(s.scope_block(&c, &sr, &arg(&a, 0), &arg(&a, 1), &arg(&a, 2), &arg(&a, 3), &arg(&a, 4))?)))
    });
    f!("ctx_block", |s, c, a| Ok(one(Value::Table(s.ctx_block(&c, &table_arg(&a, 0, "ctx_block")?)?))));
    {
        let s = st.clone();
        m.set("report", lua.create_function(move |_, _: MultiValue| s.report())?)?;
    }
    {
        let s = st.clone();
        m.set(
            "install",
            lua.create_function(move |_, ev: Table| {
                *s.events.borrow_mut() = Some(ev.clone());
                ev.set("on_queued", s.m.get::<Value>("on_queued")?)?;
                ev.set("on_tick", s.m.get::<Value>("on_tick")?)?;
                ev.set("on_removed", s.m.get::<Value>("on_removed")?)?;
                ev.set("ensure", s.m.get::<Value>("load")?)?;
                Ok(())
            })?,
        )?;
    }
    Ok(m)
}

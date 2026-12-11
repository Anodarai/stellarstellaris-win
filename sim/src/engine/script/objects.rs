//! `engine.script.objects` in Rust: the engine side of the effects that make the game's objects
//! (simscript/handlers/objects*.lua queue them; docs/script_objects.md has each effect's semantics
//! from the 4.5.2 Linux build). The appliers are registered in engine.systems.effects under the
//! queued effect's type by the domain modules this loads (`engine.script.objects_<domain>`) and
//! applied at the barrier (E.flush) to the world in the save's own form.
//!
//! The module stays a Lua table: `stats`, `errors`, `draws`, `stale`, `rebuilds`,
//! `rebuild_seconds` and `wrapped` are its fields, which other Lua reads and writes; the functions
//! read them at call time. Rust domain modules use [`Ob`], the same functions without the Lua call.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use super::lw::{arg, err, one, Lw, C, R, V};

pub const NO_ID: f64 = 4294967295.0;

/// The module's state, shared by the Rust domain modules.
pub struct Ob {
    pub lw: Rc<Lw>,
    /// the module table
    pub m: Table,
    lua: mlua::WeakLua,
    /// `objects.ordered`'s cache: folder -> its Lua list `{ { name, definition } ... }`
    ordered: RefCell<HashMap<String, Table>>,
}

/// The text of a Lua error as `tostring(err)` gives it in a `pcall`.
pub fn lua_err_text(e: &mlua::Error) -> String {
    match e {
        mlua::Error::RuntimeError(s) => s.clone(),
        mlua::Error::CallbackError { cause, .. } => lua_err_text(cause),
        mlua::Error::WithContext { cause, .. } => lua_err_text(cause),
        other => other.to_string(),
    }
}

pub fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

impl Ob {
    pub fn cx(&self, lua: &Lua) -> R<C> {
        self.lw.cx(lua)
    }

    fn lua(&self) -> R<Lua> {
        self.lua.try_upgrade().ok_or_else(|| mlua::Error::RuntimeError("engine.script.objects: the Lua state is gone".into()))
    }

    fn stat(&self, kind: &str) -> R<Table> {
        let stats: Table = self.m.get("stats")?;
        match stats.get::<Value>(kind)? {
            Value::Table(s) => Ok(s),
            _ => {
                let lua = self.lua()?;
                let s = lua.create_table()?;
                s.set("applied", 0.0)?;
                s.set("skipped", lua.create_table()?)?;
                stats.set(kind, s.clone())?;
                Ok(s)
            }
        }
    }

    /// `objects.applied(kind[, value])` -> value or true: the effect did its work
    pub fn applied(&self, kind: &str, value: Value) -> R<Value> {
        let s = self.stat(kind)?;
        let n: f64 = s.get("applied")?;
        s.set("applied", n + 1.0)?;
        Ok(if let Value::Nil = value { Value::Boolean(true) } else { value })
    }

    /// `objects.skipped(kind, why)` -> nil: the effect did nothing, and why
    pub fn skipped(&self, kind: &str, why: &str) -> R<Value> {
        let s = self.stat(kind)?;
        let sk: Table = s.get("skipped")?;
        let n: Option<f64> = sk.get(why)?;
        sk.set(why, n.unwrap_or(0.0) + 1.0)?;
        Ok(Value::Nil)
    }

    /// `objects.err(msg)`: kept, the first 20
    pub fn err(&self, msg: &str) -> R<()> {
        let errors: Table = self.m.get("errors")?;
        if errors.raw_len() < 20 {
            errors.raw_set(errors.raw_len() + 1, msg)?;
        }
        Ok(())
    }

    /// `objects.draw()`: one draw of the game's generator (CRandom, the global stream: RUST.rand)
    pub fn draw(&self, c: &C) -> R<f64> {
        let n: f64 = self.m.get("draws")?;
        self.m.set("draws", n + 1.0)?;
        let rust: Table = c.lua.globals().get("RUST")?;
        rust.get::<Function>("rand")?.call(())
    }

    /// `objects.new_id(store)`: the id a new object of the store takes; the store made if the save
    /// has none
    pub fn new_id(&self, c: &C, store: &str) -> R<V> {
        c.wcall("ensure_store", store)?;
        c.wcall("next_index", store)
    }

    /// `objects.create(store, block)` -> id: a new object at the store's end
    pub fn create(&self, c: &C, store: &str, block: &V) -> R<f64> {
        let id = self.new_id(c, store)?;
        c.wcall("create", (store, c.lv(&id)?, c.lv(block)?))?;
        match id.num() {
            Some(n) => Ok(n),
            None => err(format!("objects.create: {store}'s next index is not a number")),
        }
    }

    /// `objects.def(folder, key)`: a definition's block, or nil
    pub fn def(&self, c: &C, folder: &str, key: &V) -> R<V> {
        match key {
            V::Str(k) => c.def_block(folder, k),
            V::Num(n) => c.def_block(folder, &crate::world::lua_tostring(*n)),
            V::Nil | V::Bool(false) => Ok(V::Nil),
            // (defs.get of another value: never a definition)
            _ => Ok(V::Nil),
        }
    }

    /// `objects.ordered(folder)` -> `{ { name, definition } ... }` in the game's database order
    /// (the files in load order, then their line), cached
    pub fn ordered(&self, c: &C, folder: &str) -> R<Table> {
        if let Some(t) = self.ordered.borrow().get(folder) {
            return Ok(t.clone());
        }
        let tostring: Function = c.lua.globals().get("tostring")?;
        let mut l: Vec<(Rc<str>, Table, Vec<u8>, f64)> = Vec::new();
        for (name, d) in c.def_folder(folder)? {
            let file: mlua::String = tostring.call(d.get::<Value>("file")?)?;
            let line: Option<f64> = match d.get::<Value>("line")? {
                Value::Number(n) => Some(n),
                Value::Integer(i) => Some(i as f64),
                _ => None,
            };
            l.push((name, d, file.as_bytes().to_vec(), line.unwrap_or(0.0)));
        }
        super::runtime::sort_by_file_line(&mut l, |x| (&x.2, x.3));
        let t = c.lua.create_table_with_capacity(l.len(), 0)?;
        for (i, (name, d, _, _)) in l.into_iter().enumerate() {
            let e = c.lua.create_table_with_capacity(2, 0)?;
            e.raw_set(1, &*name)?;
            e.raw_set(2, d)?;
            t.raw_set(i + 1, e)?;
        }
        self.ordered.borrow_mut().insert(folder.to_string(), t.clone());
        Ok(t)
    }

    /// `objects.ordered` as (name, record) pairs.
    pub fn ordered_list(&self, c: &C, folder: &str) -> R<Vec<(Rc<str>, Table)>> {
        let t = self.ordered(c, folder)?;
        let mut out = Vec::with_capacity(t.raw_len());
        for e in t.sequence_values::<Table>() {
            let e = e?;
            let name: mlua::String = e.raw_get(1)?;
            out.push((Rc::from(&*name.to_string_lossy()), e.raw_get(2)?));
        }
        Ok(out)
    }

    /// `objects.list_of(obj, key)`: the list block `key = { }` of obj, made when missing
    pub fn list_of(&self, c: &C, obj: &V, key: &str) -> R<V> {
        let l = c.field(obj, key)?;
        if l.is_block() {
            Ok(l)
        } else {
            c.child(obj, key)
        }
    }

    /// `objects.on_action(name, this, from)`: an on_action through the script layer (this and
    /// from as eval scopes, or nil); an error kept
    pub fn on_action(&self, c: &C, name: &str, this: Value, from: Value) -> R<()> {
        let r = (|| -> R<()> {
            let events = match c.loaded("simscript.events")? {
                Some(t) => t,
                None => c.require("simscript.events")?,
            };
            let eval = match c.loaded("simscript.eval")? {
                Some(t) => t,
                None => c.require("simscript.eval")?,
            };
            let ctx = if truthy(&from) { eval.get::<Function>("new_ctx")?.call::<Value>(from)? } else { Value::Nil };
            events.get::<Function>("on_action")?.call::<()>((name, this, ctx))
        })();
        if let Err(e) = r {
            self.err(&format!("{name}: {}", lua_err_text(&e)))?;
        }
        Ok(())
    }

    /// `objects.touch()` as the Lua's callers make it (the field, looked up at call time)
    pub fn touch(&self) -> R<()> {
        self.m.get::<Function>("touch")?.call(())
    }

    /// `objects.fresh()` (the field)
    pub fn fresh(&self) -> R<()> {
        self.m.get::<Function>("fresh")?.call(())
    }

    /// `systems.effects[name](t)`: another applier, as it is now (maybe wrapped)
    pub fn effect(&self, c: &C, name: &str, t: Table) -> R<Value> {
        let systems = c.require("engine.systems")?;
        let effects: Table = systems.get("effects")?;
        let f: Function = effects.get(name)?;
        f.call(t)
    }

    /// `objects.set_meta(key, value)`: a top-level value of the save, in the tree (written back)
    /// and in world.meta
    pub fn set_meta(&self, c: &C, key: &str, value: Value) -> R<()> {
        let tostring: Function = c.lua.globals().get("tostring")?;
        let text: Value = tostring.call(value)?;
        let meta: Table = c.w.get("meta")?;
        meta.set(key, text.clone())?;
        let tree: Value = c.w.get("tree")?;
        if truthy(&tree) {
            c.wcall("set", (tree, key, text))?;
        }
        Ok(())
    }

    /// `objects.<domain>.<name>` when that domain module is loaded and has it
    pub fn domain_fn(&self, domain: &str, name: &str) -> R<Option<Function>> {
        match self.m.get::<Value>(domain)? {
            Value::Table(d) => match d.get::<Value>(name)? {
                Value::Function(f) => Ok(Some(f)),
                _ => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// `objects.<domain>` is loaded
    pub fn has_domain(&self, domain: &str) -> R<bool> {
        Ok(truthy(&self.m.get::<Value>(domain)?))
    }

    /// Registers an applier: `systems.effects[name] = f`
    pub fn register(self: &Rc<Self>, lua: &Lua, name: &'static str, f: impl Fn(&Ob, &C, Table) -> R<Value> + 'static) -> R<()> {
        let ob = self.clone();
        let func = lua.create_function(move |lua, t: Value| {
            let c = ob.cx(lua)?;
            let t = match t {
                Value::Table(t) => t,
                other => return err(format!("{name}: a table expected, got {}", other.type_name())),
            };
            f(&ob, &c, t)
        })?;
        let require: Function = lua.globals().get("require")?;
        let systems: Table = require.call("engine.systems")?;
        let effects: Table = systems.get("effects")?;
        effects.set(name, func)
    }
}

/// The objects state of a layer (engine.script.objects required first, as the Lua domains did).
pub fn of(lua: &Lua, lw: &Rc<Lw>) -> R<Rc<Ob>> {
    if lw.ob.borrow().is_none() {
        let require: Function = lua.globals().get("require")?;
        require.call::<Value>("engine.script.objects")?;
    }
    match lw.ob.borrow().as_ref() {
        Some(o) => Ok(o.clone()),
        None => err("engine.script.objects did not load"),
    }
}

/// `t[key]` of a Lua table as a value
pub fn tv(c: &C, t: &Table, key: &str) -> R<V> {
    Ok(c.v(t.get::<Value>(key)?))
}

/// An id argument as `world.object` takes it (a number; anything else finds nothing)
pub fn idn(v: &V) -> Option<f64> {
    match v {
        V::Num(n) => Some(*n),
        _ => None,
    }
}

/// `x and t[key]` of a value that may be a table (nil for nil)
pub fn sub(c: &C, v: &V, key: &str) -> R<V> {
    match v {
        V::T(t) => tv(c, t, key),
        V::Nil | V::Bool(false) => Ok(V::Nil),
        other => err(format!("attempt to index a {} value (field '{key}')", super::lw::vtype(other))),
    }
}

/// A number field of an effect (`t.x`): an error when it is not a number, as the Lua's
/// arithmetic on it would be.
pub fn need_num(v: &V, what: &str) -> R<f64> {
    match v {
        V::Num(n) => Ok(*n),
        V::Str(s) => crate::world::lua_tonumber(s.as_bytes()).ok_or_else(|| mlua::Error::RuntimeError(format!("attempt to perform arithmetic on field '{what}' (a string value)"))),
        other => err(format!("attempt to perform arithmetic on field '{what}' (a {} value)", super::lw::vtype(other))),
    }
}

/// `package.loaded["simscript.eval"]`
pub fn eval_of(c: &C) -> R<Option<Table>> {
    c.loaded("simscript.eval")
}

/// `eval.S(kind, id)`
pub fn scope(eval: &Table, kind: &str, id: f64) -> R<Value> {
    eval.get::<Function>("S")?.call((kind, id))
}

/// `names(block, key)`: the texts of a definition's list `key = { a b c }`, unquoted
pub fn names(c: &C, block: &V, key: &str) -> R<Vec<Rc<str>>> {
    let l = if block.truthy() { c.dfield(block, key)? } else { V::Nil };
    let mut out = Vec::new();
    if l.is_block() {
        for e in c.entries(&l)? {
            if e.key.is_none() {
                if let Some(t) = &e.text {
                    out.push(Rc::from(super::lw::unq(t)));
                }
            }
        }
    }
    Ok(out)
}

/// A Lua list of quoted tokens (`{ { text = x, quoted = true } ... }`)
pub fn quoted_list(c: &C, items: &[Rc<str>]) -> R<V> {
    let t = c.lua.create_table_with_capacity(items.len(), 0)?;
    for (i, s) in items.iter().enumerate() {
        let x = c.lua.create_table_with_capacity(0, 2)?;
        x.raw_set("text", &**s)?;
        x.raw_set("quoted", true)?;
        t.raw_set(i + 1, x)?;
    }
    Ok(V::T(t))
}

/// `r % n + 1` as a 0-based index (`r` a draw: a whole number)
pub fn pick(r: f64, n: usize) -> usize {
    super::scope_random::lua_mod(r, n as f64) as usize
}

/// `x == v` of a list text (`tonumber(x) == v`)
pub fn text_is(x: &str, v: f64) -> bool {
    crate::world::lua_tonumber(x.as_bytes()) == Some(v)
}

/// `objects.ref(v)`: a reference as the save writes it: an id, or nil for none
pub fn rf(v: &V) -> Option<f64> {
    v.num().filter(|n| *n != NO_ID)
}

/// The Lua module (`engine.script.objects`), with its domains and engine.script.creation loaded.
pub fn module(lua: &Lua, lw: &Rc<Lw>) -> R<Table> {
    let require: Function = lua.globals().get("require")?;
    let world: Table = require.call("engine.world")?;
    require.call::<Value>("engine.defs")?;
    require.call::<Value>("engine.systems")?;
    let kinds: Table = world.get("KINDS")?;
    for (k, v) in [
        ("ambient_object", "ambient_object"),
        ("bypass", "bypasses"),
        ("natural_wormhole", "natural_wormholes"),
        ("ship_design", "ship_design"),
    ] {
        if !truthy(&kinds.get::<Value>(k)?) {
            kinds.set(k, v)?;
        }
    }

    let m = lua.create_table()?;
    m.set("stats", lua.create_table()?)?;
    m.set("errors", lua.create_table()?)?;
    m.set("NO_ID", NO_ID)?;
    m.set("draws", 0.0)?;
    m.set("stale", false)?;
    m.set("wrapped", lua.create_table()?)?;
    let ob = Rc::new(Ob { lw: lw.clone(), m: m.clone(), lua: lua.weak(), ordered: RefCell::new(HashMap::new()) });
    *lw.ob.borrow_mut() = Some(ob.clone());

    m.set(
        "unq",
        lua.create_function(|lua, v: Value| {
            Ok(match v {
                Value::String(s) => {
                    let b = s.as_bytes().to_vec();
                    if b.len() >= 2 && b[0] == b'"' && b[b.len() - 1] == b'"' {
                        Value::String(lua.create_string(&b[1..b.len() - 1])?)
                    } else {
                        Value::String(s)
                    }
                }
                other => other,
            })
        })?,
    )?;
    macro_rules! f {
        ($name:literal, |$o:ident, $c:ident, $a:ident| $body:expr) => {{
            let $o = ob.clone();
            m.set(
                $name,
                lua.create_function(move |lua, $a: MultiValue| {
                    let $c = $o.cx(lua)?;
                    $body
                })?,
            )?;
        }};
    }
    f!("applied", |o, c, a| {
        let _ = &c;
        let kind = str_arg(&a, 0)?;
        Ok(one(o.applied(&kind, arg(&a, 1))?))
    });
    f!("skipped", |o, c, a| {
        let _ = &c;
        let kind = str_arg(&a, 0)?;
        let why = str_arg(&a, 1)?;
        Ok(one(o.skipped(&kind, &why)?))
    });
    f!("err", |o, c, a| {
        let _ = &c;
        let errors: Table = o.m.get("errors")?;
        if errors.raw_len() < 20 {
            errors.raw_set(errors.raw_len() + 1, arg(&a, 0))?;
        }
        Ok(MultiValue::new())
    });
    f!("draw", |o, c, a| {
        let _ = &a;
        Ok(one(Value::Number(o.draw(&c)?)))
    });
    f!("new_id", |o, c, a| {
        let store = str_arg(&a, 0)?;
        Ok(one(c.lv(&o.new_id(&c, &store)?)?))
    });
    f!("create", |o, c, a| {
        let store = str_arg(&a, 0)?;
        let id = o.new_id(&c, &store)?;
        c.wcall("create", (store.as_str(), c.lv(&id)?, arg(&a, 1)))?;
        Ok(one(c.lv(&id)?))
    });
    f!("set_meta", |o, c, a| {
        let tostring: Function = c.lua.globals().get("tostring")?;
        let key: String = tostring.call(arg(&a, 0))?;
        o.set_meta(&c, &key, arg(&a, 1))?;
        Ok(MultiValue::new())
    });
    f!("ref", |o, c, a| {
        let _ = &o;
        Ok(one(match rf(&c.v(arg(&a, 0))) {
            Some(n) => Value::Number(n),
            None => Value::Nil,
        }))
    });
    f!("def", |o, c, a| {
        let folder = str_arg(&a, 0)?;
        Ok(one(c.lv(&o.def(&c, &folder, &c.v(arg(&a, 1)))?)?))
    });
    f!("ordered", |o, c, a| {
        let folder = str_arg(&a, 0)?;
        Ok(one(Value::Table(o.ordered(&c, &folder)?)))
    });
    f!("list_of", |o, c, a| {
        let key = str_arg(&a, 1)?;
        Ok(one(c.lv(&o.list_of(&c, &c.v(arg(&a, 0)), &key)?)?))
    });
    f!("on_action", |o, c, a| {
        let name = str_arg(&a, 0)?;
        o.on_action(&c, &name, arg(&a, 1), arg(&a, 2))?;
        Ok(MultiValue::new())
    });
    f!("touch", |o, c, a| {
        let _ = (&c, &a);
        o.m.set("stale", true)?;
        Ok(MultiValue::new())
    });
    f!("fresh", |o, c, a| {
        let _ = &a;
        if !truthy(&o.m.get::<Value>("stale")?) {
            return Ok(MultiValue::new());
        }
        o.m.set("stale", false)?;
        let engine = c.loaded("engine")?;
        let source: Value = match &engine {
            Some(e) => e.get("modifier_source")?,
            None => Value::Nil,
        };
        let rebuild: Value = match &source {
            Value::Table(s) => s.get("rebuild")?,
            _ => Value::Nil,
        };
        if truthy(&rebuild) {
            let rust: Table = c.lua.globals().get("RUST")?;
            let clock: Function = rust.get("clock")?;
            let t0: f64 = clock.call(())?;
            let r = match &rebuild {
                Value::Function(f) => f.call::<()>(()),
                other => Err(mlua::Error::RuntimeError(format!("attempt to call a {} value", other.type_name()))),
            };
            if let Err(e) = r {
                o.err(&format!("modifier rebuild: {}", lua_err_text(&e)))?;
            }
            let n: Option<f64> = o.m.get("rebuilds")?;
            o.m.set("rebuilds", n.unwrap_or(0.0) + 1.0)?;
            let s: Option<f64> = o.m.get("rebuild_seconds")?;
            let t1: f64 = clock.call(())?;
            o.m.set("rebuild_seconds", s.unwrap_or(0.0) + t1 - t0)?;
        }
        Ok(MultiValue::new())
    });
    f!("touching", |o, c, a| {
        let name = str_arg(&a, 0)?;
        touching(&o, &c, &name)?;
        Ok(MultiValue::new())
    });
    f!("report", |o, c, a| {
        let _ = (&c, &a);
        Ok(one(Value::String(c.lua.create_string(report(&o)?)?)))
    });

    // the domains (they require this module: it is registered first)
    let loaded: Table = lua.globals().get::<Table>("package")?.get("loaded")?;
    loaded.set("engine.script.objects", m.clone())?;
    for name in ["colony", "fleets", "leaders", "countries", "galaxy", "starbase"] {
        let module = format!("engine.script.objects_{name}");
        if let Err(e) = require.call::<Value>(module.as_str()) {
            let text = lua_err_text(&e);
            if !text.contains(&format!("module '{module}' not found")) {
                return Err(e);
            }
        }
    }
    // what changes a carrier's modifiers: marks them stale
    require.call::<Value>("engine.script.creation")?;
    // (what the start script reads, the carriers' district caps, comes from the deposits, the
    // planet class and the timed modifiers: districts, buildings and pops do not mark the graph
    // stale, which would cost a rebuild of the whole graph for each read in game_start.12) [I]
    {
        let c = ob.cx(lua)?;
        for n in [
            "add_deposit",
            "remove_deposit",
            "clear_deposits",
            "change_pc",
            "add_timed_modifier",
            "remove_timed_modifier",
            "clear_blockers",
            "add_blocker",
            "change_planet_size",
            "set_deposit",
        ] {
            touching(&ob, &c, n)?;
        }
    }
    Ok(m)
}

/// `objects.touching(name)`: the applier wrapped to mark the carriers' modifiers stale when it
/// did its work
fn touching(ob: &Rc<Ob>, c: &C, name: &str) -> R<()> {
    let systems = c.require("engine.systems")?;
    let effects: Table = systems.get("effects")?;
    let f: Value = effects.get(name)?;
    let wrapped: Table = ob.m.get("wrapped")?;
    let Value::Function(f) = f else {
        return Ok(());
    };
    if truthy(&wrapped.get::<Value>(name)?) {
        return Ok(());
    }
    wrapped.set(name, true)?;
    let o = ob.clone();
    let w = c.lua.create_function(move |_, t: Value| {
        let r: Value = f.call::<MultiValue>(t)?.into_iter().next().unwrap_or(Value::Nil);
        if truthy(&r) {
            o.touch()?;
        }
        Ok(r)
    })?;
    effects.set(name, w)
}

fn str_arg(a: &MultiValue, i: usize) -> R<String> {
    match arg(a, i) {
        Value::String(s) => Ok(s.to_string_lossy().to_string()),
        Value::Number(n) => Ok(crate::world::lua_tostring(n)),
        Value::Integer(n) => Ok(crate::world::lua_tostring(n as f64)),
        v => err(format!("engine.script.objects: a string expected (argument {}), got {}", i + 1, v.type_name())),
    }
}

fn report(o: &Ob) -> R<String> {
    let stats: Table = o.m.get("stats")?;
    let mut keys: Vec<String> = Vec::new();
    for p in stats.pairs::<String, Value>() {
        keys.push(p?.0);
    }
    keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let mut parts = Vec::new();
    for k in keys {
        let s: Table = stats.get(k.as_str())?;
        let mut sk: Vec<String> = Vec::new();
        let skipped: Table = s.get("skipped")?;
        for p in skipped.pairs::<String, f64>() {
            let (why, n) = p?;
            sk.push(format!("{why} {}", n as i64));
        }
        sk.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        let applied: f64 = s.get("applied")?;
        parts.push(format!(
            "{k} {}{}",
            applied as i64,
            if sk.is_empty() { String::new() } else { format!(" (skipped: {})", sk.join(", ")) }
        ));
    }
    let draws: f64 = o.m.get("draws")?;
    let rebuilds: Option<f64> = o.m.get("rebuilds")?;
    let secs: Option<f64> = o.m.get("rebuild_seconds")?;
    let mut line = format!(
        "script objects: {}; {} draws; {} modifier rebuilds in {:.2} s",
        if parts.is_empty() { "nothing applied".to_string() } else { parts.join("; ") },
        draws as i64,
        rebuilds.unwrap_or(0.0) as i64,
        secs.unwrap_or(0.0)
    );
    let errors: Table = o.m.get("errors")?;
    for e in errors.sequence_values::<Value>() {
        let tostring: Function = o.lua()?.globals().get("tostring")?;
        let s: String = tostring.call(e?)?;
        line.push_str(&format!("\n  error: {s}"));
    }
    Ok(line)
}

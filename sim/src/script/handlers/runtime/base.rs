//! What the area's handlers share: the scope they are asked of, the readers
//! (`engine/script/runtime.lua`), Lua values compared as the Lua compares them.

use std::rc::Rc;

use mlua::{Function, IntoLuaMulti, Table, Value};

use crate::script::core::{err, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::scope::{Scope, ScopeData};
use crate::script::tree::{Block, Stmt};

pub use crate::script::core::{tonumber, truthy};

/// `ctx.this`
pub struct This {
    pub sc: Scope,
    pub d: Rc<ScopeData>,
}

impl This {
    pub fn kind(&self) -> &str {
        &self.d.kind
    }
    pub fn is(&self, kind: &str) -> bool {
        &*self.d.kind == kind
    }
    pub fn among(&self, kinds: &[&str]) -> bool {
        kinds.contains(&&*self.d.kind)
    }
    /// `== NONE`
    pub fn none(&self) -> bool {
        self.sc.is_none()
    }
    pub fn id(&self, sx: &Sx) -> R<Value> {
        self.d.id.to_value(&sx.lua()?)
    }
}

pub fn of(sx: &Sx, sc: &Scope) -> This {
    let d = sx.scopes.borrow().get(sc);
    This { sc: sc.clone(), d }
}

pub fn this(sx: &Sx, ctx: &Ctx) -> R<This> {
    let sc = sx.this_some(ctx)?;
    Ok(of(sx, &sc))
}

/// yes(e): e.value.text ~= "no"
pub fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// A block trigger's parameter: the last statement of the key (lowercased); none when the value
/// is a text.
pub fn param<'a>(e: &'a Stmt, key: &str) -> Option<&'a Rc<Stmt>> {
    e.value.block()?.stmts.iter().rev().find(|s| &*s.lk == key)
}

/// A parameter's text.
pub fn param_text<'a>(e: &'a Stmt, key: &str) -> Option<&'a str> {
    param(e, key)?.value.text()
}

// ---------------------------------------------------------------------------------------------
// the walker: the Rust one when `script.core` is installed, else eval's (`Sx::eval_*`)

pub fn m_fn(sx: &Sx, name: &str) -> R<Function> {
    sx.m.raw_get(name)
}

/// eval.value(s.value, ctx, s)
pub fn value(sx: &Sx, s: &Stmt, ctx: &Ctx) -> R<f64> {
    match s.value.text().and_then(|t| crate::world::lua_tonumber(t.as_bytes())) {
        Some(n) => Ok(n),
        None => sx.eval_value(s, ctx),
    }
}

/// eval.trigger(block, ctx)
pub fn block_trigger(sx: &Sx, b: &Block, ctx: &Ctx) -> R<bool> {
    sx.eval_trigger(b, ctx, &[])
}

/// eval.trigger(def, ctx) for a block of a definition (a table, or a store handle)
pub fn def_trigger(sx: &Sx, def: &Value, ctx: Value) -> R<bool> {
    let r: Value = m_fn(sx, "trigger")?.call((def.clone(), ctx))?;
    Ok(truthy(&r))
}

/// eval.new_ctx(this, nil, nil, file)
pub fn new_ctx(sx: &Sx, sc: &Scope, file: &str) -> R<Value> {
    m_fn(sx, "new_ctx")?.call((sx.scope_value(&Some(sc.clone())), Value::Nil, Value::Nil, file))
}

/// The scope `<trigger> = <target>` names, or None.
pub fn target(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<This>> {
    let Some(t) = e.value.text() else { return Ok(None) };
    resolve_some(sx, t, e, ctx)
}

/// A text resolved to a scope that is there.
pub fn resolve_some(sx: &Sx, t: &str, e: &Stmt, ctx: &Ctx) -> R<Option<This>> {
    let (found, sc) = sx.eval_resolve(t, ctx, e)?;
    Ok(match sc {
        Some(s) if found && !s.is_none() => Some(of(sx, &s)),
        _ => None,
    })
}

/// eval.S(kind, id)
pub fn scope(sx: &Sx, kind: &str, id: &Value) -> R<Scope> {
    sx.sc(kind, id)
}

// ---------------------------------------------------------------------------------------------
// the readers

/// `engine/script/runtime.lua` (None without it: every handler is then false).
pub struct Rt {
    pub t: Table,
}

pub fn rt(sx: &Sx) -> R<Option<Rt>> {
    Ok(sx.module("engine.script.runtime").ok().map(|t| Rt { t }))
}

impl Rt {
    pub fn v(&self, name: &str, args: impl IntoLuaMulti) -> R<Value> {
        match self.t.raw_get::<Value>(name)? {
            Value::Function(f) => f.call(args),
            other => err(format!("attempt to call field '{name}' (a {} value)", other.type_name())),
        }
    }
    /// the result's truth
    pub fn b(&self, name: &str, args: impl IntoLuaMulti) -> R<bool> {
        Ok(truthy(&self.v(name, args)?))
    }
    /// the result's items (`ipairs(r.name(...) or {})`)
    pub fn l(&self, name: &str, args: impl IntoLuaMulti) -> R<Vec<Value>> {
        items(&self.v(name, args)?)
    }
    /// two results
    pub fn v2(&self, name: &str, args: impl IntoLuaMulti) -> R<(Value, Value)> {
        match self.t.raw_get::<Value>(name)? {
            Value::Function(f) => f.call(args),
            other => err(format!("attempt to call field '{name}' (a {} value)", other.type_name())),
        }
    }
}

/// A module's function called (`require(module)[name](args)`).
pub fn call(sx: &Sx, module: &'static str, name: &str, args: impl IntoLuaMulti) -> R<Value> {
    sx.mcall(module, name, args)
}

/// A function written in Lua, made once: `chunk` is given eval and returns it.
pub fn lua_fn(sx: &Sx, key: &str, chunk: &str) -> R<Function> {
    let lua = sx.lua()?;
    if let Value::Function(f) = lua.named_registry_value::<Value>(key)? {
        return Ok(f);
    }
    let f: Function = lua.load(chunk).set_name(format!("={key}")).call(sx.m.clone())?;
    lua.set_named_registry_value(key, f.clone())?;
    Ok(f)
}

/// engine.world.field(obj, key)
pub fn field(sx: &Sx, obj: &Value, key: impl mlua::IntoLua) -> R<Value> {
    call(sx, "engine.world", "field", (obj.clone(), key))
}

/// engine.world.object(store, id)
pub fn object(sx: &Sx, store: &str, id: &Value) -> R<Value> {
    call(sx, "engine.world", "object", (store, id.clone()))
}

/// E[name](args)
pub fn e(sx: &Sx, name: &'static str, args: impl IntoLuaMulti) -> R<Value> {
    sx.e_call(name, args)
}

// ---------------------------------------------------------------------------------------------
// Lua values

/// `ipairs(t or {})`'s values
pub fn items(v: &Value) -> R<Vec<Value>> {
    let Value::Table(t) = v else {
        return if truthy(v) { err(format!("bad argument #1 to 'ipairs' (table expected, got {})", v.type_name())) } else { Ok(Vec::new()) };
    };
    let mut out = Vec::new();
    let mut i = 1;
    loop {
        let x: Value = t.get(i)?;
        if x.is_nil() {
            return Ok(out);
        }
        out.push(x);
        i += 1;
    }
}

/// `v == s`
pub fn is_str(v: &Value, s: &str) -> bool {
    matches!(v, Value::String(x) if x.as_bytes() == s.as_bytes())
}

/// `v == b` for a boolean b: false for anything but that boolean
pub fn is_bool(v: &Value, b: bool) -> bool {
    matches!(v, Value::Boolean(x) if *x == b)
}

/// `a == b`
pub fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Integer(y)) | (Value::Integer(y), Value::Number(x)) => *x == *y as f64,
        (Value::Integer(x), Value::Integer(y)) => x == y,
        (Value::UserData(x), Value::UserData(y)) => x == y,
        _ => crate::script::core::lua_eq(a, b),
    }
}

/// Whether the list has the value.
pub fn has(list: &[Value], v: &Value) -> bool {
    list.iter().any(|x| same(x, v))
}

pub fn has_str(list: &[Value], s: &str) -> bool {
    list.iter().any(|x| is_str(x, s))
}

/// A Lua string of a text.
pub fn lstr(sx: &Sx, s: &str) -> R<Value> {
    Ok(Value::String(sx.lua()?.create_string(s)?))
}

/// `tostring(v)` for the values the world holds (texts and numbers)
pub fn tostr(v: &Value) -> String {
    match v {
        Value::String(s) => s.to_string_lossy().to_string(),
        Value::Number(n) => crate::world::lua_tostring(*n),
        Value::Integer(i) => i.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::Nil => "nil".to_string(),
        other => format!("{}: {:p}", other.type_name(), other.to_pointer()),
    }
}

// ---------------------------------------------------------------------------------------------
// numbers: a comparison trigger and its `trigger:<name>` value from one function

/// value(sc, r) -> the number, or None when the trigger's GetTriggerValue fails (the comparison
/// is then false, the value 0)
pub type NumFn = fn(&Sx, &This, &Rt) -> R<Option<f64>>;

pub fn num_trigger(sx: &Sx, e: &Stmt, ctx: &Ctx, kinds: &[&str], f: NumFn) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.among(kinds) {
        return Ok(false);
    }
    sx.sync()?;
    match f(sx, &t, &r)? {
        Some(v) => Ok(e.op.compare(v, value(sx, e, ctx)?)),
        None => Ok(false),
    }
}

pub fn num_value(sx: &Sx, ctx: &Ctx, kinds: &[&str], f: NumFn) -> R<Option<f64>> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(Some(0.0)) };
    if !t.among(kinds) {
        return Ok(Some(0.0));
    }
    sx.sync()?;
    Ok(Some(f(sx, &t, &r)?.unwrap_or(0.0)))
}

/// `numeric!(b, "name", &["country"], f)`: the trigger and the trigger value.
macro_rules! numeric {
    ($b:expr, $name:literal, $kinds:expr, $f:expr) => {
        $b.trigger($name, |sx, e, ctx| $crate::script::handlers::runtime::base::num_trigger(sx, e, ctx, $kinds, $f));
        $b.value($name, |sx, ctx, _| $crate::script::handlers::runtime::base::num_value(sx, ctx, $kinds, $f));
    };
}
pub(crate) use numeric;

// ---------------------------------------------------------------------------------------------
// the common shapes

/// A field read for the scope.
pub type GetFn = fn(&Sx, &This, &Rt) -> R<Value>;
/// A condition on the scope.
pub type TestFn = fn(&Sx, &This, &Rt) -> R<bool>;

/// A trigger on some scope kinds comparing a field read by `get` with the argument text.
pub fn field_equals(sx: &Sx, e: &Stmt, ctx: &Ctx, kinds: &[&str], get: GetFn) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    if !t.among(kinds) {
        return Ok(false);
    }
    sx.sync()?;
    Ok(is_str(&get(sx, &t, &r)?, v))
}

/// A yes/no trigger: `test` is the condition; on another scope `= no` holds when `other_no`,
/// else the trigger is false.
pub fn yes_no_trigger(sx: &Sx, e: &Stmt, ctx: &Ctx, kinds: &[&str], test: TestFn, other_no: bool) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.among(kinds) {
        return Ok(other_no && !yes(e));
    }
    sx.sync()?;
    Ok(test(sx, &t, &r)? == yes(e))
}

macro_rules! equals_field {
    ($b:expr, $name:literal, $kinds:expr, $get:expr) => {
        $b.trigger($name, |sx, e, ctx| $crate::script::handlers::runtime::base::field_equals(sx, e, ctx, $kinds, $get));
    };
}
pub(crate) use equals_field;

macro_rules! yes_no {
    ($b:expr, $name:literal, $kinds:expr, $test:expr) => {
        $b.trigger($name, |sx, e, ctx| $crate::script::handlers::runtime::base::yes_no_trigger(sx, e, ctx, $kinds, $test, false));
    };
    ($b:expr, $name:literal, $kinds:expr, $test:expr, other = no) => {
        $b.trigger($name, |sx, e, ctx| $crate::script::handlers::runtime::base::yes_no_trigger(sx, e, ctx, $kinds, $test, true));
    };
}
pub(crate) use yes_no;

// ---------------------------------------------------------------------------------------------
// definitions and the world

/// `r.defs()`: the definitions by directory and key.
pub struct Defs(pub Table);

pub fn defs(r: &Rt) -> R<Defs> {
    match r.v("defs", ())? {
        Value::Table(t) => Ok(Defs(t)),
        other => err(format!("r.defs() is a {}", other.type_name())),
    }
}

impl Defs {
    /// defs.get(dir, key)
    pub fn get(&self, dir: &str, key: impl mlua::IntoLua) -> R<Value> {
        self.0.get::<Function>("get")?.call((dir, key))
    }
    /// defs.field(block, key)
    pub fn field(&self, block: &Value, key: &str) -> R<Value> {
        self.0.get::<Function>("field")?.call((block.clone(), key))
    }
}

/// `t[key]` of a table (nil for anything else that is not indexable is an error, as in Lua)
pub fn index(v: &Value, key: impl mlua::IntoLua) -> R<Value> {
    match v {
        Value::Table(t) => t.get(key),
        other => err(format!("attempt to index a {} value", other.type_name())),
    }
}

/// engine.world.list(v)
pub fn world_list(sx: &Sx, v: Value) -> R<Vec<Value>> {
    items(&call(sx, "engine.world", "list", v)?)
}

/// engine.world.fields(obj, key): every value of a repeated field
pub fn world_fields(sx: &Sx, obj: Value, key: &str) -> R<Vec<Value>> {
    items(&call(sx, "engine.world", "fields", (obj, key))?)
}

/// `type(v) == "table"`: a Lua table, or a store handle (a cdata `type` calls a table:
/// engine/store/engine_world.lua)
pub fn is_table(v: &Value) -> bool {
    matches!(v, Value::Table(_) | Value::Other(_))
}

/// A definition block's statements: `(key text, the statement's value table)` of each with an
/// operator and a key.
pub fn statements(block: &Value) -> R<Vec<(String, Value)>> {
    let mut out = Vec::new();
    if !is_table(block) {
        return Ok(out);
    }
    for x in items(block)? {
        let Value::Table(x) = x else { continue };
        if !truthy(&x.get("op")?) {
            continue;
        }
        let Value::Table(key) = x.get("key")? else { continue };
        out.push((tostr(&key.get("text")?), x.get("value")?));
    }
    Ok(out)
}

/// The bare values of a list `{ a b c }`.
pub fn bare(block: &Value) -> R<Vec<String>> {
    let mut out = Vec::new();
    if !is_table(block) {
        return Ok(out);
    }
    for x in items(block)? {
        if let Value::Table(x) = x {
            let t: Value = x.get("text")?;
            if truthy(&t) {
                out.push(tostr(&t));
            }
        }
    }
    Ok(out)
}

//! The script engine's core in Rust (the part `script.core`; DESIGN.md): the trigger, value and
//! effect walker of `simscript/eval.lua`, installed into `simscript.eval` where the compiler
//! (`simscript/compile.lua`) installs. The handlers stay in Lua (TRIG, EFF, LINKS, LISTS) and are
//! called from the walker; the ones ported (`builtin.rs`, `handlers/`) run in Rust.

pub mod builtin;
pub mod core;
pub mod ctx;
pub mod effect;
pub mod eval;
pub mod handlers;
pub mod resolve;
pub mod scope;
pub mod tree;
pub mod value;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, Value};

use crate::port::Registry;
use crate::script::core::{Skip, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::{Builder, Handler, Reg, When};
use crate::script::tree::Lh;

/// Where a Lua state's store is, for the handlers that read the world (set in the state's app
/// data by `port::install` and by a worker).
pub enum StoreAt {
    /// the main state's: made by the Lua side after the state
    Main(crate::store::Handle),
    Worker(Arc<crate::store::Store>),
}

pub fn store_of(lua: &Lua) -> R<Arc<crate::store::Store>> {
    let store = match lua.app_data_ref::<StoreAt>().as_deref() {
        Some(StoreAt::Main(h)) => h.borrow().store.clone(),
        Some(StoreAt::Worker(s)) => Some(s.clone()),
        None => None,
    };
    match store {
        Some(s) => Ok(s),
        None => crate::script::core::err("a Rust handler ran without the store (STELLAR_WORLD=store)"),
    }
}

/// The [`Sx`] the entries use: one per `simscript.eval`, which script.core's install replaces
/// with its own (every area's shim then runs with it).
type Holder = Rc<RefCell<Rc<Sx>>>;

/// The holder of the eval the areas installed into, in the state's app data.
struct Areas {
    eval: usize,
    holder: Holder,
}

fn holder_of(lua: &Lua, m: &Table) -> Option<Holder> {
    let a = lua.app_data_ref::<Areas>()?;
    (a.eval == m.to_pointer() as usize).then(|| a.holder.clone())
}

/// The Lua wrappers: a Rust entry returns (true, results...) or (false, message), and the wrapper
/// raises the message as the Lua would have (a plain string, no position added).
const WRAP: &str = r#"
local error = error
local function one(f)
    return function(a, b, c, d, e, g)
        local ok, x = f(a, b, c, d, e, g)
        if ok then return x end
        error(x, 0)
    end
end
local function two(f)
    return function(a, b, c, d, e, g)
        local ok, x, y = f(a, b, c, d, e, g)
        if ok then return x, y end
        error(x, 0)
    end
end
local function none(f)
    return function(a, b, c, d, e, g)
        local ok, x = f(a, b, c, d, e, g)
        if not ok then error(x, 0) end
    end
end
return one, two, none
"#;

/// The text of an error, as the Lua would raise it.
fn message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::RuntimeError(s) => s.clone(),
        mlua::Error::CallbackError { cause, .. } => message(cause),
        mlua::Error::WithContext { cause, .. } => message(cause),
        other => other.to_string(),
    }
}

fn opt_table(v: &Value) -> Option<Table> {
    match v {
        Value::Table(t) => Some(t.clone()),
        _ => None,
    }
}

fn arg(args: &MultiValue, i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

fn ctx_arg(args: &MultiValue, i: usize) -> R<Ctx> {
    match arg(args, i) {
        Value::Table(t) => Ok(Ctx::from_lua(t)),
        other => crate::script::core::err(format!("attempt to index local 'ctx' (a {} value)", other.type_name())),
    }
}

/// A link's or list's ctx: the Lua calls them without one (`LINKS.planet(cur)`,
/// `LISTS.owned_pop_group(sc)`), so no ctx is an empty one.
fn ctx_opt(sx: &Sx, args: &MultiValue, i: usize) -> R<Ctx> {
    match arg(args, i) {
        Value::Nil => Ok(Ctx::from_lua(sx.lua()?.create_table()?)),
        _ => ctx_arg(args, i),
    }
}

/// An entry: `f(sx, args)` with the counts flushed on the way out, its result as (true, ...) or
/// (false, message).
fn entry(lua: &Lua, holder: &Holder, f: impl Fn(&Sx, &MultiValue) -> R<MultiValue> + 'static) -> R<Function> {
    let holder = holder.clone();
    lua.create_function(move |_, args: MultiValue| {
        let sx = holder.borrow().clone();
        sx.counts.entries.set(sx.counts.entries.get() + 1);
        sx.depth.set(sx.depth.get() + 1);
        let r = f(&sx, &args);
        sx.depth.set(sx.depth.get() - 1);
        let mut fl = sx.flush_counts();
        if fl.is_ok() && sx.depth.get() == 0 {
            fl = sx.trim();
        }
        match r.and_then(|v| fl.map(|_| v)) {
            Ok(mut v) => {
                v.push_front(Value::Boolean(true));
                Ok(v)
            }
            Err(e) => {
                let mut v = MultiValue::new();
                v.push_back(Value::Boolean(false));
                v.push_back(Value::String(sx.lua()?.create_string(message(&e))?));
                Ok(v)
            }
        }
    })
}

fn mv(lua: &Lua, vals: impl mlua::IntoLuaMulti) -> R<MultiValue> {
    vals.into_lua_multi(lua)
}

fn wrappers(lua: &Lua) -> R<(Function, Function, Function)> {
    lua.load(WRAP).set_name("=script.core wrap").call(())
}

fn statement(sx: &Sx, a: &MultiValue, what: &str) -> R<Rc<crate::script::tree::Stmt>> {
    sx.stmt(&opt_table(&arg(a, 0)).ok_or_else(|| mlua::Error::RuntimeError(format!("{what} without its statement")))?)
}

/// Puts a handler's shim into its registry.
fn put(lua: &Lua, holder: &Holder, one: &Function, none: &Function, table: &Table, reg: &Reg) -> R<()> {
    let shim: Function = match reg.h {
        Handler::Trigger(h) => one.call(entry(lua, holder, move |sx, a| {
            let e = statement(sx, a, "a trigger")?;
            let r = h(sx, &e, &ctx_arg(a, 1)?)?;
            mv(&sx.lua()?, r)
        })?)?,
        Handler::Effect(h) => none.call(entry(lua, holder, move |sx, a| {
            let e = statement(sx, a, "an effect")?;
            h(sx, &e, &ctx_arg(a, 1)?)?;
            Ok(MultiValue::new())
        })?)?,
        Handler::Link(h) => one.call(entry(lua, holder, move |sx, a| {
            let sc = sx.scope_of(&arg(a, 0))?;
            let r = h(sx, sc.as_ref(), &ctx_opt(sx, a, 1)?)?;
            Ok(MultiValue::from_vec(vec![sx.scope_value(&r)]))
        })?)?,
        Handler::List(h) => one.call(entry(lua, holder, move |sx, a| {
            let sc = sx.scope_of(&arg(a, 0))?;
            let r = h(sx, sc.as_ref(), &ctx_opt(sx, a, 1)?)?;
            let lua = sx.lua()?;
            let t = lua.create_table_with_capacity(r.len(), 0)?;
            for (k, s) in r.iter().enumerate() {
                t.raw_set(k + 1, sx.scope_value(&Some(s.clone())))?;
            }
            Ok(MultiValue::from_vec(vec![Value::Table(t)]))
        })?)?,
        Handler::TriggerValue(h) => one.call(entry(lua, holder, move |sx, a| {
            let r = h(sx, &ctx_arg(a, 0)?)?;
            Ok(MultiValue::from_vec(vec![Value::Number(r)]))
        })?)?,
        Handler::Value(h) => one.call(entry(lua, holder, move |sx, a| {
            let r = h(sx, &ctx_arg(a, 0)?, opt_table(&arg(a, 1)).as_ref())?;
            Ok(MultiValue::from_vec(vec![r.map(Value::Number).unwrap_or(Value::Nil)]))
        })?)?,
    };
    holder.borrow().shims.borrow_mut().insert(shim.to_pointer() as usize, reg.h);
    table.raw_set(reg.name, shim)
}

fn registry_of(sx: &Sx, h: Handler) -> R<Table> {
    Ok(match h {
        Handler::Trigger(_) => sx.trig.clone(),
        Handler::Effect(_) => sx.eff.clone(),
        Handler::Link(_) => sx.links.clone(),
        Handler::List(_) => sx.lists.clone(),
        Handler::Value(_) => sx.m.raw_get("TVAL")?,
        Handler::TriggerValue(_) => sx.m.raw_get("TRIGGER_VALUES")?,
    })
}

/// An area's handlers installed into `eval`, as its Lua module did when `simscript.handlers`
/// loaded it.
fn area(lua: &Lua, m: Table, register: fn(&mut Builder)) -> R<()> {
    let holder = match holder_of(lua, &m) {
        Some(h) => h,
        None => {
            let sx = Rc::new(Sx::new(lua, m.clone(), handlers::all())?);
            let holder: Holder = Rc::new(RefCell::new(sx));
            lua.set_app_data(Areas { eval: m.to_pointer() as usize, holder: holder.clone() });
            holder
        }
    };
    let (one, _, none) = wrappers(lua)?;
    let mut b = Builder::default();
    register(&mut b);
    for reg in &b.regs {
        let sx = holder.borrow().clone();
        let table = registry_of(&sx, reg.h)?;
        let cur: Value = table.raw_get(reg.name)?;
        let there = crate::script::core::truthy(&cur);
        if (reg.when == When::Over && !there) || (reg.when == When::Absent && there) {
            continue;
        }
        if let Value::Function(f) = cur {
            sx.prevs.borrow_mut().insert((reg.h.table(), reg.name), f);
        }
        put(lua, &holder, &one, &none, &table, reg)?;
    }
    for setup in &b.setups {
        let sx = holder.borrow().clone();
        setup(&sx)?;
    }
    Ok(())
}

/// `package.preload["simscript.handlers.<area>"]` for the areas whose Lua is gone. Not in the
/// table world (`STELLAR_WORLD=table`), which runs without them: they read the store.
pub fn preload(lua: &Lua) -> R<()> {
    if std::env::var("STELLAR_WORLD").as_deref() == Ok("table") {
        return Ok(());
    }
    let package: Table = lua.globals().get("package")?;
    let preload: Table = package.get("preload")?;
    for &(name, register) in handlers::AREAS {
        // (require calls the loader; what it returns is the module: `return function(eval)`)
        let loader = lua.create_function(move |lua, _: MultiValue| {
            lua.create_function(move |lua, m: Table| area(lua, m, register))
        })?;
        preload.set(format!("simscript.handlers.{name}"), loader)?;
    }
    Ok(())
}

fn install(lua: &Lua, m: Table) -> R<()> {
    let sx = Rc::new(Sx::new(lua, m.clone(), handlers::all())?);
    sx.core_on.set(true);
    let holder: Holder = match holder_of(lua, &m) {
        // the areas' shims run with this Sx from here on, and the walker knows them
        Some(h) => {
            let old = h.borrow().clone();
            sx.shims.borrow_mut().extend(old.shims.borrow().iter().map(|(k, v)| (*k, *v)));
            sx.prevs.borrow_mut().extend(old.prevs.borrow().iter().map(|(k, v)| (*k, v.clone())));
            *h.borrow_mut() = sx.clone();
            h
        }
        None => Rc::new(RefCell::new(sx.clone())),
    };
    let (one, two, none) = wrappers(lua)?;
    let i = sx.i.clone();

    // the handlers' shims, where the registry holds what they replace
    let own: Table = i.raw_get("own")?;
    let rust_mod: Value = lua.globals().get::<Function>("require")?.call("engine.rust").unwrap_or(Value::Nil);
    let selected: Option<Function> = match &rust_mod {
        Value::Table(t) => t.get("selected").ok(),
        _ => None,
    };
    let regs = sx.handlers.regs.clone();
    for reg in regs.iter() {
        let table = registry_of(&sx, reg.h)?;
        let cur: Value = table.raw_get(reg.name)?;
        if reg.core {
            let own_t: Table = own.raw_get(reg.h.table())?;
            let mine: Value = own_t.raw_get(reg.name)?;
            if cur.is_nil() || !crate::script::core::lua_eq(&cur, &mine) {
                continue;
            }
        } else {
            let part = format!("{}:{}", reg.h.part_prefix(), reg.name);
            let on = match &selected {
                Some(f) => crate::script::core::truthy(&f.call::<Value>(part)?),
                None => false,
            };
            if !on {
                continue;
            }
        }
        put(lua, &holder, &one, &none, &table, reg)?;
    }

    // the entries
    let trigger_tree = sx.fn_trigger_tree.clone();
    let trigger = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let b = arg(a, 0);
        let Some(bt) = opt_table(&b) else {
            return trigger_tree.call(a.clone());
        };
        let blk = sx.block(&bt)?;
        let ctx = ctx_arg(a, 1)?;
        let skip_t = opt_table(&arg(a, 2));
        let skip = match &skip_t {
            Some(t) => Skip::Lua(t),
            None => Skip::None,
        };
        mv(&sx.lua()?, sx.trigger(&blk, &ctx, skip)?)
    })?)?;
    let trigger1 = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let Some(et) = opt_table(&arg(a, 0)) else { return crate::script::core::err("attempt to index local 'e' (a nil value)") };
        let e = sx.stmt(&et)?;
        mv(&sx.lua()?, sx.trigger1(&e, &ctx_arg(a, 1)?)?)
    })?)?;
    let effect_tree = sx.fn_effect_tree.clone();
    let effect = none.call::<Function>(entry(lua, &holder, move |sx, a| {
        let Some(bt) = opt_table(&arg(a, 0)) else {
            return effect_tree.call(a.clone());
        };
        let blk = sx.block(&bt)?;
        let ctx = ctx_arg(a, 1)?;
        let skip_t = opt_table(&arg(a, 2));
        let skip = match &skip_t {
            Some(t) => Skip::Lua(t),
            None => Skip::None,
        };
        sx.effect(&blk, &ctx, skip)?;
        Ok(MultiValue::new())
    })?)?;
    let effect1 = none.call::<Function>(entry(lua, &holder, move |sx, a| {
        let Some(et) = opt_table(&arg(a, 0)) else { return crate::script::core::err("attempt to index local 'e' (a nil value)") };
        let e = sx.stmt(&et)?;
        sx.effect1(&e, &ctx_arg(a, 1)?)?;
        Ok(MultiValue::new())
    })?)?;
    let value = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let v = arg(a, 0);
        let Some(vt) = opt_table(&v) else {
            if v.is_nil() {
                return mv(&sx.lua()?, 0.0);
            }
            return crate::script::core::err(format!("attempt to index local 'v' (a {} value)", v.type_name()));
        };
        let ctx = ctx_arg(a, 1)?;
        if let Value::String(t) = vt.raw_get::<Value>(&sx.k.text)? {
            let e = Lh::T(opt_table(&arg(a, 2)).unwrap_or(vt.clone()));
            return mv(&sx.lua()?, sx.value_text(&t.to_string_lossy(), &ctx, Some(&e))?);
        }
        let blk = sx.block(&vt)?;
        mv(&sx.lua()?, sx.apply_ops(&blk, &ctx, 0.0, false)?)
    })?)?;
    let value_block = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let Some(bt) = opt_table(&arg(a, 0)) else { return crate::script::core::err("attempt to index local 'b' (a nil value)") };
        let blk = sx.block(&bt)?;
        mv(&sx.lua()?, sx.apply_ops(&blk, &ctx_arg(a, 1)?, 0.0, false)?)
    })?)?;
    let value_text = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let t = match arg(a, 0) {
            Value::String(s) => s.to_string_lossy().to_string(),
            other => return crate::script::core::err(format!("bad argument to value_text ({})", other.type_name())),
        };
        let e = opt_table(&arg(a, 2)).map(Lh::T);
        mv(&sx.lua()?, sx.value_text(&t, &ctx_arg(a, 1)?, e.as_ref())?)
    })?)?;
    let apply_ops_tree = sx.fn_apply_ops_tree.clone();
    let apply_ops = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let Some(bt) = opt_table(&arg(a, 0)) else {
            return apply_ops_tree.call(a.clone());
        };
        let blk = sx.block(&bt)?;
        let acc = crate::script::core::num(&arg(a, 2))?;
        let only = crate::script::core::truthy(&arg(a, 3));
        mv(&sx.lua()?, sx.apply_ops(&blk, &ctx_arg(a, 1)?, acc, only)?)
    })?)?;
    let resolve = two.call::<Function>(entry(lua, &holder, move |sx, a| {
        let t = match arg(a, 0) {
            Value::String(s) => s.to_string_lossy().to_string(),
            other => return crate::script::core::err(format!("attempt to index local 'text' (a {} value)", other.type_name())),
        };
        let e = opt_table(&arg(a, 2)).map(Lh::T);
        let (found, sc) = sx.resolve(&t, &ctx_arg(a, 1)?, e.as_ref())?;
        Ok(MultiValue::from_vec(vec![Value::Boolean(found), sx.scope_value(&sc)]))
    })?)?;
    let script_value = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let t = match arg(a, 0) {
            Value::String(s) => s.to_string_lossy().to_string(),
            other => return crate::script::core::err(format!("bad argument to script_value ({})", other.type_name())),
        };
        let e = opt_table(&arg(a, 2)).map(Lh::T);
        mv(&sx.lua()?, sx.script_value(&t, &ctx_arg(a, 1)?, e.as_ref())?)
    })?)?;
    let weight = one.call::<Function>(entry(lua, &holder, move |sx, a| {
        let Some(bt) = opt_table(&arg(a, 0)) else { return crate::script::core::err("attempt to index local 'b' (a nil value)") };
        let blk = sx.block(&bt)?;
        let base = match arg(a, 2) {
            Value::Nil | Value::Boolean(false) => None,
            v => Some(crate::script::core::num(&v)?),
        };
        mv(&sx.lua()?, sx.weight(&blk, &ctx_arg(a, 1)?, base)?)
    })?)?;
    sx.mine.borrow_mut().script_value = script_value.to_pointer() as usize;

    let set: Function = i.raw_get("set")?;
    set.call::<()>(("trigger", trigger.clone()))?;
    set.call::<()>(("apply_ops", apply_ops))?;
    set.call::<()>(("value_text", value_text.clone()))?;
    set.call::<()>(("effect", effect.clone()))?;
    m.raw_set("trigger", trigger)?;
    m.raw_set("trigger1", trigger1)?;
    m.raw_set("value", value)?;
    m.raw_set("value_block", value_block)?;
    m.raw_set("value_text", value_text)?;
    m.raw_set("resolve", resolve)?;
    m.raw_set("script_value", script_value)?;
    m.raw_set("weight", weight)?;
    m.raw_set("effect", effect)?;
    m.raw_set("effect1", effect1)?;

    // eval.compiler: flush (engine.reload) and the report line (simscript/host.lua)
    let compiler = lua.create_table()?;
    let s2 = sx.clone();
    compiler.raw_set(
        "flush",
        lua.create_function(move |_, ()| {
            if s2.depth.get() == 0 {
                s2.flush_caches()?;
            } else {
                *s2.cache.borrow_mut() = crate::script::core::Cache::default();
            }
            Ok(())
        })?,
    )?;
    let s3 = sx.clone();
    compiler.raw_set(
        "report",
        lua.create_function(move |_, ()| {
            let c = &s3.counts;
            let cache = s3.cache.borrow();
            Ok(format!(
                "script core (Rust): {} entries, {} Rust handler calls, {} Lua handler calls, {} ctx tables made, {} blocks lowered ({} cached, {} statements), {} shims",
                c.entries.get(),
                c.rust_handlers.get(),
                c.lua_handlers.get(),
                c.twins.get(),
                c.lowered.get(),
                cache.blocks.len(),
                cache.stmts.len(),
                s3.shims.borrow().len()
            ))
        })?,
    )?;
    m.raw_set("compiler", compiler)?;
    Ok(())
}

pub fn register(r: &mut Registry) {
    r.raw_function("script.core", "the script engine's walker (simscript/eval.lua's trigger, value, effect) in Rust", |lua, args| {
        let m = match args.front() {
            Some(Value::Table(t)) => t.clone(),
            _ => return crate::script::core::err("script.core: eval's module table expected"),
        };
        install(lua, m)?;
        Ok(MultiValue::new())
    });
}

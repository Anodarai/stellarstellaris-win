//! The script engine's core: what the walker (`eval.rs`, `value.rs`, `effect.rs`, `resolve.rs`)
//! shares: the Lua tables it reads at call time, the scopes, the contexts, the lowered blocks, and
//! the functions installed into `simscript.eval` (DESIGN.md section 2).

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Lua, String as LStr, Table, Value, WeakLua};

use crate::script::ctx::{Ctx, Shape, F, NFIELDS};
use crate::script::handlers::{Handler, Handlers};
use crate::script::scope::{Scope, Scopes};
use crate::script::tree::{self, Block, Keys, Lh, Pins, Stmt};
use crate::script::value::Vt;
use crate::world::World;

pub type R<T> = mlua::Result<T>;

pub fn err<T>(msg: impl Into<String>) -> R<T> {
    Err(mlua::Error::RuntimeError(msg.into()))
}

/// Lua's truth: anything but nil and false.
pub fn truthy(v: &Value) -> bool {
    !matches!(v, Value::Nil | Value::Boolean(false))
}

/// A Lua number as arithmetic takes it (a number, or a text that reads as one), else an error as
/// the Lua's arithmetic would raise.
pub fn num(v: &Value) -> R<f64> {
    match v {
        Value::Number(n) => Ok(*n),
        Value::Integer(i) => Ok(*i as f64),
        Value::String(s) => match crate::world::lua_tonumber(&s.as_bytes()) {
            Some(n) => Ok(n),
            None => err("attempt to perform arithmetic on a string value"),
        },
        other => err(format!("attempt to perform arithmetic on a {} value", other.type_name())),
    }
}

/// `tonumber(v)`
pub fn tonumber(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => Some(*n),
        Value::Integer(i) => Some(*i as f64),
        Value::String(s) => crate::world::lua_tonumber(&s.as_bytes()),
        _ => None,
    }
}

/// Keys a walk leaves to its caller (parameters, not triggers or effects).
#[derive(Clone, Copy)]
pub enum Skip<'a> {
    None,
    Static(&'static [&'static str]),
    Lua(&'a Table),
}

pub const ITER_PARAMS: &[&str] = &[
    "limit", "count", "list", "order_by", "position", "max", "min", "check_range_bounds", "weight", "text", "fail_text", "weights", "inverse",
];
pub const LIMIT_ONLY: &[&str] = &["limit"];
pub const TOOLTIP_PARAMS: &[&str] = &["text", "fail_text", "success_text"];
pub const AMOUNT: &[&str] = &["amount"];
pub const VALUE_OPS: &[&str] = &["add", "subtract", "factor", "multiply", "mult", "divide", "modulo", "base", "value", "weight", "min", "max", "set"];

/// The caches emptied by `eval.compiler.flush()` (engine.reload: a script file changed).
#[derive(Default)]
pub struct Cache {
    /// blocks by their table's address (the table kept by the block)
    pub blocks: HashMap<usize, Rc<Block>>,
    /// statements of the cached blocks, by their table's address
    pub stmts: HashMap<usize, Rc<Stmt>>,
    /// value texts and scope chains met outside a statement (from the Lua)
    pub texts: HashMap<String, Rc<Vt>>,
    pub chains: HashMap<String, Rc<crate::script::resolve::Chain>>,
    /// a scripted variable's text by (file, name)
    pub vars: HashMap<(String, String), Option<Rc<str>>>,
    /// script values by spec: (definition's address, its instance)
    pub script_values: HashMap<String, (usize, Option<Rc<Block>>, Option<String>)>,
}

/// The functions installed into `simscript.eval` (their Lua wrappers' addresses, to tell them
/// from a module's replacement).
#[derive(Default)]
pub struct Mine {
    pub script_value: usize,
}

pub struct Counts {
    pub entries: Cell<u64>,
    pub lua_handlers: Cell<u64>,
    pub rust_handlers: Cell<u64>,
    pub twins: Cell<u64>,
    pub lowered: Cell<u64>,
}

pub struct Sx {
    pub weak: WeakLua,
    pub m: Table,
    pub i: Table,
    pub trig: Table,
    pub eff: Table,
    pub links: Table,
    pub lists: Table,
    pub amounts: Table,
    pub e: Table,
    pub db: Table,
    pub state: Table,
    pub stats: Table,
    pub event_effect: Table,
    pub created_kind: Table,
    pub fn_miss: Function,
    pub fn_scripted_call: Function,
    pub fn_push: Function,
    pub fn_same: Function,
    pub fn_unmodelled: Function,
    pub fn_count_script: Function,
    pub fn_trigger_tree: Function,
    pub fn_apply_ops_tree: Function,
    pub fn_effect_tree: Function,
    pub names: Vec<LStr>,
    pub k: Keys,
    pub s: Strs,
    pub scopes: RefCell<Scopes>,
    pub cache: RefCell<Cache>,
    pub handlers: Handlers,
    /// the shims put into the Lua registries, by their address: the handler each runs
    pub shims: RefCell<HashMap<usize, Handler>>,
    pub mine: RefCell<Mine>,
    /// statements evaluated / effect statements run, not yet added to `stats` (Lua's)
    pub evals: Cell<u64>,
    pub runs: Cell<u64>,
    pub counts: Counts,
    /// the tables the lowered blocks stand for (tree::Pins)
    pub pins: RefCell<Pins>,
    /// calls into the core under way (the pins are made anew only outside every call)
    pub depth: Cell<u32>,
    /// `{ value = { text = "yes" } }` (a scripted trigger's count form asks its instance with yes)
    pub yes_stmt: Table,
    /// E's functions' names as Lua strings
    pub e_names: RefCell<HashMap<&'static str, LStr>>,
    /// script.core is installed: the handlers' `eval_*` calls stay in Rust
    pub core_on: Cell<bool>,
    /// what a handler replaced in a registry, by (registry, keyword)
    pub prevs: RefCell<HashMap<(&'static str, &'static str), Function>>,
    /// [`Sx::world`]'s, made at its first use
    world: OnceCell<Rc<World>>,
    /// [`Sx::module`]'s
    modules: RefCell<HashMap<&'static str, Table>>,
    /// [`Sx::lua_fn`]'s
    chunks: RefCell<HashMap<&'static str, Function>>,
}

/// Lua strings read often.
pub struct Strs {
    pub kind: LStr,
    pub id: LStr,
    pub file: LStr,
    pub trigger_evals: LStr,
    pub effect_runs: LStr,
    pub flushes: LStr,
    pub script_value: LStr,
    pub script_values: LStr,
    pub scripted_triggers: LStr,
    pub scripted_effects: LStr,
    pub doc_effects: LStr,
    pub global_targets: LStr,
    pub globalvars: LStr,
    pub filevars: LStr,
    pub instance: LStr,
    pub store: LStr,
    pub pow: LStr,
    pub value_op: LStr,
    pub tval: LStr,
    pub trigger_values: LStr,
    pub property: LStr,
    pub today: LStr,
    pub rand: LStr,
    pub scope_iter: LStr,
    pub fire_event_effect: LStr,
    pub list: LStr,
    pub weight: LStr,
    pub yes: LStr,
    pub no: LStr,
}

const FIELD_NAMES: [&str; NFIELDS] = [
    "this", "root", "from", "fromfrom", "prev", "prevprev", "prevprevprev", "prevprevprevprev", "targets", "lists", "created", "file", "up", "same", "broke",
];

const MK_CTX: &str = r#"
local function push(ctx, sc)
    return {
        this = sc, root = ctx.root, from = ctx.from, fromfrom = ctx.fromfrom, prev = ctx.this,
        prevprev = ctx.prev, prevprevprev = ctx.prevprev, prevprevprevprev = ctx.prevprevprev,
        targets = ctx.targets, lists = ctx.lists, created = ctx.created, file = ctx.file,
        up = ctx,
    }
end
local function same(ctx, file)
    local c = push(ctx, ctx.this)
    c.prev, c.prevprev, c.file = ctx.prev, ctx.prevprev, file
    c.prevprevprev, c.prevprevprevprev = ctx.prevprevprev, ctx.prevprevprevprev
    c.same = ctx
    return c
end
return push, same
"#;

impl Sx {
    pub fn lua(&self) -> R<Lua> {
        self.weak.try_upgrade().ok_or_else(|| mlua::Error::RuntimeError("the Lua state is gone".into()))
    }

    pub fn new(lua: &Lua, m: Table, handlers: Handlers) -> R<Sx> {
        let i: Table = m.raw_get("_internal")?;
        let s = |t: &str| lua.create_string(t);
        let (fn_push, fn_same): (Function, Function) = lua.load(MK_CTX).set_name("=script.core ctx").call(())?;
        let names = FIELD_NAMES.iter().map(|n| lua.create_string(n)).collect::<R<Vec<_>>>()?;
        let yes_stmt = lua.create_table()?;
        let yv = lua.create_table()?;
        yv.raw_set("text", "yes")?;
        yes_stmt.raw_set("value", yv)?;
        let none: Table = i.raw_get("NONE")?;
        let scopes = Scopes::new(lua, none, i.raw_get("S")?, i.raw_get("scopes")?)?;
        let db: Table = i.raw_get("db")?;
        Ok(Sx {
            weak: lua.weak(),
            trig: i.raw_get("TRIG")?,
            eff: m.raw_get("EFF")?,
            links: i.raw_get("LINKS")?,
            lists: i.raw_get("LISTS")?,
            amounts: i.raw_get("AMOUNTS")?,
            e: i.raw_get("E")?,
            state: i.raw_get("state")?,
            stats: i.raw_get("stats")?,
            event_effect: i.raw_get("EVENT_EFFECT")?,
            created_kind: i.raw_get("CREATED_KIND")?,
            fn_miss: i.raw_get("miss")?,
            fn_scripted_call: i.raw_get("scripted_call")?,
            fn_push,
            fn_same,
            fn_unmodelled: i.raw_get("unmodelled")?,
            fn_count_script: i.raw_get("count_script")?,
            fn_trigger_tree: i.raw_get("trigger_tree")?,
            fn_apply_ops_tree: i.raw_get("apply_ops_tree")?,
            fn_effect_tree: i.raw_get("effect_tree")?,
            names,
            k: Keys { op: s("op")?, key: s("key")?, value: s("value")?, text: s("text")? },
            s: Strs {
                kind: s("kind")?,
                id: s("id")?,
                file: s("file")?,
                trigger_evals: s("trigger_evals")?,
                effect_runs: s("effect_runs")?,
                flushes: s("flushes")?,
                script_value: s("script_value")?,
                script_values: s("script_values")?,
                scripted_triggers: s("scripted_triggers")?,
                scripted_effects: s("scripted_effects")?,
                doc_effects: s("doc_effects")?,
                global_targets: s("global_targets")?,
                globalvars: s("globalvars")?,
                filevars: s("filevars")?,
                instance: s("instance")?,
                store: s("store")?,
                pow: s("pow")?,
                value_op: s("VALUE_OP")?,
                tval: s("TVAL")?,
                trigger_values: s("TRIGGER_VALUES")?,
                property: s("property")?,
                today: s("today")?,
                rand: s("rand")?,
                scope_iter: s("scope_iter")?,
                fire_event_effect: s("fire_event_effect")?,
                list: s("list")?,
                weight: s("weight")?,
                yes: s("yes")?,
                no: s("no")?,
            },
            db,
            m,
            i,
            scopes: RefCell::new(scopes),
            cache: RefCell::new(Cache::default()),
            handlers,
            shims: RefCell::new(HashMap::new()),
            mine: RefCell::new(Mine::default()),
            evals: Cell::new(0),
            runs: Cell::new(0),
            counts: Counts { entries: Cell::new(0), lua_handlers: Cell::new(0), rust_handlers: Cell::new(0), twins: Cell::new(0), lowered: Cell::new(0) },
            yes_stmt,
            pins: RefCell::new(Pins::new(lua)?),
            depth: Cell::new(0),
            e_names: RefCell::new(HashMap::new()),
            core_on: Cell::new(false),
            prevs: RefCell::new(HashMap::new()),
            world: OnceCell::new(),
            modules: RefCell::new(HashMap::new()),
            chunks: RefCell::new(HashMap::new()),
        })
    }

    // -----------------------------------------------------------------------------------------
    // for the handler areas

    /// The world in the store (read it here; write through its writers).
    pub fn world(&self) -> R<Rc<World>> {
        if let Some(w) = self.world.get() {
            return Ok(w.clone());
        }
        let lua = self.lua()?;
        let w = Rc::new(World::new(crate::script::store_of(&lua)?, Some(lua.weak()))?);
        let _ = self.world.set(w.clone());
        Ok(w)
    }

    /// What an area's handler replaced in a registry ("TRIG", "EFF", "LINKS", "LISTS", "TVAL").
    pub fn prev(&self, table: &'static str, name: &'static str) -> Option<Function> {
        self.prevs.borrow().get(&(table, name)).cloned()
    }

    /// require(name), kept
    pub fn module(&self, name: &'static str) -> R<Table> {
        if let Some(t) = self.modules.borrow().get(name) {
            return Ok(t.clone());
        }
        let require: Function = self.lua()?.globals().get("require")?;
        let t: Table = require.call(name)?;
        self.modules.borrow_mut().insert(name, t.clone());
        Ok(t)
    }

    /// The function a chunk of Lua returns, given `simscript.eval` (for the few things a handler
    /// still needs Lua for), kept under `key`.
    pub fn lua_fn(&self, key: &'static str, chunk: &str) -> R<Function> {
        if let Some(f) = self.chunks.borrow().get(key) {
            return Ok(f.clone());
        }
        let f: Function = self.lua()?.load(chunk).set_name(format!("={key}")).call(self.m.clone())?;
        self.chunks.borrow_mut().insert(key, f.clone());
        Ok(f)
    }

    /// require(module)[name](args)
    pub fn mcall<T: mlua::FromLuaMulti>(&self, module: &'static str, name: &str, args: impl mlua::IntoLuaMulti) -> R<T> {
        let f: Function = self.module(module)?.get(name)?;
        f.call(args)
    }

    fn skip_table(&self, skip: &[&str]) -> R<Value> {
        if skip.is_empty() {
            return Ok(Value::Nil);
        }
        let t = self.lua()?.create_table()?;
        for k in skip {
            t.raw_set(*k, true)?;
        }
        Ok(Value::Table(t))
    }

    /// eval.trigger(block, ctx, skip) as a handler calls it: the walker here when script.core is
    /// installed, else whatever eval.trigger is
    pub fn eval_trigger(&self, b: &Block, ctx: &Ctx, skip: &'static [&'static str]) -> R<bool> {
        if self.core_on.get() {
            return self.trigger(b, ctx, if skip.is_empty() { Skip::None } else { Skip::Static(skip) });
        }
        let f: Function = self.m.raw_get("trigger")?;
        let r: Value = f.call((self.lh(&b.lua)?, self.twin(ctx)?, self.skip_table(skip)?))?;
        Ok(truthy(&r))
    }

    /// eval.effect(block, ctx, skip), the same way
    pub fn eval_effect(&self, b: &Block, ctx: &Ctx, skip: &'static [&'static str]) -> R<()> {
        if self.core_on.get() {
            return self.effect(b, ctx, if skip.is_empty() { Skip::None } else { Skip::Static(skip) });
        }
        let f: Function = self.m.raw_get("effect")?;
        f.call((self.lh(&b.lua)?, self.twin(ctx)?, self.skip_table(skip)?))
    }

    /// eval.value(e.value, ctx, e), the same way
    pub fn eval_value(&self, e: &Stmt, ctx: &Ctx) -> R<f64> {
        if self.core_on.get() {
            return self.value(&e.value, ctx, Some(&e.lua));
        }
        let f: Function = self.m.raw_get("value")?;
        let t = self.lh(&e.lua)?;
        let v: Value = t.raw_get("value")?;
        num(&f.call::<Value>((v, self.twin(ctx)?, t))?)
    }

    /// eval.resolve(text, ctx, e), the same way
    pub fn eval_resolve(&self, text: &str, ctx: &Ctx, e: &Stmt) -> R<(bool, Option<Scope>)> {
        if self.core_on.get() {
            return self.resolve(text, ctx, Some(&e.lua));
        }
        let f: Function = self.m.raw_get("resolve")?;
        let (found, sc): (Value, Value) = f.call((text, self.twin(ctx)?, self.lh(&e.lua)?))?;
        Ok((truthy(&found), self.scope_of(&sc)?))
    }

    // -----------------------------------------------------------------------------------------
    // scopes

    pub fn scope_value(&self, sc: &Option<Scope>) -> Value {
        match sc {
            None => Value::Nil,
            Some(s) => Value::Table(self.scopes.borrow().table(s)),
        }
    }

    pub fn scope_of(&self, v: &Value) -> R<Option<Scope>> {
        self.scopes.borrow_mut().of_value(v)
    }

    pub fn kind_is(&self, sc: &Scope, kind: &str) -> bool {
        self.scopes.borrow().kind_is(sc, kind)
    }

    /// eval.S(kind, id)
    pub fn sc(&self, kind: &str, id: &Value) -> R<Scope> {
        self.scopes.borrow_mut().s(kind, id)
    }

    /// (kind, id) of a scope, as Lua values (for E's functions)
    pub fn kind_id(&self, sc: &Scope) -> R<(Value, Value)> {
        let d = self.scopes.borrow().get(sc);
        let lua = self.lua()?;
        let k = if d.has_kind { Value::String(lua.create_string(d.kind.as_bytes())?) } else { Value::Nil };
        Ok((k, d.id.to_value(&lua)?))
    }

    pub fn id_of(&self, sc: &Scope) -> R<Value> {
        let d = self.scopes.borrow().get(sc);
        d.id.to_value(&self.lua()?)
    }

    // -----------------------------------------------------------------------------------------
    // contexts

    /// A field of a ctx, as the Lua value it holds.
    pub fn field(&self, ctx: &Ctx, f: F) -> R<Value> {
        if let Some(t) = ctx.twin() {
            return t.raw_get(&self.names[f as usize]);
        }
        match &ctx.0.shape {
            Shape::Lua => unreachable!("a Lua ctx has its table"),
            Shape::Push { parent, this } => match f {
                F::This => Ok(self.scope_value(this)),
                F::Prev => self.field(parent, F::This),
                F::PrevPrev => self.field(parent, F::Prev),
                F::Prev3 => self.field(parent, F::PrevPrev),
                F::Prev4 => self.field(parent, F::Prev3),
                F::Up => Ok(Value::Table(self.twin(parent)?)),
                F::Same | F::Broke => Ok(Value::Nil),
                _ => self.field(parent, f),
            },
            Shape::Same { parent, file } => match f {
                F::File => Ok(file.clone()),
                F::Up | F::Same => Ok(Value::Table(self.twin(parent)?)),
                F::Broke => Ok(Value::Nil),
                _ => self.field(parent, f),
            },
        }
    }

    /// A scope field of a ctx (`this`, `root`, `prev`, ...).
    pub fn sfield(&self, ctx: &Ctx, f: F) -> R<Option<Scope>> {
        if let Some(t) = ctx.twin() {
            let v: Value = t.raw_get(&self.names[f as usize])?;
            return self.scope_of(&v);
        }
        match &ctx.0.shape {
            Shape::Lua => unreachable!("a Lua ctx has its table"),
            Shape::Push { parent, this } => match f {
                F::This => Ok(this.clone()),
                F::Prev => self.sfield(parent, F::This),
                F::PrevPrev => self.sfield(parent, F::Prev),
                F::Prev3 => self.sfield(parent, F::PrevPrev),
                F::Prev4 => self.sfield(parent, F::Prev3),
                _ => self.sfield(parent, f),
            },
            Shape::Same { parent, .. } => self.sfield(parent, f),
        }
    }

    pub fn this(&self, ctx: &Ctx) -> R<Option<Scope>> {
        self.sfield(ctx, F::This)
    }

    /// `ctx.this`, which the Lua indexes (`ctx.this.kind`): an error when there is none
    pub fn this_some(&self, ctx: &Ctx) -> R<Scope> {
        match self.this(ctx)? {
            Some(s) => Ok(s),
            None => err("attempt to index field 'this' (a nil value)"),
        }
    }

    /// The ctx's Lua table, made if it has none yet.
    pub fn twin(&self, ctx: &Ctx) -> R<Table> {
        if let Some(t) = ctx.twin() {
            return Ok(t.clone());
        }
        // (eval.push / eval.with_file on the parent's table: the fields as the Lua copies them)
        let t: Table = match &ctx.0.shape {
            Shape::Lua => unreachable!("a Lua ctx has its table"),
            Shape::Push { parent, this } => {
                let pt = self.twin(parent)?;
                self.fn_push.call((pt, self.scope_value(this)))?
            }
            Shape::Same { parent, file } => {
                let pt = self.twin(parent)?;
                self.fn_same.call((pt, file.clone()))?
            }
        };
        if ctx.0.broke.get() {
            t.raw_set(&self.names[F::Broke as usize], true)?;
        }
        self.counts.twins.set(self.counts.twins.get() + 1);
        let _ = ctx.0.twin.set(t.clone());
        Ok(t)
    }

    pub fn ctx_value(&self, ctx: &Ctx) -> R<Value> {
        Ok(Value::Table(self.twin(ctx)?))
    }

    /// eval.push(ctx, sc)
    pub fn push(&self, ctx: &Ctx, sc: Option<Scope>) -> Ctx {
        Ctx::push(ctx, sc)
    }

    /// eval.with_file(ctx, file): ctx itself when it is in that file
    pub fn with_file(&self, ctx: &Ctx, file: &Value) -> R<Ctx> {
        let cur = self.field(ctx, F::File)?;
        if lua_eq(&cur, file) {
            return Ok(ctx.clone());
        }
        Ok(Ctx::same(ctx, file.clone()))
    }

    /// `break`: scope_of(ctx).broke (the ctx at the end of the `same` chain)
    pub fn broke(&self, ctx: &Ctx) -> R<bool> {
        let mut c = ctx.clone();
        loop {
            if let Some(t) = c.twin() {
                let mut t = t.clone();
                loop {
                    let s: Value = t.raw_get(&self.names[F::Same as usize])?;
                    match s {
                        Value::Table(u) => t = u,
                        _ => break,
                    }
                }
                let b: Value = t.raw_get(&self.names[F::Broke as usize])?;
                return Ok(matches!(b, Value::Boolean(true)));
            }
            let next = match &c.0.shape {
                Shape::Same { parent, .. } => parent.clone(),
                _ => return Ok(c.0.broke.get()),
            };
            c = next;
        }
    }

    pub fn set_broke(&self, ctx: &Ctx) -> R<()> {
        let mut c = ctx.clone();
        loop {
            if let Some(t) = c.twin() {
                let mut t = t.clone();
                loop {
                    let s: Value = t.raw_get(&self.names[F::Same as usize])?;
                    match s {
                        Value::Table(u) => t = u,
                        _ => break,
                    }
                }
                return t.raw_set(&self.names[F::Broke as usize], true);
            }
            let next = match &c.0.shape {
                Shape::Same { parent, .. } => parent.clone(),
                _ => {
                    c.0.broke.set(true);
                    return Ok(());
                }
            };
            c = next;
        }
    }

    // -----------------------------------------------------------------------------------------
    // blocks

    /// The lowered block of a Lua block (cached: its table is pinned, so its address stays its own).
    pub fn block(&self, t: &Table) -> R<Rc<Block>> {
        let p = t.to_pointer() as usize;
        if let Some(b) = self.cache.borrow().blocks.get(&p) {
            return Ok(b.clone());
        }
        let lua = self.lua()?;
        self.counts.lowered.set(self.counts.lowered.get() + 1);
        let mut made = Vec::new();
        let b = {
            let pins = self.pins.borrow();
            tree::lower(&lua, &self.k, &pins, t, &mut |b| made.push(b.clone()))?
        };
        let mut c = self.cache.borrow_mut();
        for x in made {
            c.blocks.insert(x.ptr, x.clone());
            for s in &x.stmts {
                c.stmts.insert(s.ptr, s.clone());
            }
        }
        Ok(b)
    }

    /// A block value from the Lua (a table), or None for anything the Rust walker does not walk
    /// (a store handle: the Lua walker takes it).
    pub fn block_arg(&self, v: &Value) -> R<Option<Rc<Block>>> {
        match v {
            Value::Table(t) => Ok(Some(self.block(t)?)),
            _ => Ok(None),
        }
    }

    /// The lowered statement of a Lua statement (a handler called from the Lua).
    pub fn stmt(&self, t: &Table) -> R<Rc<Stmt>> {
        if let Some(s) = self.cache.borrow().stmts.get(&(t.to_pointer() as usize)) {
            return Ok(s.clone());
        }
        let lua = self.lua()?;
        let one = lua.create_table()?;
        one.raw_set(1, t.clone())?;
        let b = {
            let pins = self.pins.borrow();
            tree::lower(&lua, &self.k, &pins, &one, &mut |_| {})?
        };
        match b.stmts.first() {
            Some(s) => {
                self.cache.borrow_mut().stmts.insert(s.ptr, s.clone());
                Ok(s.clone())
            }
            None => err("a handler called with something that is not a statement"),
        }
    }

    /// A pinned or held table.
    pub fn lh(&self, h: &Lh) -> R<Table> {
        match h {
            Lh::T(t) => Ok(t.clone()),
            Lh::Pin(i) => self.pins.borrow().get(*i),
        }
    }

    pub fn lh_value(&self, h: Option<&Lh>) -> R<Value> {
        match h {
            Some(h) => Ok(Value::Table(self.lh(h)?)),
            None => Ok(Value::Nil),
        }
    }

    /// Emptied caches and new pins (engine.reload; the pins once large), when no call is under way.
    pub fn flush_caches(&self) -> R<()> {
        *self.cache.borrow_mut() = Cache::default();
        *self.pins.borrow_mut() = Pins::new(&self.lua()?)?;
        Ok(())
    }

    /// At the end of an outermost call: the caches emptied when the pins have grown large.
    pub fn trim(&self) -> R<()> {
        if self.pins.borrow().n.get() > 1_500_000 {
            self.flush_caches()?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // the Lua that remains

    /// eval.lua's miss(kind, key, ctx, e)
    pub fn miss(&self, kind: &str, key: &str, ctx: &Ctx, e: Option<&Lh>) -> R<()> {
        let c = self.twin(ctx)?;
        let ev = self.lh_value(e)?;
        self.fn_miss.call::<()>((kind, key, c, ev))
    }

    pub fn e_name(&self, name: &'static str) -> R<LStr> {
        if let Some(s) = self.e_names.borrow().get(name) {
            return Ok(s.clone());
        }
        let s = self.lua()?.create_string(name)?;
        self.e_names.borrow_mut().insert(name, s.clone());
        Ok(s)
    }

    /// E[name], nil when E has none
    pub fn e_fn(&self, name: &'static str) -> R<Option<Function>> {
        match self.e.raw_get::<Value>(self.e_name(name)?)? {
            Value::Function(f) => Ok(Some(f)),
            Value::Nil | Value::Boolean(false) => Ok(None),
            other => err(format!("E.{name} is a {}", other.type_name())),
        }
    }

    /// E[name](args): an error as the Lua's when E has none
    pub fn e_call(&self, name: &'static str, args: impl mlua::IntoLuaMulti) -> R<Value> {
        match self.e_fn(name)? {
            Some(f) => f.call(args),
            None => err(format!("attempt to call field '{name}' (a nil value)")),
        }
    }


    /// sync(): pending engine effects applied before a read
    pub fn sync(&self) -> R<()> {
        let n: Value = self.e_call("pending", ())?;
        if num(&n)? > 0.0 {
            self.e_call("flush", ())?;
            let f: f64 = num(&self.stats.raw_get::<Value>(&self.s.flushes)?)?;
            self.stats.raw_set(&self.s.flushes, f + 1.0)?;
        }
        Ok(())
    }

    /// M[name] (what the walker reads at call time)
    pub fn m_get(&self, name: &LStr) -> R<Value> {
        self.m.raw_get(name)
    }

    /// db[name]
    pub fn db_get(&self, name: &LStr) -> R<Value> {
        self.db.raw_get(name)
    }

    /// db.<table>[key] (scripted_triggers, scripted_effects, script_values, doc_effects)
    pub fn db_def(&self, table: &LStr, key: impl mlua::IntoLua) -> R<Value> {
        match self.db.raw_get::<Value>(table)? {
            Value::Table(t) => t.raw_get(key),
            _ => Ok(Value::Nil),
        }
    }

    /// The counts added to eval.stats (once per call into the core).
    pub fn flush_counts(&self) -> R<()> {
        let n = self.evals.replace(0);
        if n > 0 {
            let v = num(&self.stats.raw_get::<Value>(&self.s.trigger_evals)?)?;
            self.stats.raw_set(&self.s.trigger_evals, v + n as f64)?;
        }
        let n = self.runs.replace(0);
        if n > 0 {
            let v = num(&self.stats.raw_get::<Value>(&self.s.effect_runs)?)?;
            self.stats.raw_set(&self.s.effect_runs, v + n as f64)?;
        }
        Ok(())
    }

    pub fn skips(&self, skip: Skip, e: &Stmt) -> R<bool> {
        Ok(match skip {
            Skip::None => false,
            Skip::Static(l) => l.contains(&&*e.lk),
            Skip::Lua(t) => truthy(&t.raw_get::<Value>(&*e.lk)?),
        })
    }
}

/// Lua's `==` on two values of a ctx (a file: strings, or nil)
pub fn lua_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::String(x), Value::String(y)) => x.as_bytes() == y.as_bytes(),
        (Value::Number(x), Value::Number(y)) => x == y,
        (Value::Boolean(x), Value::Boolean(y)) => x == y,
        (Value::Table(x), Value::Table(y)) => x.to_pointer() == y.to_pointer(),
        (Value::Function(x), Value::Function(y)) => x.to_pointer() == y.to_pointer(),
        _ => false,
    }
}

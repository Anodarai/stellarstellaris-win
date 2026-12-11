//! The switch between the Lua and the Rust implementation of a part of the engine
//! (docs/rust_port.md section 5).
//!
//! A *part* is anything the Lua calls through one seam: an engine phase (`engine.systems`'s
//! `phase:<kind>.<name>`), an engine function the Lua calls (`systems.count_down`), a script
//! handler. Rust registers its implementation of a part here by name; the Lua side
//! (`sim/lua/engine/rust.lua`) asks for it with `rust.part(name, lua_version)` and gets the Rust one
//! when `STELLAR_RUST` selects it (unset: all but the slower opt-in parts in `rust.lua`; `all`; `none`; or a comma list of names, a name
//! ending in `*` a prefix), else the Lua one. A part whose Lua is deleted is always Rust.
//!
//! Two kinds of parts:
//!
//! - a **function** ([`Registry::function`]): called with Lua values, returns Lua values. For what
//!   is quick (a lookup, a leaf computation);
//! - a **stepped** part ([`Registry::stepped`]): its start makes a [`Steps`], a state machine the
//!   Lua side runs until it says it is done. Each step runs until the work is done or the slice's
//!   deadline passes ([`Cx::check`], [`Cx::tick`]); then the Lua side yields the phase's coroutine
//!   (`slice.pause`) and calls the next step when the platform resumes it in a later frame. This is
//!   how a Rust phase is split and preempted like the Lua ones (sim/src/port/slice.rs): the VM's
//!   hooks cannot stop Rust code, so Rust stops itself at its checks, and its progress is the
//!   state machine's own fields (a cursor into the objects).
//!
//! A part's code gets a [`Cx`]: the world ([`crate::world::World`]), the Lua state (to call the
//! Lua that remains: [`Cx::lua_fn`]), the date, the game's random number generator ([`Cx::rand`]:
//! the same generator and position the Lua draws from), and the checks.

pub mod slice;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Lua, MultiValue, Table, Value as LuaValue};

use crate::date::Date;
use crate::rng::NoiseRandom;
use crate::world::World;

/// A part's context: what its code may use.
pub struct Cx<'a> {
    pub world: &'a World,
    pub lua: &'a Lua,
    rng: &'a RefCell<NoiseRandom>,
    date: Date,
    /// whether a step may stop at its deadline (the Lua side can yield: a phase in pieces)
    may_pause: bool,
    ticks: u32,
    env: &'a Env,
}

impl<'a> Cx<'a> {
    /// The date (the platform's: `RUST.date()`).
    pub fn date(&self) -> Date {
        self.date
    }

    /// One draw of the game's synchronized generator (`RUST.rand()`): an error in a parallel phase,
    /// where the game draws nothing.
    pub fn rand(&self) -> mlua::Result<i32> {
        let mut r = self.rng.borrow_mut();
        if r.is_forbidden() {
            return Err(mlua::Error::RuntimeError("random draw in a parallel phase".into()));
        }
        Ok(r.next_int())
    }

    /// `n` draws whose values nothing reads (`RUST.skip(n)`).
    pub fn skip(&self, n: u32) -> mlua::Result<()> {
        let mut r = self.rng.borrow_mut();
        if r.is_forbidden() {
            return Err(mlua::Error::RuntimeError("random draw in a parallel phase".into()));
        }
        r.position = r.position.wrapping_add(n);
        Ok(())
    }

    /// `slice.check`: between two objects; true when the step must stop here (past the slice's
    /// deadline, in a phase run in pieces). The step keeps where it was and returns Ok(false).
    pub fn check(&mut self) -> bool {
        self.may_pause && slice::past_deadline()
    }

    /// `slice.tick`: a check every 32 calls, for loops over many small objects.
    pub fn tick(&mut self) -> bool {
        self.ticks += 1;
        if self.ticks < 32 {
            return false;
        }
        self.ticks = 0;
        self.check()
    }

    /// A function of a Lua module (`require(module)[name]`), cached: the Lua that remains, called
    /// from Rust.
    pub fn lua_fn(&self, module: &str, name: &str) -> mlua::Result<mlua::Function> {
        let key = format!("{module}.{name}");
        if let Some(f) = self.env.lua_fns.borrow().get(&key) {
            return Ok(f.clone());
        }
        let require: mlua::Function = self.lua.globals().get("require")?;
        let m: Table = require.call(module)?;
        let f: mlua::Function = m.get(name)?;
        self.env.lua_fns.borrow_mut().insert(key, f.clone());
        Ok(f)
    }
}

/// A stepped part's state: `step` runs until done (Ok(true)) or until a check says stop
/// (Ok(false), the state kept for the next step).
pub trait Steps {
    fn step(&mut self, cx: &mut Cx) -> mlua::Result<bool>;
}

type Call = Rc<dyn Fn(&mut Cx, MultiValue) -> mlua::Result<MultiValue>>;
type Start = Rc<dyn Fn(&mut Cx, MultiValue) -> mlua::Result<Box<dyn Steps>>>;
type RawCall = Rc<dyn Fn(&Lua, MultiValue) -> mlua::Result<MultiValue>>;

enum Kind {
    Function(Call),
    Stepped(Start),
    /// called with the Lua state alone (no world: a part installed while the modules load, before
    /// the store is made)
    Raw(RawCall),
}

struct Part {
    name: &'static str,
    doc: &'static str,
    kind: Kind,
}

/// The Rust parts, by name.
#[derive(Default)]
pub struct Registry {
    parts: Vec<Part>,
}

impl Registry {
    /// A function part.
    pub fn function(&mut self, name: &'static str, doc: &'static str, f: impl Fn(&mut Cx, MultiValue) -> mlua::Result<MultiValue> + 'static) {
        self.parts.push(Part { name, doc, kind: Kind::Function(Rc::new(f)) });
    }

    /// A function part that needs no world (it may run before the store is made).
    pub fn raw_function(&mut self, name: &'static str, doc: &'static str, f: impl Fn(&Lua, MultiValue) -> mlua::Result<MultiValue> + 'static) {
        self.parts.push(Part { name, doc, kind: Kind::Raw(Rc::new(f)) });
    }

    /// A stepped part: `start` makes its state from the call's arguments.
    pub fn stepped(&mut self, name: &'static str, doc: &'static str, start: impl Fn(&mut Cx, MultiValue) -> mlua::Result<Box<dyn Steps>> + 'static) {
        self.parts.push(Part { name, doc, kind: Kind::Stepped(Rc::new(start)) });
    }

    /// The names and one-line descriptions of the parts.
    pub fn list(&self) -> Vec<(&'static str, &'static str)> {
        self.parts.iter().map(|p| (p.name, p.doc)).collect()
    }
}

/// What every part's call shares: the world (made on the first call, once the Lua side has made
/// the store), the generator, the date, the Lua functions looked up.
pub struct Env {
    shared: crate::store::Handle,
    world: RefCell<Option<Rc<World>>>,
    rng: Rc<RefCell<NoiseRandom>>,
    date: Rc<Cell<Date>>,
    lua_fns: RefCell<HashMap<String, mlua::Function>>,
    /// calls per part, for the report
    calls: RefCell<HashMap<&'static str, u64>>,
}

impl Env {
    fn world(&self, lua: &Lua) -> mlua::Result<Rc<World>> {
        if let Some(w) = self.world.borrow().as_ref() {
            return Ok(w.clone());
        }
        let store = self.shared.borrow().store.clone().ok_or_else(|| mlua::Error::RuntimeError("a Rust part ran before the store was made (STELLAR_WORLD=store)".into()))?;
        let w = Rc::new(World::new(store, Some(lua.weak()))?);
        *self.world.borrow_mut() = Some(w.clone());
        Ok(w)
    }

    /// The store world, or `None` before the store is made (the table world never makes one).
    pub(crate) fn world_opt(&self, lua: &Lua) -> mlua::Result<Option<Rc<World>>> {
        if self.world.borrow().is_none() && self.shared.borrow().store.is_none() {
            return Ok(None);
        }
        self.world(lua).map(Some)
    }

    fn run<R>(&self, lua: &Lua, may_pause: bool, f: impl FnOnce(&mut Cx) -> mlua::Result<R>) -> mlua::Result<R> {
        let world = self.world(lua)?;
        let mut cx = Cx { world: &world, lua, rng: &self.rng, date: self.date.get(), may_pause, ticks: 0, env: self };
        f(&mut cx)
    }
}

/// Every Rust part of the engine, registered (each ported module adds its own: one line here).
pub fn registry() -> Registry {
    let mut r = Registry::default();
    // the cost of a call through the switch itself (docs/rust_port.md section 5, "Cost of a call")
    r.function("port.noop", "nothing: the cost of a call from Lua into a Rust part", |_, _| Ok(MultiValue::new()));
    crate::engine::register(&mut r);
    crate::script::register(&mut r);
    r
}

/// The world of a Lua state's parts, for Rust that is not itself called as a part (the script
/// core's handlers: `Sx::world`).
pub fn world_of(lua: &Lua) -> mlua::Result<Rc<World>> {
    let env: Rc<Env> = match lua.app_data_ref::<Rc<Env>>() {
        Some(e) => e.clone(),
        None => return Err(mlua::Error::RuntimeError("no Rust parts installed in this Lua state".into())),
    };
    env.world(lua)
}

/// Installs the parts into a Lua state as `RUST.port[name] = { kind = "function" | "stepped", call
/// = f, doc = ... }`, and `RUST.port_report()`. A stepped part's `call(may_pause, ...)` returns
/// true when done, else a function `next(may_pause)` that runs the next step and returns whether
/// it finished (`engine.rust` drives it).
pub fn install(lua: &Lua, shared: crate::store::Handle, rng: Rc<RefCell<NoiseRandom>>, date: Rc<Cell<Date>>) -> mlua::Result<()> {
    lua.set_app_data(crate::script::StoreAt::Main(shared.clone()));
    let env = Rc::new(Env { shared, world: RefCell::new(None), rng, date, lua_fns: RefCell::new(HashMap::new()), calls: RefCell::new(HashMap::new()) });
    lua.set_app_data(env.clone());
    let rust: Table = lua.globals().get("RUST")?;
    let ports = lua.create_table()?;
    for part in registry().parts {
        let t = lua.create_table()?;
        t.set("doc", part.doc)?;
        let name = part.name;
        match part.kind {
            Kind::Function(f) => {
                t.set("kind", "function")?;
                let env = env.clone();
                t.set(
                    "call",
                    lua.create_function(move |lua, args: MultiValue| {
                        *env.calls.borrow_mut().entry(name).or_default() += 1;
                        env.run(lua, false, |cx| f(cx, args))
                    })?,
                )?;
            }
            Kind::Raw(f) => {
                t.set("kind", "function")?;
                let env = env.clone();
                t.set(
                    "call",
                    lua.create_function(move |lua, args: MultiValue| {
                        *env.calls.borrow_mut().entry(name).or_default() += 1;
                        f(lua, args)
                    })?,
                )?;
            }
            Kind::Stepped(start) => {
                t.set("kind", "stepped")?;
                let env = env.clone();
                t.set(
                    "call",
                    lua.create_function(move |lua, mut args: MultiValue| {
                        *env.calls.borrow_mut().entry(name).or_default() += 1;
                        let may_pause = matches!(args.pop_front(), Some(LuaValue::Boolean(true)));
                        let mut steps = env.run(lua, may_pause, |cx| start(cx, args))?;
                        if env.run(lua, may_pause, |cx| steps.step(cx))? {
                            return Ok(LuaValue::Boolean(true));
                        }
                        // not done: the rest, step by step
                        let env2 = env.clone();
                        let steps = RefCell::new(steps);
                        let next = lua.create_function(move |lua, may_pause: bool| {
                            let mut s = steps.try_borrow_mut().map_err(|_| mlua::Error::RuntimeError(format!("{name}: a step called inside itself")))?;
                            env2.run(lua, may_pause, |cx| s.step(cx))
                        })?;
                        Ok(LuaValue::Function(next))
                    })?,
                )?;
            }
        }
        ports.set(name, t)?;
    }
    rust.set("port", ports)?;
    // engine/script's modules (package.preload), on the same world
    let e = env.clone();
    crate::engine::script::install(lua, Rc::new(move |lua: &Lua| e.world_opt(lua)))?;
    let e = env.clone();
    rust.set(
        "port_calls",
        lua.create_function(move |lua, ()| {
            let t = lua.create_table()?;
            for (k, v) in e.calls.borrow().iter() {
                t.set(*k, *v)?;
            }
            Ok(t)
        })?,
    )?;
    Ok(())
}

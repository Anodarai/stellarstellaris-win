//! Contexts: `simscript/eval.lua`'s ctx (`this`, `root`, `from`, `fromfrom`, `prev` ...
//! `prevprevprevprev`, `targets`, `lists`, `created`, `file`, `up`, `same`).
//!
//! A ctx the Lua made (the engine's `new_ctx`, a Lua handler's `push`) is read from its table each
//! time a field is asked (the Lua may change a field between two reads, as engine modules do with
//! `ctx.root`). A ctx Rust makes (a scope entered, an iterator's item, a scripted trigger's file)
//! is a record that takes its fields from its parent the way `eval.push` and `eval.with_file` copy
//! them; its Lua table (its *twin*) is made only when a Lua handler needs it, and then kept: from
//! then on the twin is the ctx (what the Lua sets on it, `rng`, `broke`, stays).

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use mlua::{Table, Value};

use crate::script::scope::Scope;

pub enum Shape {
    /// made by the Lua: everything is read from the twin
    Lua,
    /// eval.push(parent, this)
    Push { parent: Ctx, this: Option<Scope> },
    /// eval.with_file(parent, file): the same scope in another file
    Same { parent: Ctx, file: Value },
}

pub struct CtxData {
    pub shape: Shape,
    pub twin: OnceCell<Table>,
    /// the break flag of a Rust ctx without a twin (`scope_of(ctx).broke`)
    pub broke: Cell<bool>,
}

#[derive(Clone)]
pub struct Ctx(pub Rc<CtxData>);

/// The fields of a ctx, by their place in [`super::core::Core`]'s field names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum F {
    This = 0,
    Root,
    From,
    FromFrom,
    Prev,
    PrevPrev,
    Prev3,
    Prev4,
    Targets,
    Lists,
    Created,
    File,
    Up,
    Same,
    Broke,
}

pub const NFIELDS: usize = 15;

impl Ctx {
    pub fn from_lua(t: Table) -> Ctx {
        let twin = OnceCell::new();
        let _ = twin.set(t);
        Ctx(Rc::new(CtxData { shape: Shape::Lua, twin, broke: Cell::new(false) }))
    }

    pub fn push(parent: &Ctx, this: Option<Scope>) -> Ctx {
        Ctx(Rc::new(CtxData { shape: Shape::Push { parent: parent.clone(), this }, twin: OnceCell::new(), broke: Cell::new(false) }))
    }

    pub fn same(parent: &Ctx, file: Value) -> Ctx {
        Ctx(Rc::new(CtxData { shape: Shape::Same { parent: parent.clone(), file }, twin: OnceCell::new(), broke: Cell::new(false) }))
    }

    pub fn twin(&self) -> Option<&Table> {
        self.0.twin.get()
    }
}

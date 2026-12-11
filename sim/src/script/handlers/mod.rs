//! The handlers ported to Rust: the core's own (`builtin.rs`, eval.lua's) and, later, the areas'
//! (one file per `simscript/handlers/<area>.lua`). A handler is installed into the Lua registry
//! (TRIG, EFF, LINKS, LISTS) as a shim: the Rust walker runs the handler itself when it finds the
//! shim there, and the Lua that calls the shim gets the same handler (DESIGN.md section 4).
//!
//! An area whose Lua is deleted is in [`AREAS`]: `require("simscript.handlers.<area>")` finds it
//! in `package.preload` (`script::preload`), so it is installed where its file was loaded, with
//! script.core or without it.

pub mod diplomacy;
pub mod events;
pub mod empire;
pub mod planet;
pub mod runtime;
pub mod starbase;

use std::rc::Rc;

use mlua::Table;

pub mod fleet;

use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

pub type TrigFn = fn(&Sx, &Stmt, &Ctx) -> R<bool>;
pub type EffFn = fn(&Sx, &Stmt, &Ctx) -> R<()>;
pub type LinkFn = fn(&Sx, Option<&Scope>, &Ctx) -> R<Option<Scope>>;
pub type ListFn = fn(&Sx, Option<&Scope>, &Ctx) -> R<Vec<Scope>>;
/// `eval.TVAL[name](ctx, e)`: the number the trigger compares, or nil (`e` may be no statement:
/// the handler reads `e.value` itself)
pub type ValueFn = fn(&Sx, &Ctx, Option<&Table>) -> R<Option<f64>>;
/// `eval.TRIGGER_VALUES[name](ctx)`: a numeric trigger's value without parameters
pub type CountFn = fn(&Sx, &Ctx) -> R<f64>;

#[derive(Clone, Copy)]
pub enum Handler {
    Trigger(TrigFn),
    Effect(EffFn),
    Link(LinkFn),
    List(ListFn),
    Value(ValueFn),
    TriggerValue(CountFn),
}

impl Handler {
    /// The Lua registry the handler goes into (eval.lua's `_internal` name).
    pub fn table(&self) -> &'static str {
        match self {
            Handler::Trigger(_) => "TRIG",
            Handler::Effect(_) => "EFF",
            Handler::Link(_) => "LINKS",
            Handler::List(_) => "LISTS",
            Handler::Value(_) => "TVAL",
            Handler::TriggerValue(_) => "TRIGGER_VALUES",
        }
    }

    /// The part's prefix in STELLAR_RUST (`trigger:has_ethic`).
    pub fn part_prefix(&self) -> &'static str {
        match self {
            Handler::Trigger(_) => "trigger",
            Handler::Effect(_) => "effect",
            Handler::Link(_) => "link",
            Handler::List(_) => "list",
            Handler::Value(_) => "value",
            Handler::TriggerValue(_) => "trigger_value",
        }
    }
}

pub struct Reg {
    pub name: &'static str,
    pub h: Handler,
    /// eval.lua's own (installed only while the registry still holds eval.lua's function: an area
    /// module may have replaced it)
    pub core: bool,
    pub when: When,
}

/// When an area's handler goes into its registry.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum When {
    /// always; what it replaces is `Sx::prevs`'
    Always,
    /// only over a handler already there
    Over,
    /// only where there is none
    Absent,
}

#[derive(Default, Clone)]
pub struct Handlers {
    pub regs: Rc<Vec<Reg>>,
}

#[derive(Default)]
pub struct Builder {
    pub regs: Vec<Reg>,
    /// run once after an area's handlers are installed
    pub setups: Vec<fn(&Sx) -> R<()>>,
}

impl Builder {
    pub fn setup(&mut self, f: fn(&Sx) -> R<()>) {
        self.setups.push(f);
    }
    fn add(&mut self, name: &'static str, h: Handler, core: bool, when: When) {
        self.regs.push(Reg { name, h, core, when });
    }
    pub fn trigger(&mut self, name: &'static str, f: TrigFn) {
        self.add(name, Handler::Trigger(f), false, When::Always);
    }
    pub fn effect(&mut self, name: &'static str, f: EffFn) {
        self.add(name, Handler::Effect(f), false, When::Always);
    }
    pub fn link(&mut self, name: &'static str, f: LinkFn) {
        self.add(name, Handler::Link(f), false, When::Always);
    }
    /// a link that wraps another (`Sx::prevs`), installed only over one
    pub fn link_over(&mut self, name: &'static str, f: LinkFn) {
        self.add(name, Handler::Link(f), false, When::Over);
    }
    pub fn list(&mut self, name: &'static str, f: ListFn) {
        self.add(name, Handler::List(f), false, When::Always);
    }
    pub fn value(&mut self, name: &'static str, f: ValueFn) {
        self.add(name, Handler::Value(f), false, When::Always);
    }
    /// a value some earlier module may already have
    pub fn value_absent(&mut self, name: &'static str, f: ValueFn) {
        self.add(name, Handler::Value(f), false, When::Absent);
    }
    pub fn trigger_value(&mut self, name: &'static str, f: CountFn) {
        self.add(name, Handler::TriggerValue(f), false, When::Always);
    }
    pub fn core_trigger(&mut self, name: &'static str, f: TrigFn) {
        self.add(name, Handler::Trigger(f), true, When::Always);
    }
    pub fn core_effect(&mut self, name: &'static str, f: EffFn) {
        self.add(name, Handler::Effect(f), true, When::Always);
    }
    pub fn core_link(&mut self, name: &'static str, f: LinkFn) {
        self.add(name, Handler::Link(f), true, When::Always);
    }
    pub fn core_list(&mut self, name: &'static str, f: ListFn) {
        self.add(name, Handler::List(f), true, When::Always);
    }
}

/// The areas whose Lua is gone, each under its name in `simscript/handlers/init.lua`'s list.
pub const AREAS: &[(&str, fn(&mut Builder))] = &[
    ("runtime", runtime::register),
    ("diplomacy", diplomacy::register),
    ("empire", empire::register),
    ("fleet_actions", fleet::register_actions),
    ("fleet", fleet::register),
    ("starbase", starbase::register),
    ("events", events::register),
];

/// What script.core itself installs (the areas in [`AREAS`] install themselves).
pub fn all() -> Handlers {
    let mut b = Builder::default();
    crate::script::builtin::register(&mut b);
    planet::register(&mut b);
    Handlers { regs: Rc::new(b.regs) }
}

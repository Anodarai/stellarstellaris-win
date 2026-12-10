//! The handlers ported to Rust: the core's own (`builtin.rs`, eval.lua's) and, later, the areas'
//! (one file per `simscript/handlers/<area>.lua`). A handler is installed into the Lua registry
//! (TRIG, EFF, LINKS, LISTS) as a shim: the Rust walker runs the handler itself when it finds the
//! shim there, and the Lua that calls the shim gets the same handler (DESIGN.md section 4).

pub mod planet;

use std::rc::Rc;

use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

pub type TrigFn = fn(&Sx, &Stmt, &Ctx) -> R<bool>;
pub type EffFn = fn(&Sx, &Stmt, &Ctx) -> R<()>;
pub type LinkFn = fn(&Sx, Option<&Scope>, &Ctx) -> R<Option<Scope>>;
pub type ListFn = fn(&Sx, Option<&Scope>, &Ctx) -> R<Vec<Scope>>;

#[derive(Clone, Copy)]
pub enum Handler {
    Trigger(TrigFn),
    Effect(EffFn),
    Link(LinkFn),
    List(ListFn),
}

impl Handler {
    /// The Lua registry the handler goes into (eval.lua's `_internal` name).
    pub fn table(&self) -> &'static str {
        match self {
            Handler::Trigger(_) => "TRIG",
            Handler::Effect(_) => "EFF",
            Handler::Link(_) => "LINKS",
            Handler::List(_) => "LISTS",
        }
    }

    /// The part's prefix in STELLAR_RUST (`trigger:has_ethic`).
    pub fn part_prefix(&self) -> &'static str {
        match self {
            Handler::Trigger(_) => "trigger",
            Handler::Effect(_) => "effect",
            Handler::Link(_) => "link",
            Handler::List(_) => "list",
        }
    }
}

pub struct Reg {
    pub name: &'static str,
    pub h: Handler,
    /// eval.lua's own (installed only while the registry still holds eval.lua's function: an area
    /// module may have replaced it)
    pub core: bool,
}

#[derive(Default, Clone)]
pub struct Handlers {
    pub regs: Rc<Vec<Reg>>,
}

#[derive(Default)]
pub struct Builder {
    pub regs: Vec<Reg>,
}

impl Builder {
    pub fn trigger(&mut self, name: &'static str, f: TrigFn) {
        self.regs.push(Reg { name, h: Handler::Trigger(f), core: false });
    }
    pub fn effect(&mut self, name: &'static str, f: EffFn) {
        self.regs.push(Reg { name, h: Handler::Effect(f), core: false });
    }
    pub fn link(&mut self, name: &'static str, f: LinkFn) {
        self.regs.push(Reg { name, h: Handler::Link(f), core: false });
    }
    pub fn list(&mut self, name: &'static str, f: ListFn) {
        self.regs.push(Reg { name, h: Handler::List(f), core: false });
    }
    pub fn core_trigger(&mut self, name: &'static str, f: TrigFn) {
        self.regs.push(Reg { name, h: Handler::Trigger(f), core: true });
    }
    pub fn core_effect(&mut self, name: &'static str, f: EffFn) {
        self.regs.push(Reg { name, h: Handler::Effect(f), core: true });
    }
    pub fn core_link(&mut self, name: &'static str, f: LinkFn) {
        self.regs.push(Reg { name, h: Handler::Link(f), core: true });
    }
    pub fn core_list(&mut self, name: &'static str, f: ListFn) {
        self.regs.push(Reg { name, h: Handler::List(f), core: true });
    }
}

/// Every handler ported: the core's, then the areas' (their sessions add one line each).
pub fn all() -> Handlers {
    let mut b = Builder::default();
    crate::script::builtin::register(&mut b);
    planet::register(&mut b);
    Handlers { regs: Rc::new(b.regs) }
}

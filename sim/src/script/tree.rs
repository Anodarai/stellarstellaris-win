//! Blocks of script lowered from their Lua tables (pdxscript's `{ [i] = statement }`, a statement
//! `{ key = token, op = "=", value = token | block, line = n }`), once per block: the keyword
//! lowercased, the operator, the value as text or block. Entries that are not statements (bare
//! values, `[[PARAM]]` conditions) are left out: every walker skips them (`if e.op and e.key`).
//!
//! The Lua tables are kept: a statement goes to a Lua handler as the table it was, and a block is
//! cached by its table's address, which must then never be reused (the cache holds the table).

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;

use mlua::{String as LStr, Table, Value};

/// A comparison operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Eq,
    EqEq,
    Gt,
    Lt,
    Ge,
    Le,
    Ne,
    Other,
}

impl Op {
    pub fn of(s: &str) -> Op {
        match s {
            "=" => Op::Eq,
            "==" => Op::EqEq,
            ">" => Op::Gt,
            "<" => Op::Lt,
            ">=" => Op::Ge,
            "<=" => Op::Le,
            "!=" => Op::Ne,
            _ => Op::Other,
        }
    }

    /// eval.compare(a, op, b)
    pub fn compare(self, a: f64, b: f64) -> bool {
        match self {
            Op::Eq | Op::EqEq => a == b,
            Op::Gt => a > b,
            Op::Lt => a < b,
            Op::Ge => a >= b,
            Op::Le => a <= b,
            Op::Ne => a != b,
            Op::Other => false,
        }
    }
}

/// A value text (`5`, `@var`, `value:x|A|1|`, `owner.my_var`): its text, and what it is, worked
/// out at its first use.
pub struct Text {
    pub s: Rc<str>,
    pub memo: OnceCell<Rc<crate::script::value::Vt>>,
}

pub enum Val {
    Text(Rc<Text>),
    Block(Rc<Block>),
}

impl Val {
    pub fn text(&self) -> Option<&str> {
        match self {
            Val::Text(t) => Some(&t.s),
            Val::Block(_) => None,
        }
    }

    pub fn block(&self) -> Option<&Rc<Block>> {
        match self {
            Val::Block(b) => Some(b),
            Val::Text(_) => None,
        }
    }
}

/// What a statement's evaluation worked out once (compile.lua's per-statement closures).
#[derive(Default)]
pub struct Memo {
    /// a scripted trigger's / effect's definition (its table's address) and its instance
    pub scripted: Option<(usize, Option<Rc<Block>>)>,
    /// the count form's single iterator of a scripted trigger (`pop_amount > 10`), by definition
    pub scripted_only: Option<(usize, Option<usize>, Option<Rc<Block>>)>,
}

pub struct Stmt {
    pub key: Rc<str>,
    /// the keyword lowercased
    pub lk: Rc<str>,
    pub op: Op,
    pub value: Val,
    /// the statement as the Lua has it (for the Lua handlers): its place in the pins
    pub lua: Lh,
    pub ptr: usize,
    pub memo: RefCell<Memo>,
}

/// A Lua table the walker holds: pinned (an index into the pin table: mlua has room for only
/// about 8,000 live handles, so lowered blocks hold none), or a handle for the length of a call
/// (a statement the Lua passed).
#[derive(Clone)]
pub enum Lh {
    Pin(u32),
    T(Table),
}

/// The pin table: a Lua array of every table a lowered block stands for (which also keeps them
/// alive, so an address in the block cache is never reused while the cache holds it). Made anew,
/// with the caches emptied, between two outermost calls once it is large.
pub struct Pins {
    pub t: Table,
    pub n: std::cell::Cell<u32>,
}

impl Pins {
    pub fn new(lua: &mlua::Lua) -> mlua::Result<Pins> {
        Ok(Pins { t: lua.create_table()?, n: std::cell::Cell::new(0) })
    }

    pub fn pin(&self, t: &Table) -> mlua::Result<u32> {
        let i = self.n.get() + 1;
        self.t.raw_set(i, t)?;
        self.n.set(i);
        Ok(i)
    }

    pub fn get(&self, i: u32) -> mlua::Result<Table> {
        self.t.raw_get(i)
    }
}

pub struct Block {
    pub stmts: Vec<Rc<Stmt>>,
    pub lua: Lh,
    pub ptr: usize,
    /// the index of its last `limit` statement (an `if`'s; a `modifier`'s)
    pub limit: Option<usize>,
}

impl Block {
    /// The value of its last `limit` statement.
    pub fn limit(&self) -> Option<&Val> {
        self.limit.map(|i| &self.stmts[i].value)
    }
}

/// The Lua strings the lowering reads with.
pub struct Keys {
    pub op: LStr,
    pub key: LStr,
    pub value: LStr,
    pub text: LStr,
}

/// Lowers a Lua block, its sub-blocks with it; `each` sees every block made (to index them).
pub fn lower(lua: &mlua::Lua, k: &Keys, pins: &Pins, t: &Table, each: &mut dyn FnMut(&Rc<Block>)) -> mlua::Result<Rc<Block>> {
    let n = t.raw_len();
    let mut stmts = Vec::with_capacity(n);
    let mut limit = None;
    for i in 1..=n {
        let e: Value = t.raw_get(i)?;
        let Value::Table(e) = e else { continue };
        let op: Value = e.raw_get(&k.op)?;
        let key: Value = e.raw_get(&k.key)?;
        let (Value::String(op_s), Value::Table(key)) = (op, key) else {
            // (`e.op and e.key`: an op that is not a string would not be a statement either)
            continue;
        };
        let key_lua: LStr = match key.raw_get::<Value>(&k.text)? {
            Value::String(s) => s,
            _ => continue,
        };
        let key_s: Rc<str> = Rc::from(key_lua.to_string_lossy().as_str());
        let lk: Rc<str> = Rc::from(key_s.to_ascii_lowercase().as_str());
        let value = match e.raw_get::<Value>(&k.value)? {
            Value::Table(v) => match v.raw_get::<Value>(&k.text)? {
                Value::String(s) => Val::Text(Rc::new(Text { s: Rc::from(s.to_string_lossy().as_str()), memo: OnceCell::new() })),
                Value::Nil => Val::Block(lower(lua, k, pins, &v, each)?),
                other => return Err(mlua::Error::RuntimeError(format!("a statement's value text is a {}", other.type_name()))),
            },
            other => return Err(mlua::Error::RuntimeError(format!("a statement's value is a {}", other.type_name()))),
        };
        let op = Op::of(&op_s.to_string_lossy());
        if &*lk == "limit" {
            limit = Some(stmts.len());
        }
        let ptr = e.to_pointer() as usize;
        let pin = pins.pin(&e)?;
        stmts.push(Rc::new(Stmt { key: key_s, lk, op, value, lua: Lh::Pin(pin), ptr, memo: RefCell::new(Memo::default()) }));
    }
    let b = Rc::new(Block { stmts, lua: Lh::Pin(pins.pin(t)?), ptr: t.to_pointer() as usize, limit });
    each(&b);
    Ok(b)
}

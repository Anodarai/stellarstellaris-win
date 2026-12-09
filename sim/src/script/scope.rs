//! Scopes: `simscript/eval.lua`'s `{kind, id, key}`, interned by `eval.S`, compared by identity.
//!
//! A [`Scope`] made by `eval.S` (or by Rust, which asks `eval.S` for it) is an index into the
//! arena: the same Lua table, the same index, for the life of the process (`eval.S` keeps every
//! table it made, so an address is never reused). A scope table the Lua made by hand (`{ kind =
//! "ship", id = n }` in an engine module's link) is a *foreign* scope: equal only to itself, as in
//! the Lua, and not kept in the arena once nothing holds it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Table, Value};

/// The id of a scope as the Lua has it: a number, a text, or nothing.
#[derive(Clone, Debug)]
pub enum Id {
    Num(f64),
    Text(Rc<str>),
    Nil,
}

impl Id {
    pub fn from_value(v: &Value) -> Id {
        match v {
            Value::Number(n) => Id::Num(*n),
            Value::Integer(i) => Id::Num(*i as f64),
            Value::String(s) => Id::Text(Rc::from(s.to_string_lossy().as_str())),
            _ => Id::Nil,
        }
    }

    pub fn to_value(&self, lua: &mlua::Lua) -> mlua::Result<Value> {
        Ok(match self {
            Id::Num(n) => Value::Number(*n),
            Id::Text(t) => Value::String(lua.create_string(t.as_bytes())?),
            Id::Nil => Value::Nil,
        })
    }

    /// The id as a number (a text that is one, as `tonumber` reads it).
    pub fn num(&self) -> Option<f64> {
        match self {
            Id::Num(n) => Some(*n),
            Id::Text(t) => crate::world::lua_tonumber(t.as_bytes()),
            Id::Nil => None,
        }
    }
}

/// One scope's record.
pub struct ScopeData {
    /// its kind ("" when the table has none)
    pub kind: Rc<str>,
    pub id: Id,
    /// whether the table has a kind (a string)
    pub has_kind: bool,
    /// the table's address
    pub ptr: usize,
    /// a foreign scope's table (an interned one's is in the arena's Lua table: mlua has room for
    /// only about 8,000 live handles)
    pub foreign: Option<Table>,
}

/// A scope: interned (an arena index) or foreign (a table the Lua made by hand).
#[derive(Clone)]
pub enum Scope {
    I(u32),
    F(Rc<ScopeData>),
}

impl PartialEq for Scope {
    fn eq(&self, other: &Scope) -> bool {
        match (self, other) {
            (Scope::I(a), Scope::I(b)) => a == b,
            (Scope::F(a), Scope::F(b)) => a.ptr == b.ptr,
            _ => false,
        }
    }
}

impl Scope {
    /// eval.NONE
    pub const NONE: Scope = Scope::I(0);

    pub fn is_none(&self) -> bool {
        matches!(self, Scope::I(0))
    }
}

/// The arena.
pub struct Scopes {
    data: Vec<Rc<ScopeData>>,
    by_ptr: HashMap<usize, u32>,
    /// (kind, id's bits) -> the scope eval.S gave for it (a shortcut: the table decides)
    by_num: HashMap<Rc<str>, HashMap<u64, u32>>,
    /// eval.S
    s: Function,
    /// eval.lua's `scopes` (what eval.S interned), to tell its tables from foreign ones
    interned: Table,
    /// the interned scopes' tables, by index + 1
    arena: Table,
}

impl Scopes {
    pub fn new(lua: &mlua::Lua, none: Table, s: Function, interned: Table) -> mlua::Result<Scopes> {
        let mut rec = Self::record(&none, false)?;
        rec.kind = Rc::from("none");
        let mut by_ptr = HashMap::new();
        by_ptr.insert(none.to_pointer() as usize, 0);
        let arena = lua.create_table()?;
        arena.raw_set(1, none)?;
        let data = vec![Rc::new(rec)];
        Ok(Scopes { data, by_ptr, by_num: HashMap::new(), s, interned, arena })
    }

    pub fn get(&self, sc: &Scope) -> Rc<ScopeData> {
        match sc {
            Scope::I(i) => self.data[*i as usize].clone(),
            Scope::F(d) => d.clone(),
        }
    }

    pub fn kind_is(&self, sc: &Scope, kind: &str) -> bool {
        match sc {
            Scope::I(i) => &*self.data[*i as usize].kind == kind,
            Scope::F(d) => &*d.kind == kind,
        }
    }

    pub fn table(&self, sc: &Scope) -> Table {
        match sc {
            Scope::I(i) => self.arena.raw_get(*i + 1).expect("the scope arena"),
            Scope::F(d) => d.foreign.clone().expect("a foreign scope's table"),
        }
    }

    fn record(t: &Table, foreign: bool) -> mlua::Result<ScopeData> {
        let kind_lua: Value = t.raw_get("kind")?;
        let id_lua: Value = t.raw_get("id")?;
        let (kind, has_kind): (Rc<str>, bool) = match &kind_lua {
            Value::String(s) => (Rc::from(s.to_string_lossy().as_str()), true),
            _ => (Rc::from(""), false),
        };
        Ok(ScopeData { kind, has_kind, id: Id::from_value(&id_lua), ptr: t.to_pointer() as usize, foreign: if foreign { Some(t.clone()) } else { None } })
    }

    /// The scope of a Lua scope table.
    pub fn of_table(&mut self, t: &Table) -> mlua::Result<Scope> {
        let p = t.to_pointer() as usize;
        if let Some(&i) = self.by_ptr.get(&p) {
            return Ok(Scope::I(i));
        }
        // one of eval.S's: its key maps to this very table
        let key: Value = t.raw_get("key")?;
        let mine = match &key {
            Value::String(_) => {
                let v: Value = self.interned.raw_get(key.clone())?;
                matches!(&v, Value::Table(u) if u.to_pointer() as usize == p)
            }
            _ => false,
        };
        if !mine {
            return Ok(Scope::F(Rc::new(Self::record(t, true)?)));
        }
        let rec = Self::record(t, false)?;
        let i = self.data.len() as u32;
        self.arena.raw_set(i + 1, t.clone())?;
        if let Id::Num(n) = rec.id {
            self.by_num.entry(rec.kind.clone()).or_default().insert(n.to_bits(), i);
        }
        self.data.push(Rc::new(rec));
        self.by_ptr.insert(p, i);
        Ok(Scope::I(i))
    }

    /// The scope of a Lua value: nil (no scope), a scope table, else an error as the Lua would
    /// meet one later.
    pub fn of_value(&mut self, v: &Value) -> mlua::Result<Option<Scope>> {
        match v {
            Value::Nil => Ok(None),
            Value::Table(t) => Ok(Some(self.of_table(t)?)),
            Value::Boolean(false) => Ok(None),
            other => Err(mlua::Error::RuntimeError(format!("a scope expected, got {}", other.type_name()))),
        }
    }

    /// eval.S(kind, id): the interned scope (NONE for kind "none" or no id).
    pub fn s(&mut self, kind: &str, id: &Value) -> mlua::Result<Scope> {
        if kind == "none" || id.is_nil() {
            return Ok(Scope::NONE);
        }
        if let Value::Number(n) = id {
            if let Some(&i) = self.by_num.get(kind).and_then(|m| m.get(&n.to_bits())) {
                return Ok(Scope::I(i));
            }
        }
        let t: Value = self.s.call((kind, id.clone()))?;
        match self.of_value(&t)? {
            Some(sc) => {
                if let (Value::Number(n), Scope::I(i)) = (id, &sc) {
                    self.by_num.entry(Rc::from(kind)).or_default().insert(n.to_bits(), *i);
                }
                Ok(sc)
            }
            None => Ok(Scope::NONE),
        }
    }
}

pub type ScopesCell = RefCell<Scopes>;

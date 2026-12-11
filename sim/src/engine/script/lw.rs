//! The world as `engine/script` reads and writes it, in Rust, in any Lua state that loads it.
//!
//! The Lua modules this folder replaces worked on `engine.world`'s values: a block is a store
//! handle (a `pdx_handle` cdata) in the store world, or a Lua table in pdxscript's form (the table
//! world, the definitions, a block a module is building before it puts it into the world, a
//! worker's overlay of the blocks it may write). This layer reads both the way `engine.world` does:
//! a store block through [`crate::world::World`] (no call into Lua), a Lua table through mlua.
//! Objects are found through the state's own `engine.world` tables (`W.stores`, `W.ids`), which
//! are right in the main state, in a worker (its copy of the world) and in the table world.
//!
//! Writes go through `engine.world`'s writers (called from Rust): they are what keeps a block a
//! module holds as a table in step with its store copy, what a worker forbids, and what the table
//! world does; the appliers that write are few per day, so the call costs nothing that shows.
//!
//! Values: [`V`]. A text read from the world is what `world.field` gives: a number when the text
//! reads as one (`tonumber`), else the text; `world.fields` and `world.list` give texts.

use std::cell::RefCell;
use std::rc::Rc;

use mlua::{Function, IntoLuaMulti, Lua, MultiValue, Table, Value};

use crate::world::{lua_tonumber, Block, World};

pub type R<T> = mlua::Result<T>;

pub fn err<T>(msg: impl Into<String>) -> R<T> {
    Err(mlua::Error::RuntimeError(msg.into()))
}

/// Where a state's store world comes from (None: the table world, or no store yet).
pub type WorldSrc = Rc<dyn Fn(&Lua) -> R<Option<Rc<World>>>>;

/// A value of the world or of the Lua: what a Lua local of the replaced module held.
#[derive(Clone, Debug)]
pub enum V {
    Nil,
    Bool(bool),
    Num(f64),
    Str(Rc<str>),
    /// a block of the store
    B(Block),
    /// a Lua table (a block in pdxscript's form, or any other table)
    T(Table),
    /// anything else of the Lua (a function, a cdata that is not a block handle)
    X(Value),
}

impl V {
    pub fn s(text: &str) -> V {
        V::Str(Rc::from(text))
    }

    pub fn is_nil(&self) -> bool {
        matches!(self, V::Nil)
    }

    /// Lua's truth: anything but nil and false.
    pub fn truthy(&self) -> bool {
        !matches!(self, V::Nil | V::Bool(false))
    }

    /// `type(v) == "table"` (a store handle says "table" too: engine.store.engine_world)
    pub fn is_block(&self) -> bool {
        matches!(self, V::B(_) | V::T(_))
    }

    pub fn is_str(&self) -> bool {
        matches!(self, V::Str(_))
    }

    /// The text of a string value.
    pub fn text(&self) -> Option<&str> {
        match self {
            V::Str(s) => Some(s),
            _ => None,
        }
    }

    /// `v == "text"` (a string equal to it).
    pub fn eq_str(&self, s: &str) -> bool {
        matches!(self, V::Str(x) if &**x == s)
    }

    /// `tonumber(v)`
    pub fn num(&self) -> Option<f64> {
        match self {
            V::Num(n) => Some(*n),
            V::Str(s) => lua_tonumber(s.as_bytes()),
            _ => None,
        }
    }

    /// `unq(v)`: a string's surrounding quotes taken off (`v:gsub('^"(.*)"$', "%1")`).
    pub fn unq(&self) -> V {
        match self {
            V::Str(s) => V::Str(Rc::from(unq(s))),
            other => other.clone(),
        }
    }

    /// The text of `unq(v)` when v is a string.
    pub fn unq_text(&self) -> Option<&str> {
        self.text().map(unq)
    }

    /// Lua's `==` on two values (numbers and strings by value, blocks and tables by identity).
    pub fn lua_eq(&self, o: &V) -> bool {
        match (self, o) {
            (V::Nil, V::Nil) => true,
            (V::Bool(a), V::Bool(b)) => a == b,
            (V::Num(a), V::Num(b)) => a == b,
            (V::Str(a), V::Str(b)) => a == b,
            (V::B(a), V::B(b)) => a == b,
            (V::T(a), V::T(b)) => a.to_pointer() == b.to_pointer(),
            _ => false,
        }
    }
}

/// `s:gsub('^"(.*)"$', "%1")`
pub fn unq(s: &str) -> &str {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

/// A number id as Lua keys and prints it (an integer).
pub fn id_key(id: f64) -> Value {
    Value::Number(id)
}

/// One entry of a block, as `ipairs(block)` gives it.
#[derive(Clone, Debug)]
pub struct En {
    /// its position (1-based)
    pub pos: usize,
    /// `key op value`: the key's text; None for a bare value
    pub key: Option<Rc<str>>,
    /// the operator's text, for a keyed entry
    pub op: Option<Rc<str>>,
    /// a token's text (`e.text` of a bare one, `e.value.text` of a keyed one)
    pub text: Option<Rc<str>>,
    /// whether the token's value is quoted
    pub quoted: bool,
    /// the value: the token's text (as a string) or the block
    pub value: V,
}

impl En {
    /// `e.op and e.key and e.key.text == k`
    pub fn key_is(&self, k: &str) -> bool {
        self.key.as_deref() == Some(k)
    }

    /// `e.value.text == nil` (a block value) for a keyed entry
    pub fn is_block(&self) -> bool {
        self.text.is_none() && self.value.is_block()
    }

    /// A bare block (`not e.text and not e.op`)
    pub fn bare_block(&self) -> bool {
        self.key.is_none() && self.text.is_none() && self.value.is_block()
    }
}

/// The Lua helpers this layer calls (one chunk, made once per state).
const HELPERS: &str = r#"
local H = {}
function H.index(b, i) return b[i] end
function H.len(b) return #b end
function H.handle(bid) return require("engine.store.world").handle(bid) end
function H.remove_entry(W, b, i) return W.remove_entry(b, b[i]) end
function H.set_entry(W, b, i, v) return W.set_entry(b, b[i], v) end
function H.push_raw(t, v) t[#t + 1] = v end
return H
"#;

/// The layer, one per Lua state (shared by the modules of this folder).
pub struct Lw {
    src: WorldSrc,
    world: RefCell<Option<Rc<World>>>,
    helpers: Table,
    /// `package.loaded`
    loaded: Table,
    /// the key strings the reads use, made once
    k: Keys,
    /// kind -> its store's name as `world.KINDS` gives it (only kinds KINDS names: an entry, once
    /// there, is never changed; a kind it does not name is looked up again on each call)
    stores_of: RefCell<std::collections::HashMap<String, mlua::String>>,
    /// engine.script.objects' state, once it is loaded (its domain modules use it)
    pub ob: RefCell<Option<Rc<super::objects::Ob>>>,
}

/// Lua strings used as keys on every call (made once: a key made from a `&str` is interned anew
/// on each use).
pub struct Keys {
    pub op: mlua::String,
    pub key: mlua::String,
    pub text: mlua::String,
    pub value: mlua::String,
    pub quoted: mlua::String,
    pub block: mlua::String,
    pub get: mlua::String,
    engine_world: mlua::String,
    engine_defs: mlua::String,
    kinds: mlua::String,
    stores: mlua::String,
    ids: mlua::String,
}

impl Lw {
    pub fn new(lua: &Lua, src: WorldSrc) -> R<Rc<Lw>> {
        let h: Table = lua.load(HELPERS).set_name("engine.script helpers").eval()?;
        let loaded: Table = lua.globals().get::<Table>("package")?.get("loaded")?;
        let k = Keys {
            op: lua.create_string("op")?,
            key: lua.create_string("key")?,
            text: lua.create_string("text")?,
            value: lua.create_string("value")?,
            quoted: lua.create_string("quoted")?,
            block: lua.create_string("block")?,
            get: lua.create_string("get")?,
            engine_world: lua.create_string("engine.world")?,
            engine_defs: lua.create_string("engine.defs")?,
            kinds: lua.create_string("KINDS")?,
            stores: lua.create_string("stores")?,
            ids: lua.create_string("ids")?,
        };
        Ok(Rc::new(Lw { src, world: RefCell::new(None), helpers: h, loaded, k, stores_of: RefCell::new(Default::default()), ob: RefCell::new(None) }))
    }

    /// The context of one call from Lua.
    pub fn cx(self: &Rc<Self>, lua: &Lua) -> R<C> {
        let w: Value = self.loaded.raw_get(&self.k.engine_world)?;
        let w = match w {
            Value::Table(t) => t,
            _ => {
                let require: Function = lua.globals().get("require")?;
                require.call::<Table>("engine.world")?
            }
        };
        Ok(C { lw: self.clone(), lua: lua.clone(), w, helpers: self.helpers.clone() })
    }

    fn world(&self, lua: &Lua) -> R<Option<Rc<World>>> {
        if let Some(w) = self.world.borrow().as_ref() {
            return Ok(Some(w.clone()));
        }
        let w = (self.src)(lua)?;
        if let Some(w) = &w {
            *self.world.borrow_mut() = Some(w.clone());
        }
        Ok(w)
    }
}

/// One call's context: the Lua state, its `engine.world`, the store world.
pub struct C {
    pub lw: Rc<Lw>,
    pub lua: Lua,
    /// `engine.world` (package.loaded's: the store world's, a worker's, or the table world)
    pub w: Table,
    helpers: Table,
}

impl C {
    /// The store world (an error when there is none: a store block was met without a store).
    pub fn world(&self) -> R<Rc<World>> {
        match self.lw.world(&self.lua)? {
            Some(w) => Ok(w),
            None => err("engine.script: a store block without the store world"),
        }
    }

    // --- values ------------------------------------------------------------------------------

    /// A Lua value as this layer holds it (a block handle as its block).
    pub fn v(&self, val: Value) -> V {
        match val {
            Value::Nil => V::Nil,
            Value::Boolean(b) => V::Bool(b),
            Value::Integer(i) => V::Num(i as f64),
            Value::Number(n) => V::Num(n),
            Value::String(s) => V::Str(Rc::from(&*s.to_string_lossy())),
            Value::Table(t) => V::T(t),
            Value::Other(_) => {
                let p = val.to_pointer() as usize;
                if p != 0 {
                    if let Ok(Some(w)) = self.lw.world(&self.lua) {
                        // a pdx_handle: { pdx_block *p; uint32_t bid } (engine.store.core)
                        // SAFETY: a cdata's payload is at least as large as the type it holds; a
                        // pdx_handle is 16 bytes. Another cdata type read here only gives values
                        // the checks below reject (its pointer is not this block's record).
                        let (bp, bid) = unsafe { ((p as *const usize).read_unaligned(), ((p + 8) as *const u32).read_unaligned()) };
                        if bid < w.raw().cap_blocks() && bp == w.raw().block_addr(bid) {
                            return V::B(Block(bid));
                        }
                    }
                }
                V::X(val)
            }
            other => V::X(other),
        }
    }

    /// A value given to the Lua.
    pub fn lv(&self, v: &V) -> R<Value> {
        Ok(match v {
            V::Nil => Value::Nil,
            V::Bool(b) => Value::Boolean(*b),
            V::Num(n) => Value::Number(*n),
            V::Str(s) => Value::String(self.lua.create_string(s.as_bytes())?),
            V::B(b) => self.helper("handle")?.call::<Value>(b.0)?,
            V::T(t) => Value::Table(t.clone()),
            V::X(x) => x.clone(),
        })
    }

    pub fn str(&self, s: &str) -> R<Value> {
        Ok(Value::String(self.lua.create_string(s)?))
    }

    fn helper(&self, name: &str) -> R<Function> {
        self.helpers.raw_get(name)
    }

    /// `require(name)`
    pub fn require(&self, name: &str) -> R<Table> {
        let require: Function = self.lua.globals().get("require")?;
        require.call(name)
    }

    /// `package.loaded[name]` when it is a table
    pub fn loaded(&self, name: &str) -> R<Option<Table>> {
        let loaded: Table = self.lua.globals().get::<Table>("package")?.get("loaded")?;
        Ok(match loaded.raw_get::<Value>(name)? {
            Value::Table(t) => Some(t),
            _ => None,
        })
    }

    /// A Lua table field as a value.
    pub fn get(&self, t: &Table, k: &str) -> R<V> {
        Ok(self.v(t.get::<Value>(k)?))
    }

    /// A Lua table's field (any value) at index i.
    pub fn geti(&self, t: &Table, i: usize) -> R<V> {
        Ok(self.v(t.raw_get::<Value>(i)?))
    }

    // --- objects -----------------------------------------------------------------------------

    /// The store a scope kind lives in (`world.KINDS[kind] or kind`).
    pub fn store_name(&self, kind: &str) -> R<Rc<str>> {
        let kinds: Value = self.w.get("KINDS")?;
        if let Value::Table(k) = kinds {
            if let Value::String(s) = k.raw_get::<Value>(kind)? {
                return Ok(Rc::from(&*s.to_string_lossy()));
            }
        }
        Ok(Rc::from(kind))
    }

    /// The store name of a kind as a Lua string (`world.KINDS[kind] or kind`).
    fn store_key(&self, kind: &str) -> R<mlua::String> {
        if let Some(s) = self.lw.stores_of.borrow().get(kind) {
            return Ok(s.clone());
        }
        if let Value::Table(k) = self.w.get::<Value>(&self.lw.k.kinds)? {
            if let Value::String(s) = k.raw_get::<Value>(kind)? {
                self.lw.stores_of.borrow_mut().insert(kind.to_string(), s.clone());
                return Ok(s);
            }
        }
        self.lua.create_string(kind)
    }

    /// `world.object(kind, id)`
    pub fn obj(&self, kind: &str, id: f64) -> R<V> {
        let name = self.store_key(kind)?;
        let stores: Table = self.w.get(&self.lw.k.stores)?;
        match stores.raw_get::<Value>(&name)? {
            Value::Table(s) => Ok(self.v(s.raw_get::<Value>(id)?)),
            _ => Ok(V::Nil),
        }
    }

    /// `world.object(kind, id)` of an optional id (`id and world.object(kind, id)`).
    pub fn obj_of(&self, kind: &str, id: Option<f64>) -> R<V> {
        match id {
            Some(id) => self.obj(kind, id),
            None => Ok(V::Nil),
        }
    }

    /// `world.all(kind)`: the ids in the engine's order.
    pub fn all(&self, kind: &str) -> R<Vec<f64>> {
        let name = self.store_key(kind)?;
        let ids: Table = self.w.get(&self.lw.k.ids)?;
        let mut out = Vec::new();
        if let Value::Table(l) = ids.raw_get::<Value>(&name)? {
            let n = l.raw_len();
            out.reserve(n);
            for i in 1..=n {
                match l.raw_get::<Value>(i)? {
                    Value::Number(x) => out.push(x),
                    Value::Integer(x) => out.push(x as f64),
                    Value::Nil => break,
                    // (an id as text: tonumber, as the readers would compare it)
                    other => out.push(self.v(other).num().unwrap_or(f64::NAN)),
                }
            }
        }
        Ok(out)
    }

    /// `world.meta[key]`
    pub fn meta(&self, key: &str) -> R<V> {
        match self.w.get::<Value>("meta")? {
            Value::Table(m) => Ok(self.v(m.get::<Value>(key)?)),
            _ => Ok(V::Nil),
        }
    }

    /// A field of `engine.world` itself (`world.colony_planet`, `world.tree`, ...).
    pub fn wget(&self, key: &str) -> R<V> {
        Ok(self.v(self.w.get::<Value>(key)?))
    }

    /// `world.<index>[k]` of one of the world's Lua indexes (`colony_planet`, `planet_colony`,
    /// `fleet_owner`): nil when the index is not there.
    pub fn index(&self, name: &str, k: f64) -> R<V> {
        match self.w.get::<Value>(name)? {
            Value::Table(t) => Ok(self.v(t.raw_get::<Value>(k)?)),
            _ => Ok(V::Nil),
        }
    }

    // --- reads -------------------------------------------------------------------------------

    /// `world.field(obj, key)`
    pub fn field(&self, o: &V, key: &str) -> R<V> {
        match o {
            V::Nil => Ok(V::Nil),
            V::B(b) => {
                let w = self.world()?;
                Ok(match w.field(*b, key) {
                    None => V::Nil,
                    Some(crate::world::Value::Num(n)) => V::Num(n),
                    Some(crate::world::Value::Text(s)) => V::Str(Rc::from(&*w.str(s))),
                    Some(crate::world::Value::Block(b)) => V::B(b),
                })
            }
            V::T(t) => {
                if let Some(e) = self.tfind(t, key)? {
                    return Ok(match &e.text {
                        Some(tx) => lua_tonumber(tx.as_bytes()).map_or_else(|| V::Str(tx.clone()), V::Num),
                        None => e.value,
                    });
                }
                Ok(V::Nil)
            }
            other => err(format!("engine.world.field: attempt to index a {} value", vtype(other))),
        }
    }

    /// `world.field` of a field: `path(o, a, b, ...)` (nil past a value that is not a block).
    pub fn path(&self, o: &V, keys: &[&str]) -> R<V> {
        let mut v = o.clone();
        for k in keys {
            if !v.is_block() {
                return Ok(V::Nil);
            }
            v = self.field(&v, k)?;
        }
        Ok(v)
    }

    /// `world.fields(obj, key)`: every `key`'s value, texts or blocks.
    pub fn fields(&self, o: &V, key: &str) -> R<Vec<V>> {
        match o {
            V::B(b) => {
                let w = self.world()?;
                let mut out = Vec::new();
                for i in w.entries(*b) {
                    if w.key_of(i).is_some_and(|k| &*w.str(k) == key) {
                        out.push(self.sentry(&w, i, 0).value);
                    }
                }
                Ok(out)
            }
            V::T(t) => {
                let mut out = Vec::new();
                let n = t.raw_len();
                for pos in 1..=n {
                    let e: Value = t.raw_get(pos)?;
                    if let Value::Nil = e {
                        break;
                    }
                    if let Value::Table(et) = &e {
                        if self.tkey_is(et, key)? {
                            out.push(self.tentry(e, pos)?.value);
                        }
                    }
                }
                Ok(out)
            }
            _ => Ok(Vec::new()),
        }
    }

    /// The first entry of a Lua-table block whose key is `key` (only that one built).
    fn tfind(&self, t: &Table, key: &str) -> R<Option<En>> {
        let n = t.raw_len();
        for pos in 1..=n {
            let e: Value = t.raw_get(pos)?;
            if let Value::Nil = e {
                break;
            }
            if let Value::Table(et) = &e {
                if self.tkey_is(et, key)? {
                    return Ok(Some(self.tentry(e, pos)?));
                }
            }
        }
        Ok(None)
    }

    /// Whether a Lua entry is `key op value` with this key (`e.op and e.key and e.key.text == k`;
    /// a number key's text as tostring gives it).
    fn tkey_is(&self, e: &Table, key: &str) -> R<bool> {
        let op: Value = e.raw_get(&self.lw.k.op)?;
        if matches!(op, Value::Nil | Value::Boolean(false)) {
            return Ok(false);
        }
        let Value::Table(k) = e.raw_get::<Value>(&self.lw.k.key)? else {
            return Ok(false);
        };
        Ok(match k.raw_get::<Value>(&self.lw.k.text)? {
            Value::String(s) => s.as_bytes() == key.as_bytes(),
            Value::Number(n) => crate::world::lua_tostring(n) == key,
            Value::Integer(i) => crate::world::lua_tostring(i as f64) == key,
            _ => false,
        })
    }

    /// `world.list(block)`: the bare tokens' texts (nothing for a value that is not a block).
    pub fn list(&self, o: &V) -> R<Vec<Rc<str>>> {
        match o {
            V::B(b) => {
                let w = self.world()?;
                let mut out = Vec::new();
                for i in w.entries(*b) {
                    if w.key_of(i).is_none() && w.block_of(i).is_none() {
                        if let Some(t) = w.text(i) {
                            out.push(Rc::from(&*t));
                        }
                    }
                }
                Ok(out)
            }
            V::T(t) => Ok(self.tentries(t, false)?.into_iter().filter(|e| e.key.is_none()).filter_map(|e| e.text).collect()),
            _ => Ok(Vec::new()),
        }
    }

    /// `world.list` as numbers (`tonumber` of each text; nil ones kept as None).
    pub fn list_nums(&self, o: &V) -> R<Vec<Option<f64>>> {
        Ok(self.list(o)?.iter().map(|t| lua_tonumber(t.as_bytes())).collect())
    }

    /// `world.blocks(block)`: the bare blocks.
    pub fn blocks(&self, o: &V) -> R<Vec<V>> {
        if !o.is_block() {
            return Ok(Vec::new());
        }
        Ok(self.entries(o)?.into_iter().filter(|e| e.bare_block()).map(|e| e.value).collect())
    }

    /// `#block`
    pub fn len(&self, o: &V) -> R<usize> {
        match o {
            V::B(b) => Ok(self.world()?.count(*b) as usize),
            V::T(t) => Ok(t.raw_len()),
            other => err(format!("attempt to get length of a {} value", vtype(other))),
        }
    }

    /// `ipairs(block)`: its entries (nothing for a value that is not a block).
    pub fn entries(&self, o: &V) -> R<Vec<En>> {
        match o {
            V::B(b) => {
                let w = self.world()?;
                let mut out = Vec::with_capacity(w.count(*b) as usize);
                for (n, i) in w.entries(*b).enumerate() {
                    out.push(self.sentry(&w, i, n + 1));
                }
                Ok(out)
            }
            V::T(t) => self.tentries(t, false),
            _ => Ok(Vec::new()),
        }
    }

    /// Entry `pos` (1-based) of a block, as `block[pos]` gives it, or None.
    pub fn entry(&self, o: &V, pos: usize) -> R<Option<En>> {
        match o {
            V::B(b) => {
                let w = self.world()?;
                Ok(w.at(*b, pos as u32).map(|i| self.sentry(&w, i, pos)))
            }
            V::T(t) => {
                let e: Value = t.raw_get(pos)?;
                if let Value::Nil = e {
                    return Ok(None);
                }
                Ok(Some(self.tentry(e, pos)?))
            }
            _ => Ok(None),
        }
    }

    fn sentry(&self, w: &World, i: crate::world::Ent, pos: usize) -> En {
        let rec = w.entry(i);
        let key = w.key_of(i).map(|k| Rc::from(&*w.str(k)));
        let op = key.as_ref().map(|_| Rc::from(crate::world::op_text(rec.op)));
        let quoted = rec.flags & 2 != 0;
        match w.block_of(i) {
            Some(b) => En { pos, key, op, text: None, quoted: false, value: V::B(b) },
            None => {
                let text: Option<Rc<str>> = w.text(i).map(|t| Rc::from(&*t));
                let value = text.clone().map_or(V::Nil, V::Str);
                En { pos, key, op, text, quoted, value }
            }
        }
    }

    fn tentries(&self, t: &Table, stop_at_key: bool) -> R<Vec<En>> {
        let _ = stop_at_key;
        let n = t.raw_len();
        let mut out = Vec::with_capacity(n);
        for pos in 1..=n {
            let e: Value = t.raw_get(pos)?;
            if let Value::Nil = e {
                break;
            }
            out.push(self.tentry(e, pos)?);
        }
        Ok(out)
    }

    /// A Lua entry of pdxscript's form: `{ key = { text }, op, value = { text, quoted } | block }`,
    /// a bare token `{ text, quoted }`, or a bare block.
    fn tentry(&self, e: Value, pos: usize) -> R<En> {
        let Value::Table(e) = e else {
            return Ok(En { pos, key: None, op: None, text: None, quoted: false, value: self.v(e) });
        };
        let ks = &self.lw.k;
        let op: Value = e.raw_get(&ks.op)?;
        let key: Value = e.raw_get(&ks.key)?;
        if op != Value::Nil && op != Value::Boolean(false) {
            if let Value::Table(k) = key {
                let ktext = self.v(k.raw_get::<Value>(&self.lw.k.text)?);
                let key = match ktext {
                    V::Str(s) => Some(s),
                    V::Num(n) => Some(Rc::from(crate::world::lua_tostring(n).as_str())),
                    _ => None,
                };
                let opt = match self.v(op) {
                    V::Str(s) => Some(s),
                    _ => Some(Rc::from("=")),
                };
                let value: Value = e.raw_get(&ks.value)?;
                return Ok(match value {
                    Value::Table(v) => {
                        let text = v.raw_get::<Value>(&ks.text)?;
                        if text != Value::Nil {
                            let text = text_of(&self.v(text));
                            let quoted = v.raw_get::<Value>(&ks.quoted)?;
                            En { pos, key, op: opt, value: text.clone().map_or(V::Nil, V::Str), text, quoted: !matches!(quoted, Value::Nil | Value::Boolean(false)) }
                        } else {
                            En { pos, key, op: opt, text: None, quoted: false, value: V::T(v) }
                        }
                    }
                    other => {
                        // (a block handle a writer put into a table: the table world keeps tables)
                        let v = self.v(other);
                        En { pos, key, op: opt, text: None, quoted: false, value: v }
                    }
                });
            }
        }
        let text = e.raw_get::<Value>(&ks.text)?;
        if text != Value::Nil {
            let text = text_of(&self.v(text));
            let quoted = e.raw_get::<Value>(&ks.quoted)?;
            return Ok(En { pos, key: None, op: None, value: text.clone().map_or(V::Nil, V::Str), text, quoted: !matches!(quoted, Value::Nil | Value::Boolean(false)) });
        }
        Ok(En { pos, key: None, op: None, text: None, quoted: false, value: V::T(e) })
    }

    // --- writes (engine.world's writers) -----------------------------------------------------

    /// `world.<name>(args...)`
    pub fn wcall(&self, name: &str, args: impl IntoLuaMulti) -> R<V> {
        let f: Function = self.w.get(name)?;
        let r: MultiValue = f.call(args)?;
        Ok(self.v(r.into_iter().next().unwrap_or(Value::Nil)))
    }

    /// `world.set(obj, key, value[, quoted])`
    pub fn set(&self, o: &V, key: &str, v: &V) -> R<()> {
        self.wcall("set", (self.lv(o)?, key, self.lv(v)?))?;
        Ok(())
    }

    pub fn set_q(&self, o: &V, key: &str, v: &V, quoted: bool) -> R<()> {
        self.wcall("set", (self.lv(o)?, key, self.lv(v)?, quoted))?;
        Ok(())
    }

    /// `world.append(obj, key, value[, quoted])` -> what it returns (a new block's handle)
    pub fn append(&self, o: &V, key: &str, v: &V) -> R<V> {
        self.wcall("append", (self.lv(o)?, key, self.lv(v)?))
    }

    pub fn append_q(&self, o: &V, key: &str, v: &V, quoted: bool) -> R<V> {
        self.wcall("append", (self.lv(o)?, key, self.lv(v)?, quoted))
    }

    /// `world.child(obj, key)`
    pub fn child(&self, o: &V, key: &str) -> R<V> {
        self.wcall("child", (self.lv(o)?, key))
    }

    /// `world.push(list, value)`
    pub fn push(&self, o: &V, v: &V) -> R<V> {
        self.wcall("push", (self.lv(o)?, self.lv(v)?))
    }

    /// `world.append_value(obj, value)`
    pub fn append_value(&self, o: &V, v: &V) -> R<V> {
        self.wcall("append_value", (self.lv(o)?, self.lv(v)?))
    }

    /// `world.remove_value(obj, value)`
    pub fn remove_value(&self, o: &V, v: &V) -> R<V> {
        self.wcall("remove_value", (self.lv(o)?, self.lv(v)?))
    }

    /// `world.remove_at(obj, pos)`
    pub fn remove_at(&self, o: &V, pos: usize) -> R<V> {
        self.wcall("remove_at", (self.lv(o)?, pos))
    }

    /// `world.remove_entry(obj, obj[pos])`
    pub fn remove_entry(&self, o: &V, pos: usize) -> R<V> {
        let f = self.helper("remove_entry")?;
        let r: Value = f.call((self.w.clone(), self.lv(o)?, pos))?;
        Ok(self.v(r))
    }

    /// `world.set_entry(obj, obj[pos], value)`
    pub fn set_entry(&self, o: &V, pos: usize, v: &V) -> R<V> {
        let f = self.helper("set_entry")?;
        let r: Value = f.call((self.w.clone(), self.lv(o)?, pos, self.lv(v)?))?;
        Ok(self.v(r))
    }

    /// `t[#t + 1] = v` with Lua's semantics (a raw append to a Lua table, or what a handle does)
    pub fn push_raw(&self, t: &V, v: Value) -> R<()> {
        let f = self.helper("push_raw")?;
        f.call((self.lv(t)?, v))
    }

    /// `world.set_text(obj, pos, text)`
    pub fn set_text(&self, o: &V, pos: usize, text: &str) -> R<()> {
        self.wcall("set_text", (self.lv(o)?, pos, text))?;
        Ok(())
    }

    /// `world.insert(obj, pos, key, value)`
    pub fn insert(&self, o: &V, pos: usize, key: &str, v: &V) -> R<V> {
        self.wcall("insert", (self.lv(o)?, pos, key, self.lv(v)?))
    }

    /// `world.number_text(x)`
    pub fn number_text(&self, x: f64) -> R<String> {
        let f: Function = self.w.get("number_text")?;
        f.call(x)
    }

    /// A new Lua table (a block to build: `local b = {}`).
    pub fn new_block(&self) -> R<V> {
        Ok(V::T(self.lua.create_table()?))
    }

    /// A bare list in pdxscript's form: `{ { text = a }, { text = b } }`.
    pub fn text_list(&self, items: &[String]) -> R<V> {
        let t = self.lua.create_table_with_capacity(items.len(), 0)?;
        for (i, s) in items.iter().enumerate() {
            let x = self.lua.create_table_with_capacity(0, 1)?;
            x.raw_set("text", s.as_str())?;
            t.raw_set(i + 1, x)?;
        }
        Ok(V::T(t))
    }

    // --- definitions (engine.defs) -----------------------------------------------------------

    /// `defs.get(folder, name)`: the definition's record `{ block, file, line, ... }`, or nil.
    pub fn def(&self, folder: &str, name: &str) -> R<Option<Table>> {
        let defs = self.defs()?;
        let get: Function = defs.get(&self.lw.k.get)?;
        Ok(match get.call::<Value>((folder, name))? {
            Value::Table(t) => Some(t),
            _ => None,
        })
    }

    /// `engine.defs` (package.loaded's, else required)
    fn defs(&self) -> R<Table> {
        match self.lw.loaded.raw_get::<Value>(&self.lw.k.engine_defs)? {
            Value::Table(t) => Ok(t),
            _ => self.require("engine.defs"),
        }
    }

    /// `defs.get(folder, name).block`, or nil.
    pub fn def_block(&self, folder: &str, name: &str) -> R<V> {
        match self.def(folder, name)? {
            Some(d) => Ok(self.v(d.get::<Value>(&self.lw.k.block)?)),
            None => Ok(V::Nil),
        }
    }

    /// `defs.field(block, key)`: the first `key`'s value text (not a number), or its block.
    pub fn dfield(&self, b: &V, key: &str) -> R<V> {
        let e = match b {
            V::T(t) => self.tfind(t, key)?,
            V::B(_) => self.entries(b)?.into_iter().find(|e| e.key_is(key)),
            _ => return Ok(V::Nil),
        };
        Ok(match e {
            Some(e) => match e.text {
                Some(t) => V::Str(t),
                None => e.value,
            },
            None => V::Nil,
        })
    }

    /// `defs.field(defs.get(folder, name).block, key)`
    pub fn def_field(&self, folder: &str, name: &str, key: &str) -> R<V> {
        let b = self.def_block(folder, name)?;
        self.dfield(&b, key)
    }

    /// `defs.folder(folder)`: name -> record, as (name, record) pairs in `pairs` order.
    pub fn def_folder(&self, folder: &str) -> R<Vec<(Rc<str>, Table)>> {
        let defs = self.require("engine.defs")?;
        let f: Function = defs.get("folder")?;
        let t: Table = f.call(folder)?;
        let mut out = Vec::new();
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            if let (Value::String(k), Value::Table(v)) = (k, v) {
                out.push((Rc::from(&*k.to_string_lossy()), v));
            }
        }
        Ok(out)
    }
}

/// A token's text as a string (a number token's `text` field is a Lua number only when a module
/// built it so: its `tostring`).
fn text_of(v: &V) -> Option<Rc<str>> {
    match v {
        V::Str(s) => Some(s.clone()),
        V::Num(n) => Some(Rc::from(crate::world::lua_tostring(*n).as_str())),
        _ => None,
    }
}

/// Lua's `type(v)` of a value (a block handle says "table").
pub fn vtype(v: &V) -> &'static str {
    match v {
        V::Nil => "nil",
        V::Bool(_) => "boolean",
        V::Num(_) => "number",
        V::Str(_) => "string",
        V::B(_) | V::T(_) => "table",
        V::X(x) => x.type_name(),
    }
}

/// Argument i of a call (nil past the end).
pub fn arg(args: &MultiValue, i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Nil)
}

/// One Lua value as a call's result.
pub fn one(v: Value) -> MultiValue {
    MultiValue::from_vec(vec![v])
}

//! The world API in Rust, over the shared store (docs/data_layer.md sections 2 to 4 and 13;
//! docs/rust_port.md section 5).
//!
//! With `STELLAR_WORLD=store` the world (the save's tree) lives in the store: plain memory both
//! languages map. The Lua side reads and writes it through `engine.store.core` and
//! `engine.store.world`; this module is the same API in Rust, over the same records, so a phase or
//! function ported to Rust works on the one world the remaining Lua also works on, with nothing
//! copied. The layers:
//!
//! - [`raw`]: the records (`pdx_entry`, `pdx_block`, `pdx_alloc`) and the only `unsafe`;
//! - [`core`](self::core): `core.lua`'s operations (index, find, typed reads, writes, the save's
//!   text), write for write the same as the Lua's;
//! - [`objects`]: the world's objects by kind and id (`world.object`, `world.all`), read from the
//!   registry `engine.store.world` keeps in the store, and the writers that change it (`create`,
//!   `remove`), done by the Lua side while it keeps its own tables of objects;
//! - [`api`]: `engine.world`'s functions (`field`, `path`, `set`, `child`, `append`, ...);
//! - [`text`]: numbers as LuaJIT writes and reads them.
//!
//! Identity: a block is a [`Block`] (its id), a string a [`Str`] (its interned id: two equal texts
//! have the same id), an entry an [`Ent`] (its index in the entries; it moves when its block grows
//! or shifts, like `core.lua`'s entry indexes). Values read are [`Value`]s, values written
//! [`Token`]s.
//!
//! Coherence with the Lua side, which caches per state (see docs/rust_port.md, "Pitfalls"):
//!
//! - allocation: the main Lua state and Rust take entries, blocks and index slots from the same
//!   chunks (`pdx_alloc` in the store), so the same writes in the same order give the same ids;
//! - strings: one interner for the process; each side caches its own lookups, which never go stale
//!   (a string never changes its id);
//! - key indexes: both sides build and drop them by the same rule; each keeps its own record of a
//!   dropped index to reuse (`stale`), which is safe since a record is only ever reused for the same
//!   block;
//! - the shared empty index (`H.counters[62]`, mask 0);
//! - objects: the Lua side's tables (`W.stores`, `W.ids`, ...) stay the truth while Lua remains;
//!   reads come from the registry in the store, writes go through Lua ([`objects`]);
//! - Lua tables a module holds for a store block (`engine.store.engine_world`'s "attached" tables):
//!   a Rust write to such a block is not seen through the table. Rust ports must not write blocks a
//!   remaining Lua module holds as a table (the parity gate finds it).

pub mod api;
pub mod core;
pub mod objects;
pub mod raw;
pub mod text;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

pub use self::core::{op_code, op_text, Inserted};
pub use self::raw::Full;
pub use self::text::{lua_tonumber, lua_tostring, number_text};

/// A block of the store (its id).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Block(pub u32);

/// An interned string (its id): equal texts, equal ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Str(pub u32);

/// An entry (its index in the entries region). It moves when its block grows or an entry before
/// it is inserted or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ent(pub u32);

/// A value as `world.field` gives it: a number (a token whose text reads as one, or a number the
/// engine wrote), another token's text, or a block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Num(f64),
    Text(Str),
    Block(Block),
}

impl Value {
    pub fn num(self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(n),
            _ => None,
        }
    }
    pub fn block(self) -> Option<Block> {
        match self {
            Value::Block(b) => Some(b),
            _ => None,
        }
    }
    pub fn text(self) -> Option<Str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }
}

/// A token to write, as the Lua writers take it: a number (`core.lua`'s `set_value` number path:
/// an integer kept as a number, anything else rounded to 5 decimals) or a text (a Lua string,
/// including `tostring(x)` of a number: then the entry holds that text; see [`lua_tostring`]).
#[derive(Clone, Copy, Debug)]
pub enum Token<'a> {
    Num(f64),
    Text(&'a str),
}

/// An error of the world API: a full region, or the Lua side's (the object registry's writers).
#[derive(Debug, Clone)]
pub enum Error {
    Full(Full),
    Lua(String),
    /// something the API was asked for is not there (no world, no such store)
    Missing(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Full(x) => x.fmt(f),
            Error::Lua(e) => write!(f, "Lua: {e}"),
            Error::Missing(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

impl From<Full> for Error {
    fn from(f: Full) -> Error {
        Error::Full(f)
    }
}

impl From<mlua::Error> for Error {
    fn from(e: mlua::Error) -> Error {
        Error::Lua(e.to_string())
    }
}

impl From<Error> for mlua::Error {
    fn from(e: Error) -> mlua::Error {
        mlua::Error::RuntimeError(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The world in the store, for the main thread. Not `Send`: a worker would have its own, with its
/// own chunks (not built yet).
pub struct World {
    raw: raw::Raw,
    /// text -> string id, this side's cache of the interner
    sids: RefCell<HashMap<String, u32>>,
    /// string id -> the number it reads as (core::NUM_UNKNOWN / NUM_NONE markers)
    nums: RefCell<Vec<f64>>,
    /// block id -> the index slots it had when a write dropped them (`core.lua`'s stale_ix)
    stale: RefCell<HashMap<u32, u32>>,
    /// the Lua state, for the registry's writers and the write marks ([`objects`])
    lua: Option<mlua::WeakLua>,
    objects: RefCell<objects::Cache>,
    /// whether a read may build a block's missing key index (`core.lua`'s `S.serial`: the main
    /// thread; a worker's world scans instead, since other threads read the blocks it would index)
    pub serial: std::cell::Cell<bool>,
}

impl World {
    /// The world over a store, with the Lua state that shares it (None: a store without Lua, for
    /// tests of the records).
    pub fn new(store: Arc<crate::store::Store>, lua: Option<mlua::WeakLua>) -> Result<World> {
        Ok(World {
            raw: raw::Raw::new(store)?,
            sids: RefCell::new(HashMap::new()),
            nums: RefCell::new(Vec::new()),
            stale: RefCell::new(HashMap::new()),
            lua,
            objects: RefCell::new(objects::Cache::default()),
            serial: std::cell::Cell::new(true),
        })
    }

    /// The record level, for code that needs it (typed arrays, roots).
    pub fn raw(&self) -> &raw::Raw {
        &self.raw
    }
}

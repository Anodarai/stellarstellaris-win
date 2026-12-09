//! The world's objects by kind and id: `world.object`, `world.all`, `world.create`,
//! `world.remove` (`engine.store.world`).
//!
//! The Lua side keeps the objects in its own tables (`W.stores`, `W.ids`, `W.bids`, ...), which
//! the remaining engine reads directly. It also keeps a registry of them in the store (root 12:
//! `world = <root>`, and per store `<name> = { holder = <block> ids = { ... } }`, the ids in
//! `W.ids`' order), which is what this module reads: no call into Lua to walk a store's objects.
//! The writers that change the objects (create, remove) go through the Lua side's functions while
//! it keeps those tables, so the two never disagree; when the last Lua reader of `W.ids` is gone,
//! the registry becomes the only copy and these writers move here.

use super::raw::ROOT_OBJECTS;
use super::{Block, Error, Result, Value, World};

/// `engine.store.world`'s KINDS: a scope kind's store (the name itself for any other).
pub fn store_name(kind: &str) -> &str {
    match kind {
        "country" => "country",
        "planet" => "planet",
        "pop_group" => "pop_groups",
        "leader" => "leaders",
        "fleet" => "fleet",
        "ship" => "ships",
        "system" => "galactic_object",
        "species" => "species_db",
        "army" => "army",
        "starbase" => "starbases",
        "federation" => "federation",
        "war" => "war",
        "deposit" => "deposit",
        "pop_job" => "pop_jobs",
        "megastructure" => "megastructures",
        "sector" => "sectors",
        "situation" => "situations",
        "first_contact" => "contacts",
        other => other,
    }
}

/// The registry's blocks found so far (the registry's root, and each store's block in it).
#[derive(Default)]
pub struct Cache {
    root: u32,
    stores: std::collections::HashMap<String, Option<Block>>,
}

impl World {
    fn registry(&self) -> Option<Block> {
        let r = self.raw.root(ROOT_OBJECTS);
        (r != 0).then_some(Block(r))
    }

    /// A store's block in the registry (cached; the registry rebuilt by a new load is noticed).
    fn store_entry(&self, name: &str) -> Option<Block> {
        let reg = self.registry()?;
        {
            let mut c = self.objects.borrow_mut();
            if c.root != reg.0 {
                c.root = reg.0;
                c.stores.clear();
            }
            if let Some(&b) = c.stores.get(name) {
                if b.is_some() {
                    return b;
                }
            }
        }
        let b = self.kid(name).and_then(|k| self.find(reg, k)).and_then(|i| self.block_of(i));
        self.objects.borrow_mut().stores.insert(name.to_string(), b);
        b
    }

    /// The world's root block (the gamestate).
    pub fn root(&self) -> Option<Block> {
        self.blk(self.registry()?, "world")
    }

    /// The block that holds a store's objects (`W.store_blocks[name]`).
    pub fn holder(&self, kind: &str) -> Option<Block> {
        self.blk(self.store_entry(store_name(kind))?, "holder")
    }

    /// `world.all(kind)`: the ids of a store's objects, in the engine's order.
    pub fn all(&self, kind: &str) -> Vec<u32> {
        let Some(ids) = self.store_entry(store_name(kind)).and_then(|b| self.blk(b, "ids")) else {
            return Vec::new();
        };
        self.numbers(ids).into_iter().map(|v| v as u32).collect()
    }

    /// A store's objects in the engine's order: each id with its block (`for _, id in
    /// ipairs(world.ids[name]) do local obj = world.stores[name][id]`).
    pub fn objects(&self, kind: &str) -> Vec<(u32, Block)> {
        self.store_objects(store_name(kind))
    }

    /// [`World::objects`] of a store by its own name (`world.stores[name]`, no kind mapped).
    pub fn store_objects(&self, name: &str) -> Vec<(u32, Block)> {
        let Some(e) = self.store_entry(name) else { return Vec::new() };
        let (Some(ids), Some(bids)) = (self.blk(e, "ids"), self.blk(e, "bids")) else { return Vec::new() };
        let (ids, bids) = (self.numbers(ids), self.numbers(bids));
        ids.into_iter().zip(bids).filter(|&(_, b)| b != 0.0).map(|(id, b)| (id as u32, Block(b as u32))).collect()
    }

    /// The names of the stores, in the registry's order (the order of the save's stores, then those
    /// made later).
    pub fn store_names(&self) -> Vec<String> {
        let Some(reg) = self.registry() else { return Vec::new() };
        self.entries(reg)
            .filter(|&i| self.block_of(i).is_some())
            .filter_map(|i| self.key_of(i).map(|k| self.str(k).into_owned()))
            .filter(|k| k != "world")
            .collect()
    }

    /// `world.object(kind, id)`: the object's block, or None (no such object, or removed: the save
    /// keeps its slot as `id = none`).
    pub fn object(&self, kind: &str, id: u32) -> Option<Block> {
        let holder = self.holder(kind)?;
        let k = self.kid(&id.to_string())?;
        let mut i = self.find(holder, k);
        while let Some(j) = i {
            if let Some(b) = self.block_of(j) {
                return Some(b);
            }
            // (an id freed and then made again: its old slot `id = none` comes first)
            i = self.find_next(holder, k, j);
        }
        None
    }

    /// A top-level value of the gamestate that is not a store (`W.meta`: `date`, `name`, ...).
    pub fn meta(&self, key: &str) -> Option<Value> {
        let root = self.root()?;
        let i = self.find(root, self.kid(key)?)?;
        self.value(i)
    }

    fn lua(&self) -> Result<mlua::Lua> {
        self.lua.as_ref().and_then(|l| l.try_upgrade()).ok_or_else(|| Error::Missing("the world has no Lua state".into()))
    }

    fn lua_world(&self) -> Result<mlua::Table> {
        Ok(self.lua()?.load("return require('engine.rust').world").eval::<mlua::Table>()?)
    }

    /// `world.create(kind, id, block)`: block (made with this API) becomes object `id` of the
    /// store, at its end; the object's block.
    pub fn create(&self, kind: &str, id: u32, block: Block) -> Result<Block> {
        let f: mlua::Function = self.lua_world()?.get("create")?;
        let bid: Option<u32> = f.call((kind, id, block.0))?;
        bid.map(Block).ok_or_else(|| Error::Missing(format!("no store {kind}")))
    }

    /// `world.remove(kind, id)`: the object gone (its slot kept as `id = none`).
    pub fn remove(&self, kind: &str, id: u32) -> Result<()> {
        let f: mlua::Function = self.lua_world()?.get("remove")?;
        f.call::<()>((kind, id))?;
        Ok(())
    }

    /// `world.ensure_store(kind)`: the store's holder, made as a top-level `name = { }` when the
    /// save has none.
    pub fn ensure_store(&self, kind: &str) -> Result<Block> {
        if let Some(h) = self.holder(kind) {
            return Ok(h);
        }
        let f: mlua::Function = self.lua_world()?.get("ensure_store")?;
        let bid: Option<u32> = f.call(kind)?;
        bid.map(Block).ok_or_else(|| Error::Missing(format!("no world for the store {kind}")))
    }

    /// `engine.store.live.touch(name, id)`: the write mark for the copies of the world that keep
    /// up with it (exploration's mirror, docs/data_layer.md section 9). A Rust writer of a field
    /// those copies hold marks the object, as the Lua writers do.
    pub fn touch(&self, kind: &str, id: u32) -> Result<()> {
        let f: mlua::Function = self.lua_world()?.get("touch")?;
        f.call::<()>((kind, id))?;
        Ok(())
    }
}

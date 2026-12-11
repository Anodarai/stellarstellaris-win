//! `simscript/handlers/empire.lua`: the empire's script keywords: species and their traits,
//! leaders, the council and its agendas, policies and edicts, ethics, civics and the government,
//! pop factions and pop groups (docs/script_empire.md has each keyword's class in the 4.5.2 Linux
//! build, its semantics there and what is approximated). The world is read from the store and
//! written through its writers; the game's definitions through engine.defs (Lua tables).
//!
//! Numeric triggers are also values (`value = trigger:<name>`): eval.TVAL[name](ctx).
//!
//! The area `empire` is the wave-4 "empire A" part: empire.lua's own lists and links (here),
//! `empire_triggers.lua` (`triggers.rs`) and `empire_council.lua` (`council.rs`). The rest of the
//! area, `empire_effects.lua`, `empire_pops.lua`, `empire_leaders.lua` and `empire_species.lua`
//! (empire B), is still Lua: [`setup`] loads them with the helpers they share, which empire.lua
//! made and passed them as `H` and which now live in `simscript/handlers/empire_shared.lua`
//! (deleted with empire B). What the Rust and the Lua share at run time: `H.last_policy` (set by
//! the policy effects, read by `last_changed_policy`), kept in the Lua registry as
//! `simscript.empire.H`.

mod council;
mod triggers;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use mlua::{Function, Table, Value as Lv};

use crate::script::core::{err, num as lnum, truthy, Sx, R};
use crate::script::ctx::{Ctx, F};
use crate::script::handlers::Builder;
use crate::script::scope::{Id, Scope};
use crate::script::tree::{Block as SBlock, Stmt, Val};
use crate::world::{lua_tonumber, lua_tostring, Block, Value as W, World};

pub fn register(b: &mut Builder) {
    lists(b);
    links(b);
    triggers::register(b);
    council::register(b);
    b.setup(setup);
}

pub(super) const NO_ID: f64 = 4294967295.0;

// ---------------------------------------------------------------------------------------------
// the value mode of the triggers that are also values (empire_triggers.lua's `VALUE`)

thread_local! {
    /// set while a trigger is asked for its number (eval.TVAL); a module-wide flag in the Lua, so
    /// a trigger evaluated inside one (a `limit`) sees it too
    static VALUE: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn value_mode() -> bool {
    VALUE.with(|v| v.get())
}

fn set_value_mode(on: bool) {
    VALUE.with(|v| v.set(on));
}

/// What a trigger that is also a value returns: its answer, or (in value mode) its number.
pub(super) enum Res {
    Bool(bool),
    Num(f64),
}

impl From<bool> for Res {
    fn from(b: bool) -> Res {
        Res::Bool(b)
    }
}

// ---------------------------------------------------------------------------------------------
// the view a handler reads through

/// What empire.lua's `defs().get` gives: the block (a Lua table, lowered) and its file.
pub(super) struct Def {
    pub block: Rc<SBlock>,
    pub file: Lv,
}

/// A handler's view: the walker, the world (the store) and engine.world (Lua) for its indexes.
pub(super) struct Ex<'a> {
    pub sx: &'a Sx,
    pub w: Rc<World>,
}

/// `unq(v)`: the quotes taken out
pub(super) fn unq(t: &str) -> String {
    if t.contains('"') {
        t.replace('"', "")
    } else {
        t.to_string()
    }
}

/// `params(e)[key]`: the first statement of the (lowercased) key; none when the value is a text.
pub(super) fn param<'v>(e: &'v Stmt, key: &str) -> Option<&'v Rc<Stmt>> {
    e.value.block()?.stmts.iter().find(|x| &*x.lk == key)
}

/// `text_of(x)`
pub(super) fn text_of(x: Option<&Rc<Stmt>>) -> Option<String> {
    x.and_then(|x| x.value.text()).map(unq)
}

/// `unq(e.value.text)`
pub(super) fn word(e: &Stmt) -> Option<String> {
    e.value.text().map(unq)
}

/// eval.lua's `yes(e)`: anything but `no`
pub(super) fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// `defs.field(block, key)`: the first statement of the key as written
pub(super) fn dstmt<'a>(b: &'a SBlock, key: &str) -> Option<&'a Rc<Stmt>> {
    b.stmts.iter().find(|x| &*x.key == key)
}

/// `dfield(block, key)` when it is a token (its text as written)
pub(super) fn dtext<'a>(b: Option<&'a SBlock>, key: &str) -> Option<&'a str> {
    dstmt(b?, key).and_then(|x| x.value.text())
}

/// `dfield(block, key)` when it is a block
pub(super) fn dblock<'a>(b: Option<&'a SBlock>, key: &str) -> Option<&'a Rc<SBlock>> {
    dstmt(b?, key).and_then(|x| x.value.block())
}

/// `dfield(block, key) ~= nil`
pub(super) fn dhas(b: Option<&SBlock>, key: &str) -> bool {
    b.is_some_and(|b| dstmt(b, key).is_some())
}

/// The caches the Lua kept in upvalues, one per Lua state.
#[derive(Default)]
struct Cache {
    /// all_species_traits(): the keys of common/traits without leader_class, sorted
    species_traits: Option<Rc<Vec<String>>>,
    /// define(group, key): by the defines folder's table (a reload makes a new one)
    defines: HashMap<(usize, String, String), Option<Define>>,
}

/// A define's value: `tonumber(v) or v`.
#[derive(Clone)]
pub(super) enum Define {
    Num(f64),
    Text(String),
}

impl<'a> Ex<'a> {
    pub fn new(sx: &'a Sx) -> R<Ex<'a>> {
        Ok(Ex { sx, w: sx.world()? })
    }

    /// sync(), then the view
    pub fn synced(sx: &'a Sx) -> R<Ex<'a>> {
        sx.sync()?;
        Ex::new(sx)
    }

    fn cache<T>(&self, f: impl FnOnce(&mut Cache) -> T) -> R<T> {
        let lua = self.sx.lua()?;
        if lua.app_data_ref::<Cache>().is_none() {
            lua.set_app_data(Cache::default());
        }
        let mut c = lua.app_data_mut::<Cache>().expect("the empire cache");
        Ok(f(&mut c))
    }

    // --- scopes -------------------------------------------------------------------------------

    pub fn kind(&self, sc: &Scope) -> Rc<str> {
        self.sx.scopes.borrow().get(sc).kind.clone()
    }

    pub fn is(&self, sc: &Scope, kind: &str) -> bool {
        self.sx.kind_is(sc, kind)
    }

    /// `sc.id` when it is a number (a text id matches no object and equals no number)
    pub fn nid(&self, sc: &Scope) -> Option<f64> {
        match self.sx.scopes.borrow().get(sc).id {
            Id::Num(n) => Some(n),
            _ => None,
        }
    }

    /// `sc.id` when the scope is of that kind
    pub fn id_if(&self, sc: &Scope, kind: &str) -> Option<f64> {
        if self.is(sc, kind) {
            self.nid(sc)
        } else {
            None
        }
    }

    pub fn s(&self, kind: &str, id: f64) -> R<Scope> {
        self.sx.sc(kind, &Lv::Number(id))
    }

    pub fn s_text(&self, kind: &str, id: &str) -> R<Scope> {
        self.sx.sc(kind, &Lv::String(self.sx.lua()?.create_string(id)?))
    }

    pub fn scopes(&self, kind: &str, ids: &[f64]) -> R<Vec<Scope>> {
        ids.iter().map(|&id| self.s(kind, id)).collect()
    }

    /// `ctx.this` (the Lua indexes it)
    pub fn this(&self, ctx: &Ctx) -> R<Scope> {
        self.sx.this_some(ctx)
    }

    /// `S("country", id)` as a Lua value, `NONE` without one
    pub fn country_value(&self, id: Option<f64>) -> R<Lv> {
        match id {
            Some(id) => Ok(self.sx.scope_value(&Some(self.s("country", id)?))),
            None => Ok(self.sx.scope_value(&Some(Scope::NONE))),
        }
    }

    // --- the world ----------------------------------------------------------------------------

    /// `world.object(kind, id)` (the kind through the store world's KINDS)
    pub fn obj(&self, kind: &str, id: Option<f64>) -> Option<Block> {
        let id = id?;
        if id >= 0.0 && id.fract() == 0.0 && id <= u32::MAX as f64 {
            self.w.object(kind, id as u32)
        } else {
            None
        }
    }

    pub fn field(&self, o: Option<Block>, key: &str) -> Option<W> {
        self.w.field(o?, key)
    }

    /// `tonumber(v)`
    pub fn tonum(&self, v: Option<W>) -> Option<f64> {
        match v? {
            W::Num(n) => Some(n),
            W::Text(t) => self.w.num_of(t),
            W::Block(_) => None,
        }
    }

    /// `tonumber(field(o, key))`
    pub fn fnum(&self, o: Option<Block>, key: &str) -> Option<f64> {
        self.tonum(self.field(o, key))
    }

    /// `num(field(o, key))`: 0 for anything that is not a number
    pub fn num(&self, o: Option<Block>, key: &str) -> f64 {
        self.fnum(o, key).unwrap_or(0.0)
    }

    pub fn fblock(&self, o: Option<Block>, key: &str) -> Option<Block> {
        self.field(o, key)?.block()
    }

    /// The text of a value when it is a string (a text that reads as a number is a number).
    pub fn vtext(&self, v: Option<W>) -> Option<String> {
        match v? {
            W::Text(t) => Some(self.w.str(t).into_owned()),
            _ => None,
        }
    }

    /// `unq(field(o, key))` when it is a string
    pub fn fu(&self, o: Option<Block>, key: &str) -> Option<String> {
        self.vtext(self.field(o, key)).map(|t| unq(&t))
    }

    /// `field(o, key) == text` (the text as written)
    pub fn fis(&self, o: Option<Block>, key: &str, text: &str) -> bool {
        matches!(self.field(o, key), Some(W::Text(t)) if self.w.bytes(t) == text.as_bytes())
    }

    /// `tostring(v)` of a value (None for nil and for a block, whose address no text matches)
    pub fn tostr(&self, v: Option<W>) -> Option<String> {
        match v? {
            W::Num(n) => Some(lua_tostring(n)),
            W::Text(t) => Some(self.w.str(t).into_owned()),
            W::Block(_) => None,
        }
    }

    /// `world.list(v)`: nothing when v is not a block
    pub fn list_of(&self, v: Option<W>) -> Vec<String> {
        match v {
            Some(W::Block(b)) => self.w.list(b),
            _ => Vec::new(),
        }
    }

    /// `world.list(field(o, key))`
    pub fn list(&self, o: Option<Block>, key: &str) -> Vec<String> {
        self.list_of(self.field(o, key))
    }

    /// the numbers of `world.list(field(o, key))` (`out[#out + 1] = tonumber(k)` skips the rest)
    pub fn list_ids(&self, o: Option<Block>, key: &str) -> Vec<f64> {
        self.list(o, key).iter().filter_map(|t| lua_tonumber(t.as_bytes())).collect()
    }

    pub fn path(&self, o: Option<Block>, keys: &[&str]) -> Option<W> {
        self.w.path(o?, keys)
    }

    /// `world.blocks(v)`
    pub fn blocks_of(&self, v: Option<W>) -> Vec<Block> {
        match v {
            Some(W::Block(b)) => self.w.blocks(b),
            _ => Vec::new(),
        }
    }

    /// `world.fields(o, key)`'s texts unquoted (a block among them gives nothing)
    pub fn field_texts(&self, o: Option<Block>, key: &str) -> Vec<String> {
        let Some(o) = o else { return Vec::new() };
        self.w
            .fields(o, key)
            .into_iter()
            .filter(|&i| self.w.block_of(i).is_none())
            .filter_map(|i| self.w.text(i).map(|t| unq(&t)))
            .collect()
    }

    /// engine.world (Lua): its indexes and meta
    pub fn lw(&self) -> R<Table> {
        self.sx.module("engine.world")
    }

    /// `world.meta[key]`
    pub fn meta(&self, key: &str) -> R<Lv> {
        match self.lw()?.get::<Lv>("meta")? {
            Lv::Table(t) => t.get(key),
            _ => Ok(Lv::Nil),
        }
    }

    /// The store block of a Lua value that is one (a handle), or None.
    pub fn block_of(&self, v: &Lv) -> R<Option<Block>> {
        if !matches!(v, Lv::Other(_)) {
            return Ok(None);
        }
        let f = self.sx.lua_fn("empire.bid", "local W = require('engine.world') return function(h) if W.is_block(h) then return W.bid(h) end end")?;
        Ok(f.call::<Option<u32>>(v.clone())?.map(Block))
    }

    /// `world.meta[key]` when it is a store block
    pub fn meta_block(&self, key: &str) -> R<Option<Block>> {
        let v = self.meta(key)?;
        self.block_of(&v)
    }

    /// days since 1.1.1 of the world's date (`now_days`)
    pub fn now_days(&self) -> R<f64> {
        let d = self.meta("date")?;
        let t = match &d {
            Lv::Nil => String::new(),
            Lv::String(s) => s.to_string_lossy().to_string(),
            Lv::Number(n) => lua_tostring(*n),
            Lv::Integer(i) => i.to_string(),
            other => format!("{}", other.type_name()),
        };
        Ok(days_of(&t).unwrap_or(0.0))
    }

    /// `world.<index>[key]` of engine.world's maps (colony_planet, ...)
    pub fn index(&self, index: &str, key: f64) -> R<Option<f64>> {
        match self.lw()?.get::<Lv>(index)? {
            Lv::Table(t) => Ok(id_value(&t.raw_get::<Lv>(key)?)),
            _ => Ok(None),
        }
    }

    /// `world.pop_groups_of[pid] or {}`
    pub fn pop_groups_of(&self, pid: f64) -> R<Vec<f64>> {
        let Lv::Table(t) = self.lw()?.get::<Lv>("pop_groups_of")? else {
            return err("attempt to index field 'pop_groups_of' (a nil value)");
        };
        ids_of(&t.raw_get::<Lv>(pid)?)
    }

    // --- definitions (engine.defs) ------------------------------------------------------------

    /// `def(dir, key)`: the definition's block and file
    pub fn def(&self, dir: &str, key: Option<&str>) -> R<Option<Def>> {
        let Some(key) = key else { return Ok(None) };
        let get: Function = self.sx.module("engine.defs")?.get("get")?;
        let Lv::Table(d) = get.call::<Lv>((dir, key))? else { return Ok(None) };
        let Lv::Table(b) = d.get::<Lv>("block")? else { return Ok(None) };
        Ok(Some(Def { block: self.sx.block(&b)?, file: d.get("file")? }))
    }

    /// `def(dir, key)`'s block
    pub fn def_block(&self, dir: &str, key: Option<&str>) -> R<Option<Rc<SBlock>>> {
        Ok(self.def(dir, key)?.map(|d| d.block))
    }

    /// `tokens(block)`: the bare tokens of a list block, unquoted
    pub fn tokens(&self, b: Option<&SBlock>) -> R<Vec<String>> {
        let Some(b) = b else { return Ok(Vec::new()) };
        let t = self.sx.lh(&b.lua)?;
        let mut out = Vec::new();
        for x in t.sequence_values::<Lv>() {
            if let Lv::Table(x) = x? {
                if let Lv::String(s) = x.raw_get::<Lv>("text")? {
                    out.push(unq(&s.to_string_lossy()));
                }
            }
        }
        Ok(out)
    }

    /// A define (common/defines NGroup.KEY), or None: every definition of the folder is asked for
    /// a `group` block holding `key` (empire_triggers.lua's `define`; the definitions in key order,
    /// where the Lua's `pairs` had none)
    pub fn define(&self, group: &str, key: &str) -> R<Option<Define>> {
        let folder: Function = self.sx.module("engine.defs")?.get("folder")?;
        let t: Table = folder.call("common/defines")?;
        let ck = (t.to_pointer() as usize, group.to_string(), key.to_string());
        if let Some(v) = self.cache(|c| c.defines.get(&ck).cloned())? {
            return Ok(v);
        }
        let mut names = Vec::new();
        for pair in t.pairs::<Lv, Lv>() {
            let (k, d) = pair?;
            if let (Lv::String(k), Lv::Table(d)) = (k, d) {
                names.push((k.to_string_lossy().to_string(), d));
            }
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let mut found = None;
        for (_, d) in names {
            let b = match d.get::<Lv>("block")? {
                Lv::Table(b) => Some(self.sx.block(&b)?),
                _ => None,
            };
            let g = match b.as_deref().and_then(|b| dstmt(b, group)) {
                None => continue,
                Some(x) => match &x.value {
                    Val::Block(g) => g.clone(),
                    Val::Text(_) => return err("bad argument #1 to 'ipairs' (table expected, got string)"),
                },
            };
            if let Some(x) = dstmt(&g, key) {
                found = Some(match &x.value {
                    Val::Text(t) => match lua_tonumber(t.s.as_bytes()) {
                        Some(n) => Define::Num(n),
                        None => Define::Text(t.s.to_string()),
                    },
                    // (a block: `tonumber(v) or v` is the table, which nothing reads as a number)
                    Val::Block(_) => Define::Text("table".into()),
                });
                break;
            }
        }
        self.cache(|c| c.defines.insert(ck, found.clone()))?;
        Ok(found)
    }

    /// `define(group, key, default)` as a number (a text there raises as the Lua's arithmetic)
    pub fn define_num(&self, group: &str, key: &str, default: f64) -> R<f64> {
        match self.define(group, key)? {
            None => Ok(default),
            Some(Define::Num(n)) => Ok(n),
            Some(Define::Text(_)) => err("attempt to perform arithmetic on a string value"),
        }
    }

    /// a game rule (common/game_rules: a trigger block) with this and from; true without one
    pub fn rule(&self, name: &str, this: Lv, from: Lv) -> R<bool> {
        let Some(d) = self.def("common/game_rules", Some(name))? else { return Ok(true) };
        let ctx = self.new_ctx(this, from, d.file.clone())?;
        self.sx.eval_trigger(&d.block, &ctx, &[])
    }

    /// `eval.new_ctx(this, from, nil, file)`
    pub fn new_ctx(&self, this: Lv, from: Lv, file: Lv) -> R<Ctx> {
        let f: Function = self.sx.m.raw_get("new_ctx")?;
        let t: Table = f.call((this, from, Lv::Nil, file))?;
        Ok(Ctx::from_lua(t))
    }

    /// `eval.value(v, ctx, e)` of a block value (the walker's when script.core is on)
    pub fn block_value(&self, v: &Val, ctx: &Ctx) -> R<f64> {
        if self.sx.core_on.get() {
            return self.sx.value(v, ctx, None);
        }
        let Val::Block(b) = v else { return err("block_value of a text") };
        let f: Function = self.sx.m.raw_get("value")?;
        lnum(&f.call::<Lv>((self.sx.lh(&b.lua)?, self.sx.twin(ctx)?, Lv::Nil))?)
    }

    // --- E (engine/interface) ------------------------------------------------------------------

    /// `E.modifier(kind, id, name)` as a number (0 without it)
    pub fn modifier(&self, kind: &str, id: f64, name: &str) -> R<f64> {
        match self.sx.e_fn("modifier")? {
            Some(f) => Ok(crate::script::core::tonumber(&f.call::<Lv>((kind, id, name))?).unwrap_or(0.0)),
            None => Ok(0.0),
        }
    }

    /// `E.colonies(cid)`
    pub fn colonies(&self, cid: f64) -> R<Vec<f64>> {
        ids_of(&self.sx.e_call("colonies", cid)?)
    }

    // --- empire.lua's helpers -----------------------------------------------------------------

    /// a planet's owner (its `owner`; none: nil)
    pub fn planet_owner(&self, pid: Option<f64>) -> Option<f64> {
        let p = self.obj("planet", pid)?;
        self.fnum(Some(p), "owner").filter(|&o| o != NO_ID)
    }

    /// a colony's owner: its planet's, or for a colony carried by a ship (4.6 arks) the ship's
    /// fleet's (`world.colony_owner`)
    pub fn colony_owner(&self, cid: f64) -> R<Option<f64>> {
        if let Some(p) = self.index("colony_planet", cid)? {
            return Ok(self.planet_owner(Some(p)));
        }
        let lw = self.lw()?;
        if let Lv::Function(f) = lw.get::<Lv>("colony_owner")? {
            let o = id_value(&f.call::<Lv>(cid)?);
            return Ok(o.filter(|&o| o != NO_ID));
        }
        Ok(None)
    }

    /// `country_of(sc)`: the country a scope belongs to
    pub fn country_of(&self, sc: Option<&Scope>) -> R<Option<f64>> {
        let Some(sc) = sc else { return Ok(None) };
        if sc.is_none() {
            return Ok(None);
        }
        let kind = self.kind(sc);
        let id = self.nid(sc);
        match &*kind {
            "country" => return Ok(id),
            "planet" => return Ok(self.planet_owner(id)),
            "colony" => return match id {
                Some(id) => self.colony_owner(id),
                None => Ok(None),
            },
            "leader" => {
                if let Some(c) = self.fnum(self.obj("leader", id), "country") {
                    return Ok(Some(c));
                }
            }
            "pop_group" => {
                if let Some(col) = self.fnum(self.obj("pop_groups", id), "planet") {
                    return self.colony_owner(col);
                }
            }
            _ => {}
        }
        if let Some(f) = self.sx.e_fn("owner_of")? {
            let (k, i) = self.sx.kind_id(sc)?;
            if let Some(o) = id_value(&f.call::<Lv>((k, i))?) {
                return Ok(Some(o));
            }
        }
        Ok(None)
    }

    /// `country(sc)`: the country's block
    pub fn country(&self, sc: Option<&Scope>) -> R<Option<Block>> {
        Ok(self.obj("country", self.country_of(sc)?))
    }

    pub fn gov(&self, c: Option<Block>) -> Option<Block> {
        self.fblock(c, "government")
    }

    /// `field(c, "government")` as the Lua has it (`type(gov(c)) ~= "table"`)
    pub fn gov_value(&self, c: Option<Block>) -> Option<W> {
        self.field(c, "government")
    }

    /// The pop groups of a scope: a pop group; a planet's; a country's (its planets'); a pop
    /// faction's; a sector's (its systems' planets of its owner).
    pub fn pop_groups(&self, sc: &Scope) -> R<Vec<f64>> {
        let kind = self.kind(sc);
        let id = self.nid(sc);
        let mut out = Vec::new();
        match &*kind {
            "pop_group" => {
                // (out[1] = sc.id: a text id too, which matches no object)
                if let Some(id) = id {
                    out.push(id);
                }
            }
            "planet" => {
                if let Some(id) = id {
                    out = self.pop_groups_of(id)?;
                }
            }
            "country" => {
                if let Some(id) = id {
                    for p in self.colonies(id)? {
                        out.extend(self.pop_groups_of(p)?);
                    }
                }
            }
            "pop_faction" => {
                out = self.list_ids(self.obj("pop_factions", id), "pop_groups");
            }
            "sector" => {
                let s = self.obj("sector", id);
                let systems = self.list(s, "systems");
                let owner = self.fnum(s, "owner");
                if self.obj("country", owner).is_some() {
                    for p in self.colonies(owner.unwrap_or(f64::NAN))? {
                        let pl = self.obj("planet", Some(p));
                        let Some(coord) = self.field(pl, "coordinate") else { continue };
                        let Some(coord) = coord.block() else {
                            return err("attempt to index a non-block value (a world block)");
                        };
                        let origin = self.tostr(self.w.field(coord, "origin")).unwrap_or_else(|| "nil".into());
                        if systems.iter().any(|s| *s == origin) {
                            out.extend(self.pop_groups_of(p)?);
                        }
                    }
                }
            }
            _ => {}
        }
        Ok(out)
    }

    pub fn group(&self, g: f64) -> Option<Block> {
        self.obj("pop_groups", Some(g))
    }

    pub fn group_size(&self, g: f64) -> f64 {
        self.num(self.group(g), "size")
    }

    pub fn group_species(&self, g: f64) -> Option<f64> {
        let key = self.fblock(self.group(g), "key")?;
        self.fnum(Some(key), "species")
    }

    pub fn group_category(&self, g: f64) -> Option<String> {
        let key = self.fblock(self.group(g), "key")?;
        self.fu(Some(key), "category")
    }

    /// a pop group's colony (its `planet` field holds the colony id), planet and owner
    pub fn group_colony(&self, g: f64) -> Option<f64> {
        self.fnum(self.group(g), "planet")
    }

    pub fn group_planet(&self, g: f64) -> R<Option<f64>> {
        let Some(col) = self.group_colony(g) else { return Ok(None) };
        Ok(Some(self.index("colony_planet", col)?.unwrap_or(col)))
    }

    pub fn group_owner(&self, g: f64) -> R<Option<f64>> {
        Ok(self.planet_owner(self.group_planet(g)?))
    }

    /// The species of a scope (E.species_of: a pop group's, a leader's, an army's, a country's
    /// founder species, a species itself).
    pub fn species_of(&self, sc: Option<&Scope>) -> R<Option<f64>> {
        let Some(sc) = sc else { return Ok(None) };
        if sc.is_none() {
            return Ok(None);
        }
        if self.is(sc, "species") {
            return Ok(self.nid(sc));
        }
        match self.sx.e_fn("species_of")? {
            Some(f) => {
                let (k, i) = self.sx.kind_id(sc)?;
                Ok(id_value(&f.call::<Lv>((k, i))?))
            }
            None => Ok(None),
        }
    }

    pub fn species(&self, sid: Option<f64>) -> Option<Block> {
        self.obj("species", sid)
    }

    pub fn base_of(&self, sid: f64) -> Option<f64> {
        let s = self.species(Some(sid))?;
        Some(self.fnum(Some(s), "base_ref").unwrap_or(sid))
    }

    pub fn species_traits(&self, sid: f64) -> Vec<String> {
        let traits = self.fblock(self.species(Some(sid)), "traits");
        self.field_texts(traits, "trait")
    }

    pub fn class_archetype(&self, class: Option<&str>) -> R<String> {
        let b = self.def_block("common/species_classes", class)?;
        Ok(dtext(b.as_deref(), "archetype").map(unq).unwrap_or_else(|| "BIOLOGICAL".into()))
    }

    pub fn archetype_of(&self, sid: f64) -> R<String> {
        let class = self.fu(self.species(Some(sid)), "class");
        self.class_archetype(class.as_deref())
    }

    pub fn robotic_archetype(&self, a: &str) -> R<bool> {
        let b = self.def_block("common/species_archetypes", Some(a))?;
        Ok(b.is_some() && dtext(b.as_deref(), "robotic") == Some("yes"))
    }

    pub fn trait_def(&self, key: &str) -> R<Option<Def>> {
        self.def("common/traits", Some(key))
    }

    /// a trait's cost (a number; a scripted cost evaluated in the country's scope)
    pub fn trait_cost(&self, key: &str, cid: Option<f64>) -> R<f64> {
        let Some(d) = self.trait_def(key)? else { return Ok(0.0) };
        let Some(x) = dstmt(&d.block, "cost") else { return Ok(0.0) };
        match &x.value {
            Val::Text(t) => Ok(lua_tonumber(t.s.as_bytes()).unwrap_or(0.0)),
            Val::Block(_) => {
                let Some(cid) = cid else { return Ok(0.0) };
                // (pcall: an error is a cost of 0)
                let ctx = self.new_ctx(self.country_value(Some(cid))?, Lv::Nil, d.file.clone())?;
                Ok(self.block_value(&x.value, &ctx).unwrap_or(0.0))
            }
        }
    }

    pub fn owned_leaders(&self, c: Option<Block>) -> Vec<f64> {
        self.list_ids(c, "owned_leaders")
    }

    pub fn pool_leaders(&self, c: Option<Block>) -> Vec<f64> {
        let v = self.path(c, &["modules", "standard_leader_module", "leaders"]);
        self.list_of(v).iter().filter_map(|t| lua_tonumber(t.as_bytes())).collect()
    }

    pub fn leader(&self, id: Option<f64>) -> Option<Block> {
        self.obj("leader", id)
    }

    pub fn leader_traits(&self, l: Option<Block>) -> Vec<String> {
        self.field_texts(l, "traits")
    }

    /// the species rights entry of a species in a country (standard_species_rights_module: the
    /// species' own entry, the primary's, else the default)
    pub fn rights_entry(&self, cid: f64, sid: Option<f64>) -> Option<Block> {
        let c = self.obj("country", Some(cid));
        let m = self.path(c, &["modules", "standard_species_rights_module"])?.block()?;
        if let Some(primary) = self.fblock(Some(m), "primary") {
            if self.fnum(Some(primary), "species_index") == sid {
                return Some(primary);
            }
        }
        for b in self.blocks_of(self.field(Some(m), "species_rights")) {
            if self.fnum(Some(b), "species_index") == sid {
                return Some(b);
            }
        }
        self.fblock(Some(m), "default")
    }

    /// the ethics of a country (ethos.ethics)
    pub fn country_ethics(&self, c: Option<Block>) -> Vec<String> {
        self.list_of(self.path(c, &["ethos", "ethics"])).iter().map(|t| unq(t)).collect()
    }

    /// the ethics of a pop group with their pops
    pub fn group_ethics(&self, g: f64) -> Vec<(String, f64)> {
        let o = self.group(g);
        let names = self.list_of(self.path(o, &["ethos", "ethics"]));
        let pops = self.list_of(self.path(o, &["ethos", "pops"]));
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (unq(n), pops.get(i).and_then(|p| lua_tonumber(p.as_bytes())).unwrap_or(0.0)))
            .collect()
    }

    pub fn councils(&self, c: Option<Block>) -> Vec<Block> {
        let ids = self.list_ids(self.gov(c), "council_positions");
        ids.into_iter().filter_map(|k| self.obj("council_positions", Some(k))).collect()
    }

    /// the species traits (common/traits without leader_class), sorted by key
    pub fn all_species_traits(&self) -> R<Rc<Vec<String>>> {
        if let Some(v) = self.cache(|c| c.species_traits.clone())? {
            return Ok(v);
        }
        let folder: Function = self.sx.module("engine.defs")?.get("folder")?;
        let t: Table = folder.call("common/traits")?;
        let mut keys = Vec::new();
        for pair in t.pairs::<Lv, Lv>() {
            let (k, d) = pair?;
            let Lv::String(k) = k else { continue };
            let Lv::Table(d) = d else { return err("attempt to index local 'd'") };
            let leader = match d.get::<Lv>("block")? {
                Lv::Table(b) => dhas(Some(&*self.sx.block(&b)?), "leader_class"),
                _ => false,
            };
            if !leader {
                keys.push(k.to_string_lossy().to_string());
            }
        }
        keys.sort();
        let keys = Rc::new(keys);
        self.cache(|c| c.species_traits = Some(keys.clone()))?;
        Ok(keys)
    }

    /// The species of a scope's pops (CCountry::_ListSpecies @23c35b0, CColony::ListSpecies
    /// @28a50a0 [V]): exact (each sub-species) or one per base species, the first sub-species met
    /// standing for it; a country's: every pop group of its planets, a size 0 one and
    /// pre-sapients too; a planet's: the species with pops there
    pub fn scope_species(&self, sc: &Scope, by_base: bool) -> R<Vec<Scope>> {
        let groups = if self.is(sc, "ship") || self.is(sc, "fleet") { Vec::new() } else { self.pop_groups(sc)? };
        let every = self.is(sc, "country");
        let mut out = Vec::new();
        let mut seen: Vec<f64> = Vec::new();
        for g in groups {
            let Some(s) = self.group_species(g) else { continue };
            if self.species(Some(s)).is_none() || !(every || self.group_size(g) > 0.0) {
                continue;
            }
            let k = if by_base { self.base_of(s) } else { Some(s) };
            if let Some(k) = k {
                if !seen.contains(&k) {
                    seen.push(k);
                    out.push(self.s("species", s)?);
                }
            }
        }
        Ok(out)
    }

    /// `target(x, ctx)`: the scope a statement's text names, or None
    pub fn target(&self, x: Option<&Stmt>, ctx: &Ctx) -> R<Option<Scope>> {
        let Some(x) = x else { return Ok(None) };
        let Some(t) = x.value.text() else { return Ok(None) };
        let (found, sc) = self.sx.eval_resolve(t, ctx, x)?;
        Ok(if found { sc.filter(|s| !s.is_none()) } else { None })
    }

    /// eval.value(e.value, ctx, e)
    pub fn value(&self, e: &Stmt, ctx: &Ctx) -> R<f64> {
        self.sx.eval_value(e, ctx)
    }

    /// `compare(v, x.op, eval.value(x.value, ctx, x))`
    pub fn cmp(&self, v: f64, x: &Stmt, ctx: &Ctx) -> R<bool> {
        let b = self.value(x, ctx)?;
        Ok(x.op.compare(v, b))
    }

    /// `compare_value(v, e, ctx)`: `<trigger> <op> <value>`, or `<trigger> = { value <op> n }`
    pub fn compare_value(&self, v: Option<f64>, e: &Stmt, ctx: &Ctx) -> R<bool> {
        let Some(v) = v else { return Ok(false) };
        if e.value.text().is_some() {
            return self.cmp(v, e, ctx);
        }
        match param(e, "value") {
            Some(x) => self.cmp(v, x, ctx),
            None => Ok(false),
        }
    }
}

/// days since 1.1.1 of a "y.m.d" date (360-day years)
pub(super) fn days_of(d: &str) -> Option<f64> {
    let s: String = d.chars().filter(|&c| c != '"').collect();
    let b = s.as_bytes();
    let mut i = 0;
    let neg = b.first() == Some(&b'-');
    if neg {
        i = 1;
    }
    let digits = |from: usize| -> usize {
        let mut j = from;
        while j < b.len() && b[j].is_ascii_digit() {
            j += 1;
        }
        j
    };
    let ye = digits(i);
    if ye == i || b.get(ye) != Some(&b'.') {
        return None;
    }
    let me = digits(ye + 1);
    if me == ye + 1 || b.get(me) != Some(&b'.') {
        return None;
    }
    let de = digits(me + 1);
    if de == me + 1 {
        return None;
    }
    let y: f64 = s[i..ye].parse::<f64>().ok()? * if neg { -1.0 } else { 1.0 };
    let m: f64 = s[ye + 1..me].parse().ok()?;
    let dd: f64 = s[me + 1..de].parse().ok()?;
    Some((y * 12.0 + m - 1.0) * 30.0 + dd - 1.0)
}

/// A Lua value as an id (`tonumber`), None for nil / false.
pub(super) fn id_value(v: &Lv) -> Option<f64> {
    if truthy(v) {
        crate::script::core::tonumber(v)
    } else {
        None
    }
}

/// A Lua array of ids (ipairs; the non-numbers skipped as `out[#out + 1] = x` would keep them,
/// but every caller only takes the numbers)
pub(super) fn ids_of(v: &Lv) -> R<Vec<f64>> {
    match v {
        Lv::Table(t) => {
            let mut out = Vec::new();
            for i in 1.. {
                let x: Lv = t.raw_get(i)?;
                if x.is_nil() {
                    break;
                }
                if let Some(n) = crate::script::core::tonumber(&x) {
                    out.push(n);
                }
            }
            Ok(out)
        }
        Lv::Nil => Ok(Vec::new()),
        other => err(format!("bad argument #1 to 'ipairs' (table expected, got {})", other.type_name())),
    }
}

/// `sc.kind` of a list's or link's scope (the Lua indexes it)
fn need(sc: Option<&Scope>) -> R<&Scope> {
    match sc {
        Some(s) => Ok(s),
        None => err("attempt to index local 'sc' (a nil value)"),
    }
}

// ---------------------------------------------------------------------------------------------
// lists (iterators: any_ / every_ / random_ / ordered_ / count_)

fn lists(b: &mut Builder) {
    // existing_species_traits (no scope): every species trait
    b.list("existing_species_traits", |sx, _, _| {
        let x = Ex::new(sx)?;
        let keys = x.all_species_traits()?;
        keys.iter().map(|k| x.s_text("trait", k)).collect()
    });
    // owned_pop_species: the species of the country's pop groups, each once (exact species)
    b.list("owned_pop_species", |sx, sc, _| {
        let sc = need(sc)?;
        if !sx.kind_is(sc, "country") {
            return Ok(Vec::new());
        }
        let x = Ex::synced(sx)?;
        let mut out = Vec::new();
        let mut seen: Vec<f64> = Vec::new();
        for g in x.pop_groups(sc)? {
            if let Some(s) = x.group_species(g) {
                if !seen.contains(&s) && x.group_size(g) > 0.0 {
                    seen.push(s);
                    out.push(x.s("species", s)?);
                }
            }
        }
        Ok(out)
    });
    // pool_leader: the country's recruitable leaders
    b.list("pool_leader", |sx, sc, _| {
        let sc = need(sc)?;
        if !sx.kind_is(sc, "country") {
            return Ok(Vec::new());
        }
        let x = Ex::synced(sx)?;
        let ids = x.pool_leaders(x.obj("country", x.nid(sc)));
        x.scopes("leader", &ids)
    });
    // trait_of_species: the scope's species' traits
    b.list("trait_of_species", |sx, sc, _| {
        let x = Ex::new(sx)?;
        let Some(sid) = x.species_of(sc)? else { return Ok(Vec::new()) };
        sx.sync()?;
        x.species_traits(sid).iter().map(|t| x.s_text("trait", t)).collect()
    });
    // trait_available_for_species: the species traits the species has not, allowed for its
    // archetype (allowed_archetypes) [I: the DLC lock not read]
    b.list("trait_available_for_species", |sx, sc, _| {
        let x = Ex::new(sx)?;
        let Some(sid) = x.species_of(sc)? else { return Ok(Vec::new()) };
        sx.sync()?;
        let have = x.species_traits(sid);
        let arch = x.archetype_of(sid)?;
        let mut out = Vec::new();
        for k in x.all_species_traits()?.iter() {
            if have.contains(k) {
                continue;
            }
            let d = x.trait_def(k)?;
            let allowed = x.tokens(dblock(d.as_ref().map(|d| &*d.block), "allowed_archetypes").map(|b| &**b))?;
            if allowed.is_empty() || allowed.contains(&arch) {
                out.push(x.s_text("trait", k)?);
            }
        }
        Ok(out)
    });
    b.list("exact_species", |sx, sc, _| {
        sx.sync()?;
        let sc = need(sc)?;
        Ex::new(sx)?.scope_species(sc, false)
    });
    b.list("species", |sx, sc, _| {
        sx.sync()?;
        let sc = need(sc)?;
        Ex::new(sx)?.scope_species(sc, true)
    });
}

// ---------------------------------------------------------------------------------------------
// scope links

/// the species growing, assembling, declining on a planet (the colony's growth: its pop groups'
/// last month growth) [I: the colony's growth species fields not in the save]
fn growth_species(sx: &Sx, cur: Option<&Scope>, which: u8) -> R<Option<Scope>> {
    sx.sync()?;
    let x = Ex::new(sx)?;
    let cur = need(cur)?;
    let Some(pid) = x.id_if(cur, "planet") else { return Ok(None) };
    let mut best: Option<f64> = None;
    let mut bv: Option<f64> = None;
    for g in x.pop_groups_of(pid)? {
        let s = x.group_species(g);
        let robo = match s {
            Some(s) => x.robotic_archetype(&x.archetype_of(s)?)?,
            None => false,
        };
        let v = x.num(x.group(g), "last_month_growth");
        let fits = match which {
            0 => v > 0.0 && !robo,
            1 => v > 0.0 && robo,
            _ => v < 0.0,
        };
        if fits && bv.is_none_or(|b| v.abs() > b) {
            best = s;
            bv = Some(v.abs());
        }
    }
    best.map(|s| x.s("species", s)).transpose()
}

/// last_created_leader / last_created_species / last_created_pop_faction: the object the script's
/// last create_* made (its handle in the context), else the last one made anywhere in the game
/// (the save's last_created_leader, last_created_species_ref) [V save keys]
fn last_created(sx: &Sx, ctx: &Ctx, kind: &str, meta_key: &str) -> R<Option<Scope>> {
    let created = sx.field(ctx, F::Created)?;
    let h = match &created {
        Lv::Table(t) => t.get::<Lv>(kind)?,
        Lv::Nil | Lv::Boolean(false) => Lv::Nil,
        other => return err(format!("attempt to index field 'created' (a {} value)", other.type_name())),
    };
    let x = Ex::new(sx)?;
    let id = if truthy(&h) {
        sx.sync()?;
        id_value(&sx.e_call("resolve", h)?)
    } else {
        crate::script::core::tonumber(&x.meta(meta_key)?)
    };
    let store = if kind == "pop_faction" { "pop_factions" } else { kind };
    if x.obj(store, id).is_some() {
        return Ok(Some(x.s(kind, id.unwrap_or(f64::NAN))?));
    }
    Ok(None)
}

fn links(b: &mut Builder) {
    // a country's (or the object's owner's) heir: the government's heir [I: government.heir]
    b.link("heir", |sx, cur, _| {
        let x = Ex::new(sx)?;
        let c = x.country(cur)?;
        let h = x.fnum(x.gov(c), "heir").or_else(|| x.fnum(c, "heir"));
        Ok(match h {
            Some(h) if x.leader(Some(h)).is_some() => Some(x.s("leader", h)?),
            _ => None,
        })
    });
    // built_species: a country's built_species_ref
    b.link("built_species", |sx, cur, _| {
        let x = Ex::new(sx)?;
        let cur = need(cur)?;
        let Some(id) = x.id_if(cur, "country").or(if x.is(cur, "country") { Some(f64::NAN) } else { None }) else {
            return Ok(None);
        };
        let s = x.fnum(x.obj("country", Some(id)), "built_species_ref");
        Ok(match s {
            Some(s) if x.species(Some(s)).is_some() => Some(x.s("species", s)?),
            _ => None,
        })
    });
    // creator: a leader's country of origin (`creator`)
    b.link("creator", |sx, cur, _| {
        let x = Ex::new(sx)?;
        let cur = need(cur)?;
        if !x.is(cur, "leader") {
            return Ok(None);
        }
        let c = x.fnum(x.leader(x.nid(cur)), "creator");
        Ok(match c {
            Some(c) if x.obj("country", Some(c)).is_some() => Some(x.s("country", c)?),
            _ => None,
        })
    });
    // pop_faction: a pop group's faction (its `factions`' first), a leader's (the faction it
    // leads), a faction itself
    b.link("pop_faction", |sx, cur, _| {
        let x = Ex::new(sx)?;
        let cur = need(cur)?;
        if x.is(cur, "pop_faction") {
            return Ok(Some(cur.clone()));
        }
        if x.is(cur, "pop_group") {
            let first = x.list(x.group(x.nid(cur).unwrap_or(f64::NAN)), "factions").into_iter().next();
            return match first {
                // (S("pop_faction", tonumber(f)): a text that is no number would make a scope
                // without an id)
                Some(f) => Ok(Some(x.sx.sc("pop_faction", &lua_tonumber(f.as_bytes()).map_or(Lv::Nil, Lv::Number))?)),
                None => Ok(None),
            };
        }
        if x.is(cur, "leader") {
            let id = x.nid(cur);
            for fid in x.w.all("pop_factions") {
                if x.fnum(x.obj("pop_factions", Some(fid as f64)), "leader") == id && id.is_some() {
                    return Ok(Some(x.s("pop_faction", fid as f64)?));
                }
            }
        }
        Ok(None)
    });
    b.link("growing_species", |sx, cur, _| growth_species(sx, cur, 0));
    b.link("assembling_species", |sx, cur, _| growth_species(sx, cur, 1));
    b.link("declining_species", |sx, cur, _| growth_species(sx, cur, 2));
    // unhappiest_pop: the pop group of the scope with the lowest happiness
    b.link("unhappiest_pop", |sx, cur, _| {
        sx.sync()?;
        let x = Ex::new(sx)?;
        let cur = need(cur)?;
        let mut best: Option<f64> = None;
        let mut bv: Option<f64> = None;
        for g in x.pop_groups(cur)? {
            let h = x.fnum(x.group(g), "happiness");
            if let Some(h) = h {
                if x.group_size(g) > 0.0 && bv.is_none_or(|b| h < b) {
                    best = Some(g);
                    bv = Some(h);
                }
            }
        }
        best.map(|g| x.s("pop_group", g)).transpose()
    });
    b.link("last_created_leader", |sx, _, ctx| last_created(sx, ctx, "leader", "last_created_leader"));
    b.link("last_created_species", |sx, _, ctx| last_created(sx, ctx, "species", "last_created_species_ref"));
    b.link("last_created_pop_faction", |sx, _, ctx| last_created(sx, ctx, "pop_faction", "last_created_pop_faction"));
}

// ---------------------------------------------------------------------------------------------
// setup: the created kinds, and empire B's Lua with its helpers

/// The registry key of the helpers table (`H`) empire B's Lua shares.
pub(super) const H_KEY: &str = "simscript.empire.H";

fn setup(sx: &Sx) -> R<()> {
    // last_created_species / last_created_pop_faction: the kinds create_* hands to ctx.created
    for k in ["pop_faction", "species"] {
        if !truthy(&sx.created_kind.raw_get::<Lv>(k)?) {
            sx.created_kind.raw_set(k, k)?;
        }
    }
    let lua = sx.lua()?;
    let require: Function = lua.globals().get("require")?;
    let shared: Function = require.call("simscript.handlers.empire_shared")?;
    let h: Table = shared.call(sx.m.clone())?;
    lua.set_named_registry_value(H_KEY, h.clone())?;
    for m in ["empire_effects", "empire_pops", "empire_leaders", "empire_species"] {
        let f: Function = require.call(format!("simscript.handlers.{m}"))?;
        f.call::<()>((sx.m.clone(), h.clone()))?;
    }
    Ok(())
}

/// `H[key]` of empire B's helpers (nil before the area's setup)
pub(super) fn shared(sx: &Sx, key: &str) -> R<Lv> {
    match sx.lua()?.named_registry_value::<Lv>(H_KEY)? {
        Lv::Table(h) => h.get(key),
        _ => Ok(Lv::Nil),
    }
}

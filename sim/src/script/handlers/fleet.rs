//! The fleets', ships', armies', designs' and combat's keywords (`simscript/handlers/fleet.lua`
//! and `fleet_actions.lua`, the script coverage package `fleet`, docs/script_coverage.md): their
//! iterator lists, scope links, triggers and effects. Each follows the game's documentation
//! (script_documentation 4.5.2) and, where marked [V], the class in the 4.5.2 Linux binary; [I]
//! marks what is inferred from the documentation and the save's fields. The world is the save's:
//! `fleet`, `ships`, `army`, `ship_design`, `ground_combat` (engine.fleets.armies), `colony`
//! (`army`, `carrier`), `planets` (`shipclass_orbital_station`, `orbital_defence`, `orbit`), the
//! country's `owned_armies`, `ship_design_collection`, `fleets_manager`.
//!
//! Scopes: a design is `ship_design` (the scope the checker names `design` too); a growth stage is
//! `ship_growth_stage` with the id "<design>/<stage>".
//!
//! Here: the helpers every part shares. `lists.rs`: the lists and scope links; `triggers.rs`;
//! `effects.rs`; `create.rs` (the effects that make or change fleets, ships, armies and designs);
//! `actions.rs` (`fleet_actions.lua`). The engine modules they call (`engine.fleets.*`,
//! `engine.script.runtime`, `engine.defs`, ...) are still Lua.

mod actions;
mod create;
mod effects;
mod lists;
mod triggers;

use std::collections::HashMap;
use std::rc::Rc;

use mlua::{FromLuaMulti, Function, IntoLuaMulti, Table, Value as Lv};

use crate::script::core::{err, tonumber, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Stmt, Val};
use crate::world::text::{format_f5, number_text};
use crate::world::{lua_tonumber, lua_tostring, Block, Token, Value, World};

/// The area `fleet` (fleet.lua with fleet_triggers.lua, fleet_effects.lua, fleet_create.lua).
pub fn register(b: &mut Builder) {
    lists::register(b);
    triggers::register(b);
    effects::register(b);
    create::register(b);
}

/// The area `fleet_actions`.
pub fn register_actions(b: &mut Builder) {
    actions::register(b);
}

/// The save's "no object" id.
const NO_ID: f64 = 4294967295.0;

/// A block the Lua built in tables and then gave to the world: its tokens are text.
enum Node {
    Text(String, bool),
    Block(Entries),
    /// a block of the store, copied with all in it
    Copy(Block),
}

/// The `key = value` entries of such a block.
type Entries = Vec<(String, Node)>;

fn entry(key: &str, value: Node) -> (String, Node) {
    (key.to_string(), value)
}

fn tx(text: impl Into<String>) -> Node {
    Node::Text(text.into(), false)
}

fn quoted(text: impl Into<String>) -> Node {
    Node::Text(text.into(), true)
}

fn nx(n: f64) -> Node {
    Node::Text(number_text(n), false)
}

/// What the Lua modules kept in upvalues, one per Lua state.
#[derive(Default)]
struct Cache {
    /// distance_to_core_percent: the farthest system's distance from the centre
    rim: Option<f64>,
    /// create_smaller_size_creature_in_fleet: a global design's name -> the design that upgrades
    /// to it
    upgrades_from: Option<Rc<HashMap<String, String>>>,
}

/// A handler's view: the walker and the world.
struct Fx<'a> {
    sx: &'a Sx,
    w: Rc<World>,
}

/// `p.name`: the last `name = ...` statement of a block value (`F.params(e)[name]`).
fn param<'v>(v: &'v Val, name: &str) -> Option<&'v Stmt> {
    v.block()?.stmts.iter().rev().find(|x| &*x.lk == name).map(|x| &**x)
}

/// `yes(e)`: e.value.text ~= "no"
fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// `unq(text)`: the quotes taken out
fn unq(t: &str) -> String {
    t.replace('"', "")
}

/// `unq(e.value.text)`
fn word(e: &Stmt) -> Option<String> {
    e.value.text().map(unq)
}

/// `text_of(x)`: `x and x.value and x.value.text and unq(x.value.text)`
fn text_of(x: Option<&Stmt>) -> Option<String> {
    x.and_then(word)
}

/// A Lua list of ids (ipairs).
fn lua_ids(v: Lv) -> R<Vec<f64>> {
    let Lv::Table(t) = v else {
        return err(format!("bad argument #1 to 'ipairs' (table expected, got {})", v.type_name()));
    };
    let mut out = Vec::new();
    for i in 1.. {
        let x: Lv = t.raw_get(i)?;
        match tonumber(&x) {
            Some(n) => out.push(n),
            None => break,
        }
    }
    Ok(out)
}

/// A Lua id, or None for nil / false.
fn lua_id(v: &Lv) -> Option<f64> {
    if truthy(v) {
        tonumber(v)
    } else {
        None
    }
}

impl<'a> Fx<'a> {
    fn new(sx: &'a Sx) -> R<Fx<'a>> {
        Ok(Fx { sx, w: sx.world()? })
    }

    /// sync(), then the view
    fn synced(sx: &'a Sx) -> R<Fx<'a>> {
        sx.sync()?;
        Fx::new(sx)
    }

    fn cache<T>(&self, f: impl FnOnce(&mut Cache) -> T) -> R<T> {
        let lua = self.sx.lua()?;
        if lua.app_data_ref::<Cache>().is_none() {
            lua.set_app_data(Cache::default());
        }
        let mut c = lua.app_data_mut::<Cache>().expect("the fleet cache");
        Ok(f(&mut c))
    }

    // --- the Lua that remains ---------------------------------------------------------------

    /// require(name)
    fn module(&self, name: &str) -> R<Table> {
        self.sx.lua()?.globals().get::<Function>("require")?.call(name)
    }

    /// require(module)[name](args)
    fn call<T: FromLuaMulti>(&self, module: &str, name: &str, args: impl IntoLuaMulti) -> R<T> {
        self.module(module)?.get::<Function>(name)?.call(args)
    }

    /// engine.script.runtime's function
    fn rt<T: FromLuaMulti>(&self, name: &str, args: impl IntoLuaMulti) -> R<T> {
        self.call("engine.script.runtime", name, args)
    }

    /// `world.<map>[key]` of engine.world's indexes (fleet_owner, planet_colony, ...)
    fn world_map(&self, map: &str, key: f64) -> R<Option<f64>> {
        match self.module("engine.world")?.get::<Lv>(map)? {
            Lv::Table(t) => Ok(lua_id(&t.raw_get::<Lv>(key)?)),
            _ => Ok(None),
        }
    }

    /// `eval.today and eval.today() or 0`
    fn today(&self) -> R<f64> {
        match self.sx.m.raw_get::<Lv>("today")? {
            Lv::Function(f) => Ok(lua_id(&f.call::<Lv>(())?).unwrap_or(0.0)),
            _ => Ok(0.0),
        }
    }

    // --- definitions (engine.defs) ------------------------------------------------------------

    /// `defs.get(folder, name).block`
    fn def_block(&self, folder: &str, name: &str) -> R<Option<Table>> {
        match self.call::<Lv>("engine.defs", "get", (folder, name))? {
            Lv::Table(d) => Ok(match d.get::<Lv>("block")? {
                Lv::Table(b) => Some(b),
                _ => None,
            }),
            _ => Ok(None),
        }
    }

    /// `defs.field(block, key)`
    fn def_field(&self, block: &Table, key: &str) -> R<Lv> {
        self.call("engine.defs", "field", (block, key))
    }

    /// `defs.field(block, key) == text`
    fn def_is(&self, block: &Table, key: &str, text: &str) -> R<bool> {
        Ok(matches!(self.def_field(block, key)?, Lv::String(s) if s.as_bytes() == text.as_bytes()))
    }

    /// `size and defs.get("common/ship_sizes", size).block`
    fn size_def(&self, size: Option<&str>) -> R<Option<Table>> {
        match size {
            Some(s) => self.def_block("common/ship_sizes", s),
            None => Ok(None),
        }
    }

    /// size_number(size, key): a ship size's number, an `@variable` through
    /// engine.fleets.create.number
    fn size_number(&self, size: Option<&str>, key: &str) -> R<Option<f64>> {
        let Some(b) = self.size_def(size)? else { return Ok(None) };
        let v = self.def_field(&b, key)?;
        if let Some(n) = tonumber(&v) {
            return Ok(Some(n));
        }
        let Lv::String(text) = v else { return Ok(None) };
        let create = self.module("engine.fleets.create")?;
        let Lv::Function(number) = create.get::<Lv>("number")? else { return Ok(None) };
        let d: Lv = self.call("engine.defs", "get", ("common/ship_sizes", size))?;
        let file: Lv = match d {
            Lv::Table(d) => d.get("file")?,
            _ => Lv::Nil,
        };
        Ok(lua_id(&number.call::<Lv>((text, file))?))
    }

    // --- world values -------------------------------------------------------------------------

    /// `tonumber(v)`
    fn num(&self, v: Option<Value>) -> Option<f64> {
        match v? {
            Value::Num(n) => Some(n),
            Value::Text(s) => lua_tonumber(self.w.bytes(s)),
            Value::Block(_) => None,
        }
    }

    /// `unq(v)`: tostring(v) without quotes
    fn unq_value(&self, v: Option<Value>) -> Option<String> {
        Some(match v? {
            Value::Num(n) => lua_tostring(n),
            Value::Text(s) => unq(&self.w.str(s)),
            Value::Block(b) => format!("table: {}", b.0),
        })
    }

    fn field(&self, b: Block, key: &str) -> Option<Value> {
        self.w.field(b, key)
    }

    fn field_block(&self, b: Block, key: &str) -> Option<Block> {
        self.w.field(b, key)?.block()
    }

    fn field_num(&self, b: Block, key: &str) -> Option<f64> {
        self.num(self.w.field(b, key))
    }

    /// `ref(v)`: a number that is not the "no object" id
    fn field_ref(&self, b: Block, key: &str) -> Option<f64> {
        self.field_num(b, key).filter(|&n| n != NO_ID)
    }

    fn field_unq(&self, b: Block, key: &str) -> Option<String> {
        self.unq_value(self.w.field(b, key))
    }

    /// `v == "text"`
    fn is_text(&self, v: Option<Value>, text: &str) -> bool {
        matches!(v, Some(Value::Text(s)) if self.w.bytes(s) == text.as_bytes())
    }

    fn path_ref(&self, b: Block, keys: &[&str]) -> Option<f64> {
        self.num(self.w.path(b, keys)).filter(|&n| n != NO_ID)
    }

    /// `world.blocks(v)` when v is a block, else nothing
    fn blocks_of(&self, v: Option<Value>) -> Vec<Block> {
        match v {
            Some(Value::Block(b)) => self.w.blocks(b),
            _ => Vec::new(),
        }
    }

    /// `world.object(kind, id)`
    fn object(&self, kind: &str, id: f64) -> Option<Block> {
        if id >= 0.0 && id.fract() == 0.0 && id <= u32::MAX as f64 {
            self.w.object(kind, id as u32)
        } else {
            None
        }
    }

    fn ship(&self, id: f64) -> Option<Block> {
        self.object("ships", id)
    }
    fn fleet(&self, id: f64) -> Option<Block> {
        self.object("fleet", id)
    }
    fn army(&self, id: f64) -> Option<Block> {
        self.object("army", id)
    }
    fn design(&self, id: f64) -> Option<Block> {
        self.object("ship_design", id)
    }

    // --- scopes -------------------------------------------------------------------------------

    fn scope(&self, kind: &str, id: f64) -> R<Scope> {
        self.sx.sc(kind, &Lv::Number(id))
    }

    /// `sc.kind`
    fn kind(&self, sc: &Scope) -> Rc<str> {
        self.sx.scopes.borrow().get(sc).kind.clone()
    }

    /// `sc.id` as a number (NaN, which matches no object, for any other)
    fn id(&self, sc: &Scope) -> f64 {
        self.sx.scopes.borrow().get(sc).id.num().unwrap_or(f64::NAN)
    }

    fn is(&self, sc: &Scope, kind: &str) -> bool {
        !sc.is_none() && self.sx.kind_is(sc, kind)
    }

    /// `ctx.this` (the Lua indexes it)
    fn this(&self, ctx: &Ctx) -> R<Scope> {
        self.sx.this_some(ctx)
    }

    /// `ctx.this`'s id when it is of that kind
    fn this_of(&self, ctx: &Ctx, kind: &str) -> R<Option<f64>> {
        let sc = self.this(ctx)?;
        Ok(self.is(&sc, kind).then(|| self.id(&sc)))
    }

    /// is_design(sc)
    fn is_design(&self, sc: &Scope) -> bool {
        self.is(sc, "ship_design") || self.is(sc, "design")
    }

    // --- values -------------------------------------------------------------------------------

    /// eval.value(e.value, ctx, e)
    fn value(&self, e: &Stmt, ctx: &Ctx) -> R<f64> {
        self.sx.eval_value(e, ctx)
    }

    /// `p.x and eval.value(p.x.value, ctx, p.x) or default`
    fn value_or(&self, x: Option<&Stmt>, ctx: &Ctx, default: f64) -> R<f64> {
        match x {
            Some(x) => self.value(x, ctx),
            None => Ok(default),
        }
    }

    /// cmp(v, e, ctx)
    fn cmp(&self, v: f64, e: &Stmt, ctx: &Ctx) -> R<bool> {
        let b = self.value(e, ctx)?;
        Ok(e.op.compare(v, b))
    }

    /// The block's first `value <op> x` statement compared with v (block_value).
    fn block_value(&self, e: &Stmt, ctx: &Ctx, v: f64) -> R<bool> {
        let Some(b) = e.value.block() else { return Ok(false) };
        match b.stmts.iter().find(|x| &*x.lk == "value") {
            Some(x) => {
                let to = self.value(x, ctx)?;
                Ok(x.op.compare(v, to))
            }
            None => Ok(false),
        }
    }

    /// target_of(x, ctx): the scope `x = <target>` names, when there is one
    fn target_of(&self, x: Option<&Stmt>, ctx: &Ctx) -> R<Option<Scope>> {
        let Some(x) = x else { return Ok(None) };
        let Some(t) = x.value.text() else { return Ok(None) };
        let (found, sc) = self.sx.eval_resolve(t, ctx, x)?;
        Ok(if found { sc.filter(|s| !s.is_none()) } else { None })
    }

    // --- writes (engine.world's writers) ------------------------------------------------------

    /// `world.set(obj, key, "text")`
    fn set_text(&self, b: Block, key: &str, text: &str) -> R<()> {
        self.w.set(b, key, Token::Text(text)).map_err(crate::world::Error::from)?;
        Ok(())
    }

    /// `world.set(obj, key, number)`
    fn set_num(&self, b: Block, key: &str, n: f64) -> R<()> {
        self.w.set(b, key, Token::Num(n)).map_err(crate::world::Error::from)?;
        Ok(())
    }

    /// `world.set(obj, key, "text", true)`
    fn set_quoted(&self, b: Block, key: &str, text: &str) -> R<()> {
        let ent = self.w.set(b, key, Token::Text(text)).map_err(crate::world::Error::from)?;
        self.w.set_value(ent, Token::Text(text), Some(true)).map_err(crate::world::Error::from)?;
        Ok(())
    }

    /// setn(obj, key, v): the number with the save's five decimals
    fn setn(&self, b: Block, key: &str, v: f64) -> R<()> {
        self.set_text(b, key, &format_f5(v))
    }

    /// getn(obj, key)
    fn getn(&self, b: Block, key: &str) -> f64 {
        self.field_num(b, key).unwrap_or(0.0)
    }

    /// `world.set(to, key, world.field(from, key))` (the Lua writes "nil" for a missing one)
    fn copy_field(&self, from: Block, to: Block, key: &str) -> R<()> {
        match self.field(from, key) {
            Some(Value::Num(n)) => self.set_num(to, key, n),
            Some(Value::Text(t)) => {
                let t = self.w.str(t).into_owned();
                self.set_text(to, key, &t)
            }
            Some(Value::Block(_)) => Ok(()),
            None => self.set_text(to, key, "nil"),
        }
    }

    /// `world.remove_entry(obj, world.entry(obj, key))`: whether there was one
    fn drop_field(&self, b: Block, key: &str) -> bool {
        match self.w.find_entry(b, key) {
            Some(e) => self.w.remove_entry(b, e),
            None => false,
        }
    }

    /// The Lua table's block in the store.
    fn build(&self, entries: &[(String, Node)]) -> R<Block> {
        let b = self.w.new_block(entries.len() as u32).map_err(crate::world::Error::from)?;
        for (key, node) in entries {
            match node {
                Node::Text(t, q) => {
                    self.w.append(b, key, Token::Text(t), *q).map_err(crate::world::Error::from)?;
                }
                Node::Block(inner) => {
                    let child = self.build(inner)?;
                    self.w.append_child(b, key, child)?;
                }
                Node::Copy(from) => {
                    let child = self.copy_block(*from)?;
                    self.w.append_child(b, key, child)?;
                }
            }
        }
        Ok(b)
    }

    /// A store block's copy, its blocks copied too.
    fn copy_block(&self, from: Block) -> R<Block> {
        let entries: Vec<_> = self.w.entries(from).collect();
        let to = self.w.new_block(entries.len() as u32).map_err(crate::world::Error::from)?;
        for e in entries {
            let new = self.w.append_entry(to, e).map_err(crate::world::Error::from)?;
            if let Some(Value::Block(inner)) = self.w.value(e) {
                let child = self.copy_block(inner)?;
                self.w.set_block_at(new, child);
            }
        }
        Ok(to)
    }

    /// `eval.resolve(text, ctx, e)` with whatever the Lua passed as `e`
    fn resolve_with(&self, text: &str, ctx: &Ctx, e: Lv) -> R<(bool, Option<Scope>)> {
        let f: Function = self.sx.m.raw_get("resolve")?;
        let (found, sc): (Lv, Lv) = f.call((text, self.sx.twin(ctx)?, e))?;
        Ok((truthy(&found), self.sx.scope_of(&sc)?))
    }

    /// `world.append(obj, key, <the table>)`
    fn add_block(&self, obj: Block, key: &str, entries: &[(String, Node)]) -> R<Block> {
        let child = self.build(entries)?;
        Ok(self.w.append_child(obj, key, child)?)
    }

    /// The old `key` taken out, the new block at the end.
    fn replace_block(&self, obj: Block, key: &str, entries: &[(String, Node)]) -> R<()> {
        self.drop_field(obj, key);
        self.add_block(obj, key, entries)?;
        Ok(())
    }

    // --- fleets and their parts ---------------------------------------------------------------

    /// A block's ids: `key = { 1 2 3 }` (or one id).
    fn id_list(&self, v: Option<Value>) -> Vec<f64> {
        match v {
            Some(Value::Block(b)) => self.w.list(b).iter().filter_map(|x| lua_tonumber(x.as_bytes())).filter(|&n| n != NO_ID).collect(),
            other => self.num(other).filter(|&n| n != NO_ID).into_iter().collect(),
        }
    }

    /// `id_list(world.field(obj, key))`, nothing without the object
    fn ids_in(&self, obj: Option<Block>, key: &str) -> Vec<f64> {
        match obj {
            Some(o) => self.id_list(self.field(o, key)),
            None => Vec::new(),
        }
    }

    fn fleet_ships(&self, fid: f64) -> Vec<f64> {
        self.ids_in(self.fleet(fid), "ships")
    }

    fn ship_fleet(&self, sid: f64) -> Option<f64> {
        self.field_ref(self.ship(sid)?, "fleet")
    }

    /// The ships a ship or fleet scope stands for (a fleet's all).
    fn ships_of(&self, sc: Option<&Scope>) -> Vec<f64> {
        match sc {
            Some(sc) if self.is(sc, "ship") => {
                let id = self.id(sc);
                self.ship(id).map(|_| id).into_iter().collect()
            }
            Some(sc) if self.is(sc, "fleet") => self.fleet_ships(self.id(sc)),
            _ => Vec::new(),
        }
    }

    /// ships_of(ctx.this)
    fn this_ships(&self, ctx: &Ctx) -> R<Vec<f64>> {
        Ok(self.ships_of(self.sx.this(ctx)?.as_ref()))
    }

    /// The fleet a ship or fleet scope stands for.
    fn fleet_of(&self, sc: Option<&Scope>) -> Option<f64> {
        let sc = sc?;
        if self.is(sc, "fleet") {
            let id = self.id(sc);
            return self.fleet(id).map(|_| id);
        }
        if self.is(sc, "ship") {
            return self.ship_fleet(self.id(sc));
        }
        None
    }

    /// fleet_of(ctx.this)
    fn this_fleet(&self, ctx: &Ctx) -> R<Option<f64>> {
        Ok(self.fleet_of(self.sx.this(ctx)?.as_ref()))
    }

    fn fleet_owner(&self, fid: f64) -> R<Option<f64>> {
        if let Some(o) = self.world_map("fleet_owner", fid)? {
            return Ok(Some(o));
        }
        Ok(lua_id(&self.rt::<Lv>("fleet_owner", fid)?))
    }

    /// A planet, colony or ship colony's colony id (the scope `colony` is a planet or a ship).
    fn colony_of(&self, sc: Option<&Scope>) -> R<Option<f64>> {
        let Some(sc) = sc else { return Ok(None) };
        if self.is(sc, "planet") {
            return self.world_map("planet_colony", self.id(sc));
        }
        if self.is(sc, "colony") {
            return Ok(Some(self.id(sc)));
        }
        if self.is(sc, "ship") {
            if let Lv::Function(f) = self.module("engine.script.runtime")?.get::<Lv>("colony_of")? {
                return Ok(lua_id(&f.call::<Lv>(("ship", self.id(sc)))?));
            }
        }
        Ok(None)
    }

    /// colony_of(ctx.this)
    fn this_colony(&self, ctx: &Ctx) -> R<Option<f64>> {
        let sc = self.sx.this(ctx)?;
        self.colony_of(sc.as_ref())
    }

    fn system_of_fleet(&self, fid: f64) -> Option<f64> {
        self.path_ref(self.fleet(fid)?, &["movement_manager", "coordinate", "origin"])
    }

    /// A fleet's orbitable: kind, id (`movement_manager.orbit.orbitable = { planet | starbase |
    /// megastructure = id }`).
    fn orbitable(&self, fid: f64) -> Option<(&'static str, f64)> {
        let ob = self.w.path(self.fleet(fid)?, &["movement_manager", "orbit", "orbitable"])?.block()?;
        ["planet", "starbase", "megastructure"].into_iter().find_map(|k| self.field_ref(ob, k).map(|id| (k, id)))
    }

    /// `ship_design_collection.ship_design` of a country
    fn owned_designs(&self, country: f64) -> Vec<f64> {
        let col = self.object("country", country).and_then(|c| self.field_block(c, "ship_design_collection"));
        self.ids_in(col, "ship_design")
    }

    /// An orbital station fleet (mining, research and observation stations:
    /// CFleet::IsOrbitalStation [I: the classes the saves give the planets'
    /// `shipclass_orbital_station` fleets]).
    fn is_station(&self, fid: f64) -> bool {
        const STATION: [&str; 3] = ["shipclass_mining_station", "shipclass_research_station", "shipclass_observation_station"];
        self.fleet(fid).and_then(|f| self.field_unq(f, "ship_class")).is_some_and(|c| STATION.contains(&c.as_str()))
    }
}

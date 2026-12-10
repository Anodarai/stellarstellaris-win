//! `simscript/handlers/diplomacy_common.lua`: the helpers the diplomacy handlers share. They read
//! the world through `engine.diplomacy` (still Lua) and the store, and write the save's own fields
//! (the game's WriteMembers names, read in the 4.5.2 Linux binary with the token table), so a save
//! written after an effect has its change.
//!
//! Where the Lua builds a block as a table and gives it to a writer (`r = {}; world.append(r, ...);
//! world.append(rm, "relation", r)`), [`Tree`] builds the same store block: tokens as text, the
//! block exactly as large as its entries (`S.build`).

use std::rc::Rc;

use mlua::{IntoLuaMulti, Table, Value};

use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::scope::{Id, Scope};
use crate::script::tree::{Block as SBlock, Stmt, Val};
use crate::world::{lua_tonumber, lua_tostring, number_text, Block, Token, Value as W, World};

pub const NO_ID: f64 = 4294967295.0;

// ---------------------------------------------------------------------------------------------
// the Lua that remains

/// `engine.diplomacy`
pub fn dmod(sx: &Sx) -> R<Table> {
    sx.module("engine.diplomacy")
}

/// `D[name](args)`
pub fn d(sx: &Sx, name: &str, args: impl IntoLuaMulti) -> R<Value> {
    let f: mlua::Function = dmod(sx)?.get(name)?;
    f.call(args)
}

/// `D[name](args)`, as Lua's truth
pub fn d_is(sx: &Sx, name: &str, args: impl IntoLuaMulti) -> R<bool> {
    Ok(truthy(&d(sx, name, args)?))
}

/// `D[name](args) == true`
pub fn d_true(sx: &Sx, name: &str, args: impl IntoLuaMulti) -> R<bool> {
    Ok(matches!(d(sx, name, args)?, Value::Boolean(true)))
}

/// `D[name](args)` when it gives a number or nil
pub fn d_num(sx: &Sx, name: &str, args: impl IntoLuaMulti) -> R<Option<f64>> {
    Ok(vnum(&d(sx, name, args)?))
}

/// `D[name](args)` when it gives a text or nil
pub fn d_str(sx: &Sx, name: &str, args: impl IntoLuaMulti) -> R<Option<String>> {
    Ok(vstr(&d(sx, name, args)?))
}

/// `D[name](args)` when it gives an array of ids
pub fn d_ids(sx: &Sx, name: &str, args: impl IntoLuaMulti) -> R<Vec<f64>> {
    ids_of(&d(sx, name, args)?)
}

pub fn ids_of(v: &Value) -> R<Vec<f64>> {
    match v {
        Value::Table(t) => {
            let mut out = Vec::new();
            for x in t.clone().sequence_values::<Value>() {
                if let Some(n) = vnum(&x?) {
                    out.push(n);
                }
            }
            Ok(out)
        }
        Value::Nil => Ok(Vec::new()),
        other => err(format!("attempt to iterate a {} value", other.type_name())),
    }
}

pub fn vnum(v: &Value) -> Option<f64> {
    crate::script::core::tonumber(v)
}

pub fn vstr(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.to_string_lossy().to_string()),
        _ => None,
    }
}

pub fn lstr(sx: &Sx, s: &str) -> R<Value> {
    Ok(Value::String(sx.lua()?.create_string(s)?))
}

pub fn opt_num(v: Option<f64>) -> Value {
    v.map_or(Value::Nil, Value::Number)
}

/// A store block as the Lua has it (a handle).
pub fn handle(sx: &Sx, b: Block) -> R<Value> {
    sx.module("engine.world")?.get::<mlua::Function>("handle")?.call(b.0)
}

/// The store block of a Lua value that is one (a handle), or None.
pub fn block_id(sx: &Sx, v: &Value) -> R<Option<Block>> {
    if matches!(v, Value::Nil | Value::Boolean(_)) {
        return Ok(None);
    }
    let f = sx.lua_fn("diplomacy.bid", "local W = require('engine.world') return function(h) if W.is_block(h) then return W.bid(h) end end")?;
    Ok(f.call::<Option<u32>>(v.clone())?.map(Block))
}

/// `eval.today()`
pub fn today(sx: &Sx) -> R<f64> {
    let f: mlua::Function = sx.m.raw_get("today")?;
    crate::script::core::num(&f.call(())?)
}

/// `H.hour()`: the engine's date in hours
pub fn hour(sx: &Sx) -> R<f64> {
    crate::script::core::num(&sx.e_call("date", ())?)
}

/// `H.script_write()`
pub fn script_write(sx: &Sx) -> R<()> {
    let n = crate::script::core::num(&sx.stats.raw_get::<Value>("script")?)?;
    sx.stats.raw_set("script", n + 1.0)
}

/// `H.date_text(d)` (today when None): a date as the save writes it
pub fn date_text(sx: &Sx, d: Option<f64>) -> R<String> {
    let d = match d {
        Some(d) => d,
        None => today(sx)?,
    };
    let y = (d / 360.0).floor();
    let m = (lmod(d, 360.0) / 30.0).floor() + 1.0;
    let day = lmod(d, 30.0) + 1.0;
    // (string.format("%d.%02d.%02d"): the numbers truncated)
    Ok(format!("{}.{:02}.{:02}", y as i64, m as i64, day as i64))
}

/// Lua's `a % b`
pub fn lmod(a: f64, b: f64) -> f64 {
    a - (a / b).floor() * b
}

// ---------------------------------------------------------------------------------------------
// scopes

/// A scope's kind and id.
pub fn parts(sx: &Sx, sc: &Scope) -> (Rc<str>, Id) {
    let d = sx.scopes.borrow().get(sc);
    (d.kind.clone(), d.id.clone())
}

pub fn kind_is(sx: &Sx, sc: &Scope, kind: &str) -> bool {
    sx.kind_is(sc, kind)
}

/// The id of a scope of this kind (None: another kind, or an id that is not a number).
pub fn id_if(sx: &Sx, sc: Option<&Scope>, kind: &str) -> Option<f64> {
    let sc = sc?;
    if !sx.kind_is(sc, kind) {
        return None;
    }
    match parts(sx, sc).1 {
        Id::Num(n) => Some(n),
        _ => None,
    }
}

/// The scope's number id, whatever its kind.
pub fn num_id(sx: &Sx, sc: &Scope) -> Option<f64> {
    match parts(sx, sc).1 {
        Id::Num(n) => Some(n),
        _ => None,
    }
}

/// `S(kind, id)`
pub fn s(sx: &Sx, kind: &str, id: f64) -> R<Scope> {
    sx.sc(kind, &Value::Number(id))
}

pub fn scopes_of(sx: &Sx, kind: &str, ids: &[f64]) -> R<Vec<Scope>> {
    ids.iter().map(|&id| s(sx, kind, id)).collect()
}

pub fn countries(sx: &Sx, ids: &[f64]) -> R<Vec<Scope>> {
    scopes_of(sx, "country", ids)
}

// ---------------------------------------------------------------------------------------------
// the world

pub fn object(sx: &Sx, kind: &str, id: f64) -> R<Option<Block>> {
    if id < 0.0 || id > u32::MAX as f64 || id != id.floor() {
        return Ok(None);
    }
    Ok(sx.world()?.object(store(kind), id as u32))
}

/// `H.STORE`: the objects of the stores the world's KINDS does not name
pub fn store(kind: &str) -> &str {
    match kind {
        "agreement" => "agreements",
        "spy_network" => "spy_networks",
        "espionage_operation" => "operations",
        "espionage_asset" => "espionage_assets",
        "resolution" => "resolution",
        "truce" => "truce",
        k => k,
    }
}

pub fn all(sx: &Sx, kind: &str) -> R<Vec<u32>> {
    Ok(sx.world()?.all(store(kind)))
}

/// `H.next_id(kind)`
pub fn next_id(sx: &Sx, kind: &str) -> R<f64> {
    Ok(sx.world()?.next_index(store(kind)) as f64)
}

pub fn country(sx: &Sx, id: f64) -> R<Option<Block>> {
    object(sx, "country", id)
}

/// `D.alive(id)`
pub fn alive(sx: &Sx, id: f64) -> R<bool> {
    Ok(country(sx, id)?.is_some())
}

/// `D.ref(v)`: a reference field's id, None for none
pub fn dref(w: &World, v: Option<W>) -> Option<f64> {
    tonum(w, v).filter(|&n| n != NO_ID)
}

/// `world.field(obj, key)`, obj possibly nil
pub fn fld(w: &World, obj: Option<Block>, key: &str) -> Option<W> {
    w.field(obj?, key)
}

/// `tonumber(v)` of a value read
pub fn tonum(w: &World, v: Option<W>) -> Option<f64> {
    match v? {
        W::Num(n) => Some(n),
        W::Text(t) => w.num_of(t),
        W::Block(_) => None,
    }
}

/// `tonumber(world.field(obj, key))`
pub fn fnum(w: &World, obj: Option<Block>, key: &str) -> Option<f64> {
    tonum(w, fld(w, obj, key))
}

/// `world.field(obj, key)` when it is a block
pub fn fblock(w: &World, obj: Option<Block>, key: &str) -> Option<Block> {
    fld(w, obj, key)?.block()
}

/// `world.field(obj, key)` when it is a text (one that reads as a number is a number, which is
/// equal to no string)
pub fn fstr(w: &World, obj: Option<Block>, key: &str) -> Option<String> {
    match fld(w, obj, key)? {
        W::Text(t) => Some(w.str(t).into_owned()),
        _ => None,
    }
}

/// `tostring(v)` of a value read (None for nil and for a block, whose address no text matches)
pub fn tostr(w: &World, v: Option<W>) -> Option<String> {
    match v? {
        W::Num(n) => Some(lua_tostring(n)),
        W::Text(t) => Some(w.str(t).into_owned()),
        W::Block(_) => None,
    }
}

/// The value read, as the Lua has it.
pub fn lval(sx: &Sx, v: Option<W>) -> R<Value> {
    Ok(match v {
        None => Value::Nil,
        Some(W::Num(n)) => Value::Number(n),
        Some(W::Text(t)) => lstr(sx, &sx.world()?.str(t))?,
        Some(W::Block(b)) => handle(sx, b)?,
    })
}

/// `world.fields(obj, key)`: the values of every `key`
pub fn fvals(w: &World, obj: Option<Block>, key: &str) -> Vec<W> {
    match obj {
        Some(o) => w.fields(o, key).into_iter().filter_map(|i| w.value(i)).collect(),
        None => Vec::new(),
    }
}

/// the blocks among `world.fields(obj, key)`
pub fn fblocks(w: &World, obj: Option<Block>, key: &str) -> Vec<Block> {
    fvals(w, obj, key).into_iter().filter_map(W::block).collect()
}

/// `world.blocks(block)`, block possibly not one
pub fn blocks(w: &World, b: Option<Block>) -> Vec<Block> {
    b.map_or_else(Vec::new, |b| w.blocks(b))
}

/// `world.list(block)`, block possibly not one
pub fn list(w: &World, b: Option<Block>) -> Vec<String> {
    b.map_or_else(Vec::new, |b| w.list(b))
}

/// the numbers among `world.list(block)`
pub fn list_nums(w: &World, b: Option<Block>) -> Vec<f64> {
    list(w, b).iter().filter_map(|t| lua_tonumber(t.as_bytes())).collect()
}

// writers -------------------------------------------------------------------------------------

/// `H.remove_key(obj, key)`: a key's first entry taken out of a block
pub fn remove_key(w: &World, obj: Option<Block>, key: &str) -> bool {
    let Some(o) = obj else { return false };
    match w.find_entry(o, key) {
        Some(e) => {
            w.remove_entry(o, e);
            true
        }
        None => false,
    }
}

/// `H.set_yes(obj, key, on)`: `key = yes` set, or taken out
pub fn set_yes(w: &World, obj: Option<Block>, key: &str, on: bool) -> R<()> {
    let Some(o) = obj else { return Ok(()) };
    if on {
        w.set(o, key, Token::Text("yes")).map_err(crate::world::Error::from)?;
    } else {
        remove_key(w, Some(o), key);
    }
    Ok(())
}

/// A block the Lua's writers need: an error as theirs when it is nil.
pub fn need(b: Option<Block>) -> R<Block> {
    match b {
        Some(b) => Ok(b),
        None => err("attempt to index a nil value (a world block)"),
    }
}

/// `world.set(obj, key, value)` with a number
pub fn set_num(w: &World, obj: Block, key: &str, v: f64) -> R<()> {
    w.set(obj, key, Token::Num(v)).map_err(crate::world::Error::from)?;
    Ok(())
}

/// `world.set(obj, key, text)`
pub fn set_text(w: &World, obj: Block, key: &str, v: &str) -> R<()> {
    w.set(obj, key, Token::Text(v)).map_err(crate::world::Error::from)?;
    Ok(())
}

/// `world.set(obj, key, value, quoted)`
pub fn set_q(w: &World, obj: Block, key: &str, v: Token<'_>, quoted: bool) -> R<()> {
    let e = w.set(obj, key, v).map_err(crate::world::Error::from)?;
    w.set_value(e, v, Some(quoted)).map_err(crate::world::Error::from)?;
    Ok(())
}

/// `H.set_quoted(obj, key, text)`: a quoted string (the save writes it in quotes)
pub fn set_quoted(w: &World, obj: Block, key: &str, v: &str) -> R<()> {
    set_q(w, obj, key, Token::Text(v), true)
}

/// `world.append(obj, key, value[, quoted])` with a token
pub fn append(w: &World, obj: Block, key: &str, v: Token<'_>, quoted: bool) -> R<()> {
    w.append(obj, key, v, quoted).map_err(crate::world::Error::from)?;
    Ok(())
}

/// `world.append(obj, key, tree)`: the block built and appended
pub fn append_tree(w: &World, obj: Block, key: &str, t: &Tree) -> R<Block> {
    let b = t.build(w)?;
    Ok(w.append_child(obj, key, b)?)
}

/// `H.list_has(block, v)`
pub fn list_has(w: &World, b: Option<Block>, v: f64) -> bool {
    list_nums(w, b).contains(&v)
}

/// `H.list_add(obj, key, v)`
pub fn list_add(w: &World, obj: Block, key: &str, v: f64) -> R<Block> {
    let b = w.child(obj, key)?;
    if !list_has(w, Some(b), v) {
        w.push_text(b, &lua_tostring(v), false)?;
    }
    Ok(b)
}

/// `H.list_remove(obj, key, v)`
pub fn list_remove(w: &World, obj: Option<Block>, key: &str, v: f64) {
    if let Some(b) = fblock(w, obj, key) {
        w.remove_value(b, &lua_tostring(v));
    }
}

/// A block a Lua table would be built from: its entries in order, every token a text.
#[derive(Default, Clone)]
pub struct Tree {
    entries: Vec<(Option<String>, Node)>,
}

#[derive(Clone)]
pub enum Node {
    Text(String, bool),
    Block(Tree),
}

impl Tree {
    pub fn new() -> Tree {
        Tree::default()
    }

    /// `world.append(t, key, number)` on a table
    pub fn num(mut self, key: &str, v: f64) -> Tree {
        self.entries.push((Some(key.into()), Node::Text(number_text(v), false)));
        self
    }

    /// `key = text`
    pub fn text(mut self, key: &str, v: impl Into<String>) -> Tree {
        self.entries.push((Some(key.into()), Node::Text(v.into(), false)));
        self
    }

    /// `key = "text"`
    pub fn quoted(mut self, key: &str, v: impl Into<String>) -> Tree {
        self.entries.push((Some(key.into()), Node::Text(v.into(), true)));
        self
    }

    /// `key = { }`
    pub fn block(mut self, key: &str, t: Tree) -> Tree {
        self.entries.push((Some(key.into()), Node::Block(t)));
        self
    }

    /// a bare value
    pub fn value(mut self, v: impl Into<String>) -> Tree {
        self.entries.push((None, Node::Text(v.into(), false)));
        self
    }

    /// `S.build(tree)`
    pub fn build(&self, w: &World) -> R<Block> {
        let b = w.new_block(self.entries.len() as u32).map_err(crate::world::Error::from)?;
        for (key, node) in &self.entries {
            match node {
                Node::Text(t, q) => {
                    match key {
                        Some(k) => w.append(b, k, Token::Text(t), *q),
                        None => w.append_value(b, Token::Text(t), *q),
                    }
                    .map_err(crate::world::Error::from)?;
                }
                Node::Block(sub) => {
                    let child = sub.build(w)?;
                    w.append_block(b, key.as_deref(), Some(child)).map_err(crate::world::Error::from)?;
                }
            }
        }
        w.build_index(b).map_err(crate::world::Error::from)?;
        Ok(b)
    }
}

/// `H.relation(a, b, create)`: the relation of a towards b (CCountry::AccessOrCreateNewRelation:
/// made when there is none, `relation = { owner country }` in the relations manager)
pub fn relation(sx: &Sx, a: f64, b: f64, create: bool) -> R<Option<Block>> {
    let r = block_id(sx, &d(sx, "relation", (a, b))?)?;
    if r.is_some() || !create {
        return Ok(r);
    }
    let Some(c) = country(sx, a)? else { return Ok(None) };
    if !alive(sx, b)? {
        return Ok(None);
    }
    let w = sx.world()?;
    let rm = w.child(c, "relations_manager")?;
    let t = Tree::new().num("owner", a).num("country", b);
    Ok(Some(append_tree(&w, rm, "relation", &t)?))
}

/// `D.relation(a, b)`
pub fn d_relation(sx: &Sx, a: f64, b: f64) -> R<Option<Block>> {
    block_id(sx, &d(sx, "relation", (a, b))?)
}

// ---------------------------------------------------------------------------------------------
// statements and parameters

/// the scope's country (a country scope only: CScopeObjectReference::GetCountry gives the null
/// country for another scope)
pub fn this_country(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let sc = sx.this(ctx)?;
    match id_if(sx, sc.as_ref(), "country") {
        Some(id) if alive(sx, id)? => Ok(Some(id)),
        _ => Ok(None),
    }
}

/// `ctx.this`'s kind and id (an error when there is none, as the Lua's indexing raises)
pub fn this_parts(sx: &Sx, ctx: &Ctx) -> R<(Rc<str>, Option<f64>)> {
    let sc = sx.this_some(ctx)?;
    let (k, id) = parts(sx, &sc);
    Ok((k, match id {
        Id::Num(n) => Some(n),
        _ => None,
    }))
}

/// `H.scope_of(text, ctx, e)`: the scope a text names (`= root`, `= event_target:x`), or None
pub fn scope_of(sx: &Sx, text: Option<&str>, ctx: &Ctx, e: &Stmt) -> R<Option<Scope>> {
    let Some(text) = text else { return Ok(None) };
    let (found, sc) = sx.eval_resolve(text, ctx, e)?;
    Ok(if found { sc.filter(|s| !s.is_none()) } else { None })
}

/// `H.country_of`
pub fn country_of(sx: &Sx, text: Option<&str>, ctx: &Ctx, e: &Stmt) -> R<Option<f64>> {
    let sc = scope_of(sx, text, ctx, e)?;
    match id_if(sx, sc.as_ref(), "country") {
        Some(id) if alive(sx, id)? => Ok(Some(id)),
        _ => Ok(None),
    }
}

/// `H.target_country(e, ctx)`: the country the statement's value names
pub fn target_country(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<f64>> {
    country_of(sx, e.value.text(), ctx, e)
}

/// `H.param(block, key)`: a block's first statement of that keyword
pub fn param<'a>(v: &'a Val, key: &str) -> Option<&'a Rc<Stmt>> {
    v.block().and_then(|b| bparam(b, key))
}

pub fn bparam<'a>(b: &'a SBlock, key: &str) -> Option<&'a Rc<Stmt>> {
    b.stmts.iter().find(|x| &*x.lk == key)
}

/// `H.param_text`'s text
pub fn param_text<'a>(v: &'a Val, key: &str) -> Option<&'a str> {
    param(v, key).and_then(|x| x.value.text())
}

/// `H.param_scope(block, key, ctx)`
pub fn param_scope(sx: &Sx, v: &Val, key: &str, ctx: &Ctx) -> R<Option<Scope>> {
    match param(v, key) {
        Some(x) if x.value.text().is_some() => scope_of(sx, x.value.text(), ctx, x),
        _ => Ok(None),
    }
}

/// `H.param_country(block, key, ctx)`
pub fn param_country(sx: &Sx, v: &Val, key: &str, ctx: &Ctx) -> R<Option<f64>> {
    let sc = param_scope(sx, v, key, ctx)?;
    match id_if(sx, sc.as_ref(), "country") {
        Some(id) if alive(sx, id)? => Ok(Some(id)),
        _ => Ok(None),
    }
}

/// `H.param_value(block, key, ctx, default)`: a parameter's number (a value, a variable, a script
/// value)
pub fn param_value(sx: &Sx, v: &Val, key: &str, ctx: &Ctx) -> R<Option<f64>> {
    match param(v, key) {
        Some(x) => Ok(Some(sx.eval_value(x, ctx)?)),
        None => Ok(None),
    }
}

/// `H.bool(e)`
pub fn is_yes(e: &Stmt) -> bool {
    e.value.text() == Some("yes")
}

/// `I.yes(e)`: anything but `no`
pub fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

/// `H.value(e, ctx)`: the statement's own number
pub fn value(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<f64> {
    sx.eval_value(e, ctx)
}

/// `H.compare_value(v, e, ctx)`: `<trigger> <op> <value>`, or `<trigger> = { value <op> n }`
pub fn compare_value(sx: &Sx, v: Option<f64>, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(v) = v else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(e.op.compare(v, value(sx, e, ctx)?));
    }
    match param(&e.value, "value") {
        Some(x) => Ok(x.op.compare(v, value(sx, x, ctx)?)),
        None => Ok(false),
    }
}

/// A numeric trigger's value: the number it compares, or None.
pub type NumFn = fn(&Sx, &Ctx) -> R<Option<f64>>;

/// `H.num_trigger(name, value)`: the trigger comparing the value, and the value
/// `trigger:<name>` (0 when there is none).
macro_rules! num_trigger {
    ($b:ident, $name:literal, $value:expr) => {{
        $b.trigger($name, |sx, e, ctx| {
            let value: NumFn = $value;
            sx.sync()?;
            let v = value(sx, ctx)?;
            compare_value(sx, v, e, ctx)
        });
        $b.trigger_value($name, |sx, ctx| {
            let value: NumFn = $value;
            sx.sync()?;
            Ok(value(sx, ctx)?.unwrap_or(0.0))
        });
    }};
}
pub(super) use num_trigger;

/// `H.fixed(v)`: a CFixedPoint as the game keeps it (five decimals)
pub fn fixed(v: Option<f64>) -> f64 {
    match v {
        Some(n) => (n * 100000.0 + 0.5).floor() / 100000.0,
        None => 0.0,
    }
}

// ---------------------------------------------------------------------------------------------
// definitions (engine.defs: Lua tables)

/// `defs.get(folder, key)`
pub fn def(sx: &Sx, folder: &str, key: Option<&str>) -> R<Option<Table>> {
    let Some(key) = key else { return Ok(None) };
    let f: mlua::Function = sx.module("engine.defs")?.get("get")?;
    Ok(match f.call::<Value>((folder, key))? {
        Value::Table(t) => Some(t),
        _ => None,
    })
}

/// `defs.folder(folder)`'s names, sorted (the Lua walks it with `pairs`, in no set order)
pub fn def_names(sx: &Sx, folder: &str) -> R<Vec<String>> {
    let f: mlua::Function = sx.module("engine.defs")?.get("folder")?;
    let t: Table = f.call(folder)?;
    let mut out = Vec::new();
    for pair in t.pairs::<Value, Value>() {
        if let Value::String(k) = pair?.0 {
            out.push(k.to_string_lossy().to_string());
        }
    }
    out.sort();
    Ok(out)
}

/// `H.def_field(d, key)` as the Lua has it (a text, a block's table, or nil)
pub fn def_value(sx: &Sx, d: &Table, key: &str) -> R<Value> {
    let f: mlua::Function = sx.module("engine.defs")?.get("field")?;
    f.call((d.get::<Value>("block")?, key))
}

/// A store block's handle, or nil.
pub fn bval(sx: &Sx, b: Option<Block>) -> R<Value> {
    match b {
        Some(b) => handle(sx, b),
        None => Ok(Value::Nil),
    }
}

/// A definition's block, lowered.
pub fn def_block(sx: &Sx, d: &Table) -> R<Option<Rc<SBlock>>> {
    sx.block_arg(&d.get::<Value>("block")?)
}

/// `defs.field(block, key)`: the first `key` statement (the key as written)
pub fn dstmt<'a>(b: &'a SBlock, key: &str) -> Option<&'a Rc<Stmt>> {
    b.stmts.iter().find(|x| &*x.key == key)
}

/// `defs.field(block, key)` when it is a token
pub fn dtext<'a>(b: &'a SBlock, key: &str) -> Option<&'a str> {
    dstmt(b, key).and_then(|x| x.value.text())
}

/// `defs.field(block, key)` when it is a block
pub fn dblock<'a>(b: &'a SBlock, key: &str) -> Option<&'a Rc<SBlock>> {
    dstmt(b, key).and_then(|x| x.value.block())
}

/// `H.def_field(H.def(folder, key), field)`'s statement, with the definition's block
pub fn def_of(sx: &Sx, folder: &str, key: Option<&str>) -> R<Option<Rc<SBlock>>> {
    match def(sx, folder, key)? {
        Some(d) => def_block(sx, &d),
        None => Ok(None),
    }
}

/// `H.define(cat, key, default)`: a define (common/defines, the last file's value wins)
pub fn define(sx: &Sx, cat: &str, key: &str, default: f64) -> R<f64> {
    let b = def_of(sx, "common/defines", Some(cat))?;
    Ok(b.and_then(|b| dtext(&b, key).and_then(|t| lua_tonumber(t.as_bytes()))).unwrap_or(default))
}

// ---------------------------------------------------------------------------------------------
// script run from a definition

const SCRIPT_CHUNK: &str = r#"
local eval = ...
return function(what, a, b, c)
    if what == "holds" then
        -- a CScriptedTrigger-style evaluation of a definition's trigger block: this, from
        local ctx = eval.new_ctx(b, c)
        local ok, r = pcall(eval.trigger, a, ctx)
        return ok and r == true
    elseif what == "run" then
        local ctx = eval.new_ctx(b, c)
        pcall(eval.effect, a, ctx)
    elseif what == "on_action" then
        local ok, events = pcall(require, "simscript.events")
        if ok and events.on_action then
            pcall(events.on_action, a, b, eval.new_ctx(c or b, b))
        end
    end
end
"#;

fn script_fn(sx: &Sx) -> R<mlua::Function> {
    sx.lua_fn("diplomacy.script", SCRIPT_CHUNK)
}

/// `H.holds(block, this, from)`: true when there is no block
pub fn holds(sx: &Sx, table: Option<Value>, this: Option<Scope>, from: Option<Scope>) -> R<bool> {
    let Some(t @ Value::Table(_)) = table else { return Ok(true) };
    let r: Value = script_fn(sx)?.call(("holds", t, sx.scope_value(&this), sx.scope_value(&from)))?;
    Ok(truthy(&r))
}

/// `H.run(block, this, from)`: an effect block run in a scope
pub fn run(sx: &Sx, table: Option<Value>, this: Option<Scope>, from: Option<Scope>) -> R<()> {
    let Some(t @ Value::Table(_)) = table else { return Ok(()) };
    script_fn(sx)?.call(("run", t, sx.scope_value(&this), sx.scope_value(&from)))
}

/// `H.on_action(name, this, from)`
pub fn on_action(sx: &Sx, name: &str, this: Option<Scope>, from: Option<Scope>) -> R<()> {
    script_fn(sx)?.call(("on_action", name, sx.scope_value(&this), sx.scope_value(&from)))
}

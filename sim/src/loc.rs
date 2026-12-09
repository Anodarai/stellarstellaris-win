//! The localisation modules the Lua side requires, `engine.localisation`, `render.loctext` and
//! `render.names`, served by `crates/stellar-loc` under the same names (`package.preload`, so a
//! reload that clears `package.loaded` finds them again). They replace the Lua modules of those
//! names (deleted; the crate's README has the oracle that compared them: 0 differences on every
//! key of 4.6.1 English, every format and 87,914 save names). One `Localisation` per Lua state, as
//! the Lua module was one per state.
//!
//! `engine.localisation` (was `sim/lua/engine/localisation.lua`): the game's texts of one language
//! and how the game resolves them.
//!
//! ```lua
//! local loc = require("engine.localisation")
//! loc.load(game_dir, "english")   -- number of keys; the shared file system (mods over the game)
//!                                 -- when stellar.script.source has one for game_dir, else
//!                                 -- <game_dir>/localisation/<language>
//! loc.has(key); loc.raw(key)      -- the text as the file writes it, or nil
//! loc.get(key)                    -- text with $KEY$, [job.GetX] and [Name] resolved, true;
//!                                 -- the key itself and false when there is none
//! loc.resolve(text); loc.spans(text); loc.plain(text)
//! loc.keys, loc.files, loc.seconds   -- 0 before the first load
//! loc.language, loc.game_dir          -- nil before it
//! loc.scripted = { [Name] = key }        -- a view's scripted localisations (render.scripted_loc)
//! loc.scripted_default[Name] = key       -- each scripted localisation's default
//! loc.texts[key]                         -- as loc.raw(key) (sim/tools/reload_test.lua)
//! ```
//!
//! `spans(text)` is `{ { text = "...", colour = "G" | nil } | { icon = "pop", colour = ... } }`:
//! the text split at its colour codes (`§X` opens a colour, `§!` closes the innermost) and icons.
//! `loc.scripted = map` copies the map's string pairs (render.scripted_loc hands over a finished
//! table and never changes it afterwards).
//!
//! `render.loctext` (was `sim/render/lua/render/loctext.lua`): a text with the values the game
//! fills in at run time (`$NAME$`, `$NAME|format$`), keeping the colour codes and icons render.gui
//! splits into spans. `text.format(loc, "MARKET_TRADE_FEE_VALUE", { VALUE = 0.3 })` gives
//! `"Market Fee: §Y30%§!"`, `text.number(1234.5, "Y1")` gives `"§Y1234.5§!"`. A format [I: the
//! game's rules read from the texts' uses]: an upper-case letter colours the value, `%` shows it
//! times 100 with a % sign, a digit is the number of decimals, `*` shortens it with K and M, `+`
//! writes the sign and colours it (green above 0, red below), `=` is ignored. A value that is not a
//! number is put in as `tostring` writes it.
//!
//! `render.names` (was `sim/render/lua/render/names.lua`): a save's names localised as the game
//! shows them. `names.format(loc, { key = "PREFIX_NAME_FORMAT", vars = { { key = "PREFIX", value =
//! {...} }, { key = "NAME", value = { key = "MOL4_SHIP_Hydrozoan" } } } })` gives `"UNS
//! Hydrozoan"`. A block is a localisation key (or the name itself with `literal`) and the
//! variables its text takes; `%ACRONYM%`, `%SEQ%` and the like are filled by the engine's rules
//! (`stellar_loc::names`). A key that is a number is taken as `tostring` writes it, as the Lua did.
//!
//! The `loc` these take is `engine.localisation` or nil; any other value is an error (no caller
//! passed another).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use mlua::{Function, Lua, MultiValue, Table, Value};
use stellar_loc::{loctext, names, FileSet, Localisation, NameBlock, NameVar, Span};

/// A Lua state's localisation, and its `engine.localisation` table (its address; 0 before the
/// first require) to tell a `loc` argument without a registry lookup per call.
struct State {
    loc: RefCell<Localisation>,
    module: Cell<usize>,
}

type Shared = Rc<State>;

/// The registry name of this state's `engine.localisation` table.
const MODULE: &str = "stellar.loc.module";

/// The deepest name block taken from Lua (`names.format` gives "" below depth 8 anyway).
const MAX_BLOCK_DEPTH: usize = 10;

/// The shared file system's key for `game_dir`, as the Lua module took it.
const VFS_OF: &str = r#"
local game_dir = ...
local ok, source = pcall(require, "stellar.script.source")
local fs = ok and source.filesystem_of(game_dir)
return fs and fs.vfs or nil
"#;

/// The simulation's file system (`sim/src/vfs.rs`) as the crate's [`FileSet`].
struct VfsFiles(Arc<crate::vfs::Vfs>);

impl FileSet for VfsFiles {
    fn list(&self, dir: &str, ext: &str) -> Vec<String> {
        self.0.list(dir, Some(ext), crate::vfs::game_depth(dir, Some(ext))).as_ref().clone()
    }

    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        self.0.read(rel).ok()
    }
}

/// The three modules in `package.preload` of `lua`.
pub fn register(lua: &Lua) -> mlua::Result<()> {
    let shared: Shared = Rc::new(State { loc: RefCell::new(Localisation::new()), module: Cell::new(0) });
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    let s = shared.clone();
    preload.set("engine.localisation", lua.create_function(move |lua, _: MultiValue| localisation_module(lua, &s))?)?;
    let s = shared.clone();
    preload.set("render.loctext", lua.create_function(move |lua, _: MultiValue| loctext_module(lua, &s))?)?;
    preload.set("render.names", lua.create_function(move |lua, _: MultiValue| names_module(lua, &shared))?)?;
    Ok(())
}

fn error(msg: &str) -> mlua::Error {
    mlua::Error::runtime(msg.to_string())
}

/// Lua's `tostring(v)`.
fn tostring(lua: &Lua, v: Value) -> mlua::Result<mlua::String> {
    lua.globals().get::<Function>("tostring")?.call(v)
}

/// A string key as the Rust maps hold it (keys are UTF-8; another key is in none of them).
fn key_of(v: &Value) -> Option<String> {
    with_key(v, str::to_string)
}

/// `f` of a string key, borrowed from Lua (no copy: has, raw and get are called per text).
fn with_key<R>(v: &Value, f: impl FnOnce(&str) -> R) -> Option<R> {
    match v {
        Value::String(s) => s.to_str().ok().map(|k| f(&k)),
        _ => None,
    }
}

fn opt_string(lua: &Lua, s: &Option<String>) -> mlua::Result<Value> {
    Ok(match s {
        Some(s) => Value::String(lua.create_string(s)?),
        None => Value::Nil,
    })
}

/// The string pairs of a Lua table, for `scripted` and `scripted_default`.
fn string_pairs(v: &Value) -> mlua::Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    if let Value::Table(t) = v {
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            if let (Some(k), Some(v)) = (key_of(&k), key_of(&v)) {
                out.insert(k, v);
            }
        }
    }
    Ok(out)
}

/// A table whose reads and writes go to one of the scripted maps.
fn scripted_proxy(lua: &Lua, s: &Shared, default: bool) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    let mt = lua.create_table()?;
    let st = s.clone();
    mt.set(
        "__index",
        lua.create_function(move |lua, (_t, k): (Table, Value)| {
            let l = st.loc.borrow();
            let map = if default { &l.scripted_default } else { &l.scripted };
            match key_of(&k).and_then(|k| map.get(&k).cloned()) {
                Some(v) => Ok(Value::String(lua.create_string(v)?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    let st = s.clone();
    mt.set(
        "__newindex",
        lua.create_function(move |_, (_t, k, v): (Table, Value, Value)| {
            let Some(k) = key_of(&k) else { return Ok(()) };
            let mut l = st.loc.borrow_mut();
            let map = if default { &mut l.scripted_default } else { &mut l.scripted };
            match key_of(&v) {
                Some(v) => map.insert(k, v),
                None => map.remove(&k),
            };
            Ok(())
        })?,
    )?;
    t.set_metatable(Some(mt))?;
    Ok(t)
}

fn localisation_module(lua: &Lua, s: &Shared) -> mlua::Result<Table> {
    // one table per state: a second require after package.loaded was cleared gets the same one,
    // so a `loc` held from before is still this module (render.loctext and render.names check)
    if let Ok(t) = lua.named_registry_value::<Table>(MODULE) {
        return Ok(t);
    }
    let m = lua.create_table()?;

    let st = s.clone();
    m.set(
        "load",
        lua.create_function(move |lua, (game_dir, language): (String, Option<String>)| {
            let language = language.unwrap_or_else(|| "english".to_string());
            let key: Option<String> = lua.load(VFS_OF).set_name("=engine.localisation.load").call(game_dir.as_str())?;
            let fs = key.and_then(|k| crate::vfs::get(&k));
            let mut l = st.loc.borrow_mut();
            Ok(match fs {
                Some(v) => l.load_files(&VfsFiles(v), &game_dir, &language),
                None => l.load_dir(Path::new(&game_dir), &language),
            })
        })?,
    )?;
    let st = s.clone();
    m.set("has", lua.create_function(move |_, key: Value| Ok(with_key(&key, |k| st.loc.borrow().has(k)).unwrap_or(false)))?)?;
    let st = s.clone();
    m.set(
        "raw",
        lua.create_function(move |lua, key: Value| {
            let l = st.loc.borrow();
            match with_key(&key, |k| l.raw_bytes(k).map(|t| lua.create_string(t))).flatten() {
                Some(t) => Ok(Value::String(t?)),
                None => Ok(Value::Nil),
            }
        })?,
    )?;
    let st = s.clone();
    m.set(
        "get",
        lua.create_function(move |lua, key: Value| {
            let l = st.loc.borrow();
            match with_key(&key, |k| l.raw_bytes(k).map(|t| lua.create_string(l.resolve_bytes(t, 0)))).flatten() {
                Some(t) => Ok((Value::String(t?), true)),
                None => Ok((key, false)),
            }
        })?,
    )?;
    let st = s.clone();
    m.set(
        "resolve",
        lua.create_function(move |lua, text: mlua::String| lua.create_string(st.loc.borrow().resolve_bytes(&text.as_bytes(), 0)))?,
    )?;
    m.set(
        "spans",
        lua.create_function(|lua, text: mlua::String| {
            let out = lua.create_table()?;
            for span in stellar_loc::spans_bytes(&text.as_bytes()) {
                let e = lua.create_table()?;
                let colour = match span {
                    Span::Text { text, colour } => {
                        e.set("text", text)?;
                        colour
                    }
                    Span::Icon { icon, colour } => {
                        e.set("icon", icon)?;
                        colour
                    }
                };
                if let Some(c) = colour {
                    e.set("colour", lua.create_string([c])?)?;
                }
                out.push(e)?;
            }
            Ok(out)
        })?,
    )?;
    m.set("plain", lua.create_function(|lua, text: mlua::String| lua.create_string(stellar_loc::plain_bytes(&text.as_bytes())))?)?;

    let scripted = scripted_proxy(lua, s, false)?;
    let scripted_default = scripted_proxy(lua, s, true)?;
    let texts = lua.create_table()?;
    let texts_mt = lua.create_table()?;
    let raw: Function = m.get("raw")?;
    texts_mt.set("__index", lua.create_function(move |_, (_t, k): (Table, Value)| raw.call::<Value>(k))?)?;
    texts.set_metatable(Some(texts_mt))?;

    let mt = lua.create_table()?;
    let st = s.clone();
    mt.set(
        "__index",
        lua.create_function(move |lua, (_t, k): (Table, Value)| {
            let Some(k) = key_of(&k) else { return Ok(Value::Nil) };
            let l = st.loc.borrow();
            Ok(match k.as_str() {
                "keys" => Value::Number(l.keys as f64),
                "files" => Value::Number(l.files as f64),
                "seconds" => Value::Number(l.seconds),
                "texts" => Value::Table(texts.clone()),
                "language" => opt_string(lua, &l.language)?,
                "game_dir" => opt_string(lua, &l.game_dir)?,
                "scripted" => Value::Table(scripted.clone()),
                "scripted_default" => Value::Table(scripted_default.clone()),
                _ => Value::Nil,
            })
        })?,
    )?;
    let st = s.clone();
    mt.set(
        "__newindex",
        lua.create_function(move |_, (t, k, v): (Table, Value, Value)| {
            match key_of(&k).as_deref() {
                Some("scripted") => st.loc.borrow_mut().scripted = string_pairs(&v)?,
                Some("scripted_default") => st.loc.borrow_mut().scripted_default = string_pairs(&v)?,
                _ => t.raw_set(k, v)?,
            }
            Ok(())
        })?,
    )?;
    m.set_metatable(Some(mt))?;
    lua.set_named_registry_value(MODULE, &m)?;
    s.module.set(m.to_pointer() as usize);
    Ok(m)
}

/// Whether `loc` is this state's `engine.localisation` (true) or nil (false).
fn is_loc(s: &State, loc: &Value, what: &str) -> mlua::Result<bool> {
    match loc {
        Value::Nil | Value::Boolean(false) => Ok(false),
        Value::Table(t) if s.module.get() != 0 && t.to_pointer() as usize == s.module.get() => Ok(true),
        _ => Err(error(&format!("{what}: loc must be engine.localisation or nil"))),
    }
}

/// A value as `text.number` takes it: numbers, strings and booleans as they are, anything else
/// as `tostring` writes it.
fn to_value(lua: &Lua, v: Value) -> mlua::Result<loctext::Value> {
    Ok(match v {
        Value::Integer(i) => loctext::Value::Number(i as f64),
        Value::Number(n) => loctext::Value::Number(n),
        Value::Boolean(b) => loctext::Value::Bool(b),
        Value::String(s) => loctext::Value::Text(s.to_string_lossy()),
        other => loctext::Value::Text(tostring(lua, other)?.to_string_lossy()),
    })
}

fn loctext_module(lua: &Lua, s: &Shared) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    m.set(
        "number",
        lua.create_function(|lua, (v, spec): (Value, Option<mlua::String>)| {
            let spec = spec.map(|s| s.to_string_lossy()).unwrap_or_default();
            Ok(loctext::number(&to_value(lua, v)?, &spec))
        })?,
    )?;
    let st = s.clone();
    m.set(
        "format",
        lua.create_function(move |lua, (loc, key, vars): (Value, mlua::String, Option<Table>)| {
            let with_loc = is_loc(&st, &loc, "render.loctext.format")?;
            // vars[name] for each $NAME$ the text has, as the Lua's gsub looked them up
            let mut failed = None;
            let mut lookup = |name: &str| -> Option<loctext::Value> {
                let v = vars.as_ref()?.get::<Value>(name);
                match v.and_then(|v| if v.is_nil() { Ok(None) } else { to_value(lua, v).map(Some) }) {
                    Ok(v) => v,
                    Err(e) => {
                        failed.get_or_insert(e);
                        None
                    }
                }
            };
            let l = st.loc.borrow();
            let out = loctext::format_with(with_loc.then_some(&*l), &key.as_bytes(), &mut lookup);
            match failed {
                Some(e) => Err(e),
                None => lua.create_string(out),
            }
        })?,
    )?;
    Ok(m)
}

/// A name block from its Lua table (`galaxy.name_block`'s shape).
fn to_block(lua: &Lua, v: &Value, depth: usize) -> mlua::Result<NameBlock> {
    let Value::Table(t) = v else { return Ok(NameBlock::literal("")) };
    if depth > MAX_BLOCK_DEPTH {
        return Ok(NameBlock::literal(""));
    }
    let key = match t.get::<Value>("key")? {
        Value::Nil => String::new(),
        k => tostring(lua, k)?.to_string_lossy(),
    };
    let literal = !matches!(t.get::<Value>("literal")?, Value::Nil | Value::Boolean(false));
    let mut vars = Vec::new();
    if let Value::Table(list) = t.get::<Value>("vars")? {
        for e in list.sequence_values::<Value>() {
            let Value::Table(e) = e? else { continue };
            let key = match e.get::<Value>("key")? {
                Value::Nil => String::new(),
                k => tostring(lua, k)?.to_string_lossy(),
            };
            vars.push(NameVar { key, value: to_block(lua, &e.get::<Value>("value")?, depth + 1)? });
        }
    }
    Ok(NameBlock { key, literal, vars })
}

fn names_module(lua: &Lua, s: &Shared) -> mlua::Result<Table> {
    let m = lua.create_table()?;
    let st = s.clone();
    m.set(
        "format",
        lua.create_function(move |lua, (loc, n): (Value, Value)| {
            let with_loc = is_loc(&st, &loc, "render.names.format")?;
            if !matches!(n, Value::Table(_)) {
                return Ok(String::new());
            }
            let block = to_block(lua, &n, 0)?;
            let l = st.loc.borrow();
            Ok(names::format(with_loc.then_some(&*l), &block))
        })?,
    )?;
    Ok(m)
}

//! The script layer's state (flags, variables) kept where the save keeps it, on the objects of
//! the world, so a save loaded is the script state the game had, and a save written has what the
//! script set (once `sim/lua/engine/scriptstate.lua`'s `store`; that file keeps the install and the
//! Lua copies for the table world).
//!
//! - an object's flags: `flags = { name = <date set> }`, or for a timed flag
//!   `name = { flag_date = <date set> flag_days = <days left> }` (`systems.count_down` counts them
//!   down);
//! - the global flags: the save's top-level `flags = { ... }`, the same form;
//! - an object's variables: `variables = { name = value }`.
//!
//! A scope is the script layer's `{ kind =, id = }`; `nil` means the global flags, and a scope of
//! kind `none` (or an object not in the world) has none. The parts, called as the Lua was
//! (`eval.store.has_flag(sc, name)`):
//!
//! - `scriptstate.has_flag(sc, name)` -> whether a `name` entry is in the flags;
//! - `scriptstate.set_flag(sc, name, days)`: the old entry removed, then `name = <today>`, or with
//!   days `name = { flag_date = <today> flag_days = floor(days + 0.5) }`, at the end;
//! - `scriptstate.remove_flag(sc, name)`: the first `name` entry removed;
//! - `scriptstate.getvar(sc, name)` -> the variable as a number (`tonumber` of its text), or nil;
//! - `scriptstate.setvar(sc, name, v)`: `variables` made if missing, the first `name` set (a
//!   value not a number as its `tostring`, `true`); `nil` removes the first `name` (clear_variable,
//!   which wrote `name = nil` into the save before).
//!
//! Today is `RUST.date()` (`E.date()`), the platform's date number.

use mlua::{MultiValue, Value as LuaValue};

use crate::port::{Cx, Registry};
use crate::world::{lua_tonumber, Block, Token, Value, World};

/// What a scope names: the global flags, an object's block, or nothing.
enum Holder {
    Global,
    Object(Block),
    Nothing,
}

fn holder(w: &World, sc: &LuaValue) -> mlua::Result<Holder> {
    match sc {
        LuaValue::Nil => Ok(Holder::Global),
        LuaValue::Table(t) => {
            let kind: Option<mlua::String> = t.get("kind")?;
            let Some(kind) = kind else { return Ok(Holder::Nothing) };
            let kind = kind.to_str()?;
            if &*kind == "none" {
                return Ok(Holder::Nothing);
            }
            let id: Option<f64> = t.get("id")?;
            let Some(id) = id else { return Ok(Holder::Nothing) };
            if id < 0.0 || id > u32::MAX as f64 || id != id.floor() {
                return Ok(Holder::Nothing);
            }
            Ok(w.object(&kind, id as u32).map_or(Holder::Nothing, Holder::Object))
        }
        // (the Lua indexes it: an error there too)
        other => Err(mlua::Error::RuntimeError(format!("scriptstate: a scope is a table, not a {}", other.type_name()))),
    }
}

/// The flags block, made when `create` (`flags_of`): the global flags are the root's `flags`.
fn flags_of(w: &World, h: &Holder, create: bool) -> mlua::Result<Option<Block>> {
    let obj = match h {
        Holder::Nothing => return Ok(None),
        Holder::Object(b) => *b,
        Holder::Global => match w.root() {
            Some(r) => r,
            None => return Ok(None),
        },
    };
    if create {
        return Ok(Some(w.child(obj, "flags").map_err(lua_err)?));
    }
    Ok(w.field(obj, "flags").and_then(|v| v.block()))
}

fn lua_err(e: impl std::fmt::Debug) -> mlua::Error {
    mlua::Error::RuntimeError(format!("scriptstate: {e:?}"))
}

fn args2(args: MultiValue) -> (LuaValue, LuaValue, LuaValue) {
    let mut it = args.into_iter();
    (it.next().unwrap_or(LuaValue::Nil), it.next().unwrap_or(LuaValue::Nil), it.next().unwrap_or(LuaValue::Nil))
}

/// A name as Lua would concatenate or compare it: a string, or a number's text.
fn name_of(v: &LuaValue) -> mlua::Result<String> {
    match v {
        LuaValue::String(s) => Ok(s.to_str()?.to_string()),
        LuaValue::Integer(i) => Ok(i.to_string()),
        LuaValue::Number(n) => Ok(crate::world::lua_tostring(*n)),
        other => Err(mlua::Error::RuntimeError(format!("scriptstate: a name is a string, not a {}", other.type_name()))),
    }
}

fn number_of(v: &LuaValue) -> Option<f64> {
    match v {
        LuaValue::Integer(i) => Some(*i as f64),
        LuaValue::Number(n) => Some(*n),
        LuaValue::String(s) => lua_tonumber(&s.as_bytes()),
        _ => None,
    }
}

fn one(v: LuaValue) -> MultiValue {
    MultiValue::from_vec(vec![v])
}

fn has_flag(cx: &mut Cx, args: MultiValue) -> mlua::Result<MultiValue> {
    let (sc, name, _) = args2(args);
    let w = cx.world;
    let h = holder(w, &sc)?;
    let name = name_of(&name)?;
    let has = match flags_of(w, &h, false)? {
        Some(f) => w.kid(&name).and_then(|k| w.find(f, k)).is_some(),
        None => false,
    };
    Ok(one(LuaValue::Boolean(has)))
}

fn set_flag(cx: &mut Cx, args: MultiValue) -> mlua::Result<MultiValue> {
    let (sc, name, days) = args2(args);
    let w = cx.world;
    let h = holder(w, &sc)?;
    let name = name_of(&name)?;
    let Some(f) = flags_of(w, &h, true)? else { return Ok(MultiValue::new()) };
    if let Some(old) = w.kid(&name).and_then(|k| w.find(f, k)) {
        w.remove_entry(f, old);
    }
    let now = cx.date().0 as f64;
    match number_of(&days) {
        Some(d) if !matches!(days, LuaValue::Nil | LuaValue::Boolean(false)) => {
            let (b, _) = w.append_block(f, Some(&name), None).map_err(lua_err)?;
            w.append(b, "flag_date", Token::Num(now), false).map_err(lua_err)?;
            w.append(b, "flag_days", Token::Num((d + 0.5).floor()), false).map_err(lua_err)?;
        }
        _ => {
            w.append(f, &name, Token::Num(now), false).map_err(lua_err)?;
        }
    }
    Ok(MultiValue::new())
}

fn remove_flag(cx: &mut Cx, args: MultiValue) -> mlua::Result<MultiValue> {
    let (sc, name, _) = args2(args);
    let w = cx.world;
    let h = holder(w, &sc)?;
    let name = name_of(&name)?;
    if let Some(f) = flags_of(w, &h, false)? {
        if let Some(e) = w.kid(&name).and_then(|k| w.find(f, k)) {
            w.remove_entry(f, e);
        }
    }
    Ok(MultiValue::new())
}

fn getvar(cx: &mut Cx, args: MultiValue) -> mlua::Result<MultiValue> {
    let (sc, name, _) = args2(args);
    let w = cx.world;
    let Holder::Object(o) = holder(w, &sc)? else { return Ok(one(LuaValue::Nil)) };
    let name = name_of(&name)?;
    let Some(vars) = w.field(o, "variables").and_then(|v| v.block()) else { return Ok(one(LuaValue::Nil)) };
    let n = match w.field(vars, &name) {
        Some(Value::Num(n)) => Some(n),
        Some(Value::Text(s)) => lua_tonumber(w.bytes(s)),
        _ => None,
    };
    Ok(one(n.map_or(LuaValue::Nil, LuaValue::Number)))
}

fn setvar(cx: &mut Cx, args: MultiValue) -> mlua::Result<MultiValue> {
    let (sc, name, v) = args2(args);
    let w = cx.world;
    let Holder::Object(o) = holder(w, &sc)? else { return Ok(MultiValue::new()) };
    let name = name_of(&name)?;
    if let LuaValue::Nil = v {
        // clear_variable: the first `name` entry removed
        if let Some(vars) = w.field(o, "variables").and_then(|x| x.block()) {
            if let Some(e) = w.kid(&name).and_then(|k| w.find(vars, k)) {
                w.remove_entry(vars, e);
            }
        }
        return Ok(MultiValue::new());
    }
    let vars = w.child(o, "variables").map_err(lua_err)?;
    let text;
    let token = match &v {
        LuaValue::Integer(i) => Token::Num(*i as f64),
        LuaValue::Number(n) => Token::Num(*n),
        LuaValue::String(s) => {
            text = s.to_str()?.to_string();
            Token::Text(&text)
        }
        // anything else as the Lua writer stores it, `tostring(value)`
        LuaValue::Boolean(b) => Token::Text(if *b { "true" } else { "false" }),
        other => return Err(mlua::Error::RuntimeError(format!("scriptstate.setvar: a value is a number, not a {}", other.type_name()))),
    };
    w.set(vars, &name, token).map_err(lua_err)?;
    Ok(MultiValue::new())
}

pub fn register(r: &mut Registry) {
    r.function("scriptstate.has_flag", "whether a scope's flags (nil: the global flags) have the name", has_flag);
    r.function("scriptstate.set_flag", "a flag set on a scope, dated today, timed with days", set_flag);
    r.function("scriptstate.remove_flag", "a scope's flag removed", remove_flag);
    r.function("scriptstate.getvar", "a scope's variable as a number, or nil", getvar);
    r.function("scriptstate.setvar", "a scope's variable set", setvar);
}

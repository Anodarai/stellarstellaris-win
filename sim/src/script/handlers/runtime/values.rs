//! Trigger values without a trigger of their own, the value operations `round_to` and `pow`, and
//! what the area sets up besides its keywords.

use mlua::{Function, Table, Value};

use super::base::*;
use crate::script::core::{num, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;

/// eval.today()
fn today(sx: &Sx) -> R<f64> {
    num(&m_fn(sx, "today")?.call::<Value>(())?)
}

// `trigger:<name>` of eval.lua's own comparison triggers (CIntTrigger / CValueTrigger), with no
// arguments (CVariableValue::ReadTriggerModifierOrScriptValue 0x34c550)

fn years_since(sx: &Sx, start: f64) -> R<Option<f64>> {
    Ok(Some((today(sx)? / 360.0).floor() - start))
}

fn days_passed(sx: &Sx, _: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    Ok(Some(today(sx)? - 2200.0 * 360.0))
}

fn has_base_skill(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    let t = this(sx, ctx)?;
    if !t.is("leader") {
        return Ok(Some(0.0));
    }
    sx.sync()?;
    Ok(Some(tonumber(&e(sx, "get", ("leader", t.id(sx)?, "has_base_skill"))?).unwrap_or(0.0)))
}

fn fleet_power(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    let Some(f) = sx.e_fn("fleet_power")? else { return Ok(Some(0.0)) };
    let t = this(sx, ctx)?;
    if t.none() {
        return Ok(Some(0.0));
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    let v: Value = f.call((k, id))?;
    Ok(Some(if truthy(&v) { num(&v)? } else { 0.0 }))
}

/// num_owned_planets, num_colonies
fn num_colonies(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
    let t = this(sx, ctx)?;
    if !t.is("country") {
        return Ok(Some(0.0));
    }
    sx.sync()?;
    Ok(Some(tonumber(&e(sx, "get", ("country", t.id(sx)?, "num_colonies"))?).unwrap_or(0.0)))
}

/// `pow`: the game's NFixedInt64Internal::ipow (0x1b43a50): 0 to the power 0 is 1, else 0; a
/// negative base takes the sign of the exponent's fixed point raw value's parity (an even raw
/// value, as 3.0's 300000, gives a positive result). In Lua, so that `^` stays LuaJIT's (its
/// results can differ from Rust's `powf` in the last bit).
const POW: &str = r#"
local floor = math.floor
return function(b, x)
    if b == 0 then return x == 0 and 1 or 0 end
    if b > 0 then return b ^ x end
    local v = (-b) ^ x
    local raw = floor(x * 100000 + 0.5)
    if raw % 2 == 1 then return -v end
    return v
end
"#;

/// eval.TVAL's fallback, a scripted trigger whose body is one count iterator (pop_amount): the
/// count, as eval compares it [I]; nil for any other body. Made at the first use of each name. It
/// holds eval's tables, not the `Sx` (script.core replaces that one after the areas install).
fn tval_fallback(sx: &Sx) -> R<()> {
    let lua = sx.lua()?;
    let (m, i, db, yes) = (sx.m.clone(), sx.i.clone(), sx.db.clone(), sx.yes_stmt.clone());
    let index_fn = lua.create_function(move |lua, (t, name): (Table, Value)| {
        let Value::String(name) = name else { return Ok(Value::Nil) };
        let name = name.to_string_lossy().to_string();
        let def = match db.get::<Value>("scripted_triggers")? {
            Value::Table(defs) => defs.get::<Value>(name.as_str())?,
            _ => Value::Nil,
        };
        if !truthy(&def) {
            return Ok(Value::Nil);
        }
        let (m, i, yes, key) = (m.clone(), i.clone(), yes.clone(), name.clone());
        let f = lua.create_function(move |_, (ctx, _): (Value, Value)| scripted_count(&m, &i, &yes, &def, &key, ctx))?;
        t.raw_set(name, f.clone())?;
        Ok(Value::Function(f))
    })?;
    let meta = lua.create_table()?;
    meta.raw_set("__index", index_fn)?;
    let tval: Table = sx.m.raw_get("TVAL")?;
    tval.set_metatable(Some(meta))?;
    Ok(())
}

fn scripted_count(m: &Table, i: &Table, yes: &Table, def: &Value, name: &str, ctx: Value) -> R<Value> {
    let body: Value = i.get::<Function>("scripted_call")?.call((def.clone(), name, yes.clone(), "trigger"))?;
    let mut only: Option<Table> = None;
    for x in items(&body)? {
        let Value::Table(x) = x else { continue };
        if truthy(&x.get("op")?) {
            if only.is_some() {
                return Ok(Value::Nil);
            }
            only = Some(x);
        }
    }
    let Some(only) = only else { return Ok(Value::Nil) };
    let key: String = only.get::<Table>("key")?.get("text")?;
    let c: Value = i.get::<Function>("with_file")?.call((ctx, index(def, "file")?))?;
    let n: Value = m.get::<Function>("count_value")?.call((key.to_ascii_lowercase(), only.get::<Value>("value")?, c))?;
    Ok(if truthy(&n) { n } else { Value::Nil })
}

fn setup(sx: &Sx) -> R<()> {
    // the world's names of the scope kinds the area adds
    let kinds: Table = sx.module("engine.world")?.get("KINDS")?;
    for (kind, store) in [("pop_faction", "pop_factions"), ("ambient_object", "ambient_object")] {
        if !truthy(&kinds.get::<Value>(kind)?) {
            kinds.set(kind, store)?;
        }
    }
    // round_to = n in a value block (EScriptMaths RoundTo, CFixedPoint::RoundTo): the nearest
    // multiple of n [I: RoundTo not read]
    let lua = sx.lua()?;
    let round_to = lua.create_function(|_, (acc, n): (f64, f64)| Ok(if n == 0.0 { acc } else { (acc / n + 0.5).floor() * n }))?;
    sx.m.raw_get::<Table>("VALUE_OP")?.raw_set("round_to", round_to)?;
    let pow: Function = lua.load(POW).set_name("=script.runtime pow").call(())?;
    sx.m.raw_set("pow", pow)?;
    // the ten most-called keywords of the area stay in Lua (the file says why)
    let require: Function = lua.globals().get("require")?;
    let hot: Function = require.call("simscript.handlers.runtime_hot")?;
    hot.call::<()>(sx.m.clone())?;
    tval_fallback(sx)
}

pub fn register(b: &mut Builder) {
    b.value("years_passed", |sx, _, _| years_since(sx, 2200.0));
    b.value("mid_game_years_passed", |sx, _, _| years_since(sx, 2300.0));
    b.value("end_game_years_passed", |sx, _, _| years_since(sx, 2400.0));
    b.value("days_passed", days_passed);
    b.value("has_base_skill", has_base_skill);
    b.value("fleet_power", fleet_power);
    b.value("num_owned_planets", num_colonies);
    b.value("num_colonies", num_colonies);
    b.setup(setup);
}

//! eval.lua's own handlers in Rust (the most called: and / or / not / hidden_trigger / exists /
//! has_global_flag ...). Each matches its Lua in `simscript/eval.lua` line for line; the rest of
//! eval.lua's handlers stay in Lua and are reached through the registry.

use crate::script::core::{err, Skip, Sx, R, TOOLTIP_PARAMS};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::{Lh, Stmt};
use mlua::Value;

/// yes(e): e.value.text ~= "no"
fn yes(e: &Stmt) -> bool {
    e.value.text() != Some("no")
}

fn t_and(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    sx.trigger_val(&e.value, ctx)
}

fn t_or(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    Ok(sx.holding_val(&e.value, ctx, true, Skip::None)? > 0)
}

fn t_not(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    Ok(sx.holding_val(&e.value, ctx, true, Skip::None)? == 0)
}

fn t_nand(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    Ok(!sx.trigger_val(&e.value, ctx)?)
}

fn t_custom_tooltip(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    match e.value.block() {
        None => Ok(true),
        Some(b) => sx.trigger(b, ctx, Skip::Static(TOOLTIP_PARAMS)),
    }
}

fn t_always(_: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    Ok(yes(e))
}

fn t_not_yes(_: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    Ok(!yes(e))
}

fn t_exists(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let text = e.value.text();
    let (found, sc) = sx.resolve(text.unwrap_or(""), ctx, Some(&e.lua))?;
    let r = found && matches!(&sc, Some(s) if !s.is_none());
    if !found {
        sx.miss("scope link", &format!("exists {}", text.unwrap_or("nil")), ctx, Some(&e.lua))?;
    }
    Ok(r)
}

fn t_is_same_value(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (f, sc) = sx.resolve(e.value.text().unwrap_or(""), ctx, Some(&e.lua))?;
    Ok(f && sc == sx.this(ctx)?)
}

fn t_has_global_flag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(t) = e.value.text() else { return err("attempt to index local 'text' (a nil value)") };
    let name = sx.flag_name(t, ctx, Some(&e.lua))?;
    sx.store_call("has_flag", (Value::Nil, name))
}

/// TRIG.has_modifier: sync(); E.has_modifier(ctx.this.kind, ctx.this.id, e.value.text or "")
fn t_has_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    sx.sync()?;
    let this = sx.this_some(ctx)?;
    let (k, id) = sx.kind_id(&this)?;
    let r = sx.e_call("has_modifier", (k, id, e.value.text().unwrap_or("")))?;
    Ok(crate::script::core::truthy(&r))
}

fn e_hidden_effect(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    match e.value.block() {
        Some(b) => sx.effect(b, ctx, Skip::None),
        None => Ok(()),
    }
}

fn e_noop(_: &Sx, _: &Stmt, _: &Ctx) -> R<()> {
    Ok(())
}

pub fn register(b: &mut Builder) {
    b.core_trigger("and", t_and);
    b.core_trigger("hidden_trigger", t_and);
    b.core_trigger("or", t_or);
    b.core_trigger("not", t_not);
    b.core_trigger("nor", t_not);
    b.core_trigger("nand", t_nand);
    b.core_trigger("custom_tooltip", t_custom_tooltip);
    b.core_trigger("custom_tooltip_fail", t_custom_tooltip);
    b.core_trigger("always", t_always);
    b.core_trigger("is_multiplayer", t_not_yes);
    b.core_trigger("is_ironman", t_not_yes);
    b.core_trigger("exists", t_exists);
    b.core_trigger("is_same_value", t_is_same_value);
    b.core_trigger("is_same_empire", t_is_same_value);
    b.core_trigger("has_global_flag", t_has_global_flag);
    b.core_trigger("has_modifier", t_has_modifier);
    b.core_effect("hidden_effect", e_hidden_effect);
    b.core_effect("custom_tooltip", e_noop);
    b.core_effect("tooltip", e_noop);
    b.core_effect("log", e_noop);
    b.core_effect("log_error", e_noop);
}

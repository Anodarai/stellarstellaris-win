//! Countries, situations, leaders and pop groups, and the property triggers with a scope check.

use mlua::Value;

use super::base::*;
use super::planets::carrier_of;
use crate::script::core::{num, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;

/// The country scope a trigger with a text value is asked of: (scope, readers, text), or None
/// (the trigger is then false).
pub fn country_text<'a, 's>(sx: &'s Sx, e: &'a Stmt, ctx: &Ctx) -> R<Option<(This, Rt, &'a str)>> {
    kind_text(sx, e, ctx, "country")
}

pub fn kind_text<'a, 's>(sx: &'s Sx, e: &'a Stmt, ctx: &Ctx, kind: &str) -> R<Option<(This, Rt, &'a str)>> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(None) };
    let Some(v) = e.value.text() else { return Ok(None) };
    if !t.is(kind) {
        return Ok(None);
    }
    Ok(Some((t, r, v)))
}

/// resource_stockpile_percent = { resource = r value <op> x } (CResourceStockpilePercentTrigger
/// 0x19adf80, a country): the stockpile over the country's maximum of the resource
/// (CStrategicResource::GetMaximumForCountry: the resource's max, its dynamic capacity and the
/// country's max modifiers: engine.economy.capacity); a resource without a max: false; a max of 0:
/// 42949.67295
fn resource_stockpile_percent(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") || e.value.text().is_some() {
        return Ok(false);
    }
    let (Some(res), Some(val)) = (param_text(e, "resource"), param(e, "value")) else { return Ok(false) };
    sx.sync()?;
    let capacity: Value = sx.module("engine.economy")?.get("capacity")?;
    let max = match capacity {
        Value::Function(f) => f.call::<Value>((t.id(sx)?, res))?,
        other => other,
    };
    if !truthy(&max) {
        return Ok(false);
    }
    let max = num(&max)?;
    if max < 0.0 {
        return Ok(false);
    }
    let f = if max == 0.0 { 42949.67295 } else { num(&r.v("stockpile", (t.id(sx)?, res))?)? / max };
    Ok(val.op.compare(f, value(sx, val, ctx)?))
}

/// has_country_resource = { type = r amount <op> x } (CHasCountryResourceTrigger 0x198e780, a
/// country): the stockpile (research from tech_status.stored_techpoints). The resource converter
/// path (`>` / `>=` of a country with a converter) is not modelled: no country has one in the saves
fn has_country_resource(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") || e.value.text().is_some() {
        return Ok(false);
    }
    let (Some(res), Some(amt)) = (param_text(e, "type"), param(e, "amount")) else { return Ok(false) };
    sx.sync()?;
    let have = num(&r.v("stockpile", (t.id(sx)?, res))?)?;
    Ok(amt.op.compare(have, value(sx, amt, ctx)?))
}

/// has_awareness <op> x (CAwarenessTrigger 0x19744d0, a country): `awareness` of a primitive
/// country (the IsPrimitive instance property: its type's `faction = { primitive = yes }` [I]);
/// another country: false
fn has_awareness(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    if !is_str(&r.v("country_type_flag", (t.id(sx)?, "faction", "primitive"))?, "yes") {
        return Ok(None);
    }
    Ok(Some(tonumber(&r.v("country_field", (t.id(sx)?, "awareness"))?).unwrap_or(0.0)))
}

/// has_special_project = <project> (CHasSpecialProjectTrigger 0x199b010, a country): a special
/// project of the key among `events = { special_project = { special_project = "x" } }`
/// has_event_chain = <chain> (CHasEventChainTrigger 0x1977850, a country): an active chain
/// (`events = { event_chain = { event_chain = "x" } }`; completed ones are not)
fn country_event(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    for b in r.l("country_events", (t.id(sx)?, kind))? {
        if is_str(&field(sx, &b, kind)?, v) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// has_edict = <edict> (CHasEdictTrigger 0x197e730, a country): in `edicts`, no date check
fn has_edict(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    r.b("has_edict", (t.id(sx)?, v))
}

/// num_ascension_perks / num_ascension_perk_slots <op> n (CNumAscensionPerksTrigger 0x19a8240 for
/// both, a country): the ascension perks adopted
fn num_ascension_perks(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    Ok(Some(r.l("country_list", (t.id(sx)?, "ascension_perks"))?.len() as f64))
}

/// num_rare_techs <op> n (CNumRareTechsTrigger 0x198fe60, a country)
fn num_rare_techs(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    opt_num(&r.v("num_rare_techs", t.id(sx)?)?)
}

/// A reader's number, or None for nil / false.
pub fn opt_num(v: &Value) -> R<Option<f64>> {
    if truthy(v) {
        Ok(Some(num(v)?))
    } else {
        Ok(None)
    }
}

/// has_active_tradition = <tradition or tradition swap> (CHasActiveTraditionTrigger 0x19a7500 ->
/// CCountry::HasActiveTradition 0x74c7a0, a country): the tradition is adopted, and its swap for
/// the country (the first tradition_swap whose trigger holds): the swap named; with the tradition
/// named, none applies or it inherits the effects
fn has_active_tradition(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    let (trad, swap) = r.v2("tradition_of", v)?;
    if !truthy(&trad) {
        return Ok(false);
    }
    if !has(&r.l("country_list", (t.id(sx)?, "traditions"))?, &trad) {
        return Ok(false);
    }
    let cctx = new_ctx(sx, &t.sc, "has_active_tradition")?;
    let mut active: Option<mlua::Table> = None;
    for s in r.l("tradition_swaps", trad)? {
        let Value::Table(s) = s else { continue };
        let trigger: Value = s.get("trigger")?;
        if !truthy(&trigger) || def_trigger(sx, &trigger, cctx.clone())? {
            active = Some(s);
            break;
        }
    }
    if truthy(&swap) {
        return Ok(match &active {
            Some(a) => same(&a.get::<Value>("name")?, &swap),
            None => false,
        });
    }
    Ok(match &active {
        None => true,
        Some(a) => truthy(&a.get::<Value>("inherit_effects")?),
    })
}

/// is_galactic_community_member = yes/no (CIsGalacticCommunityMemberTrigger 0x1a044c0)
/// (galactic community: `galactic_community = { members leader empire ... }`; none in the saves)
fn is_galactic_community_member(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") {
        return Ok(false);
    }
    sx.sync()?;
    Ok(is_bool(&r.v("gc_member", t.id(sx)?)?, yes(e)))
}

/// is_galactic_custodian / is_galactic_emperor = yes/no (0x1a07170 / 0x1a07250): the community's
/// leader is the country, without / with the Empire flag
fn gc_holder(sx: &Sx, e: &Stmt, ctx: &Ctx, want_empire: bool) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") {
        return Ok(false);
    }
    sx.sync()?;
    let (leader, empire) = r.v2("gc_leader", ())?;
    Ok((same(&leader, &t.id(sx)?) && is_bool(&empire, want_empire)) == yes(e))
}

/// eval.new_ctx for a resolution's block: its proposer and target
const RESOLUTION_HOLDS: &str = r#"
local eval = ...
local S, NONE = eval._internal.S, eval._internal.NONE
return function(block, proposer, tgt)
    local c = eval.new_ctx(proposer and S("country", proposer) or NONE,
        tgt and S("country", tgt) or NONE, nil, "is_active_resolution")
    return eval.trigger(block, c)
end
"#;

/// is_active_resolution = <resolution> (CIsActiveResolutionTrigger 0x1a064d0, any scope): the
/// newest passed resolution of the type, not superseded by a newer one of its category (unless the
/// category allows several), whose can_be_active holds
fn is_active_resolution(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    sx.sync()?;
    let holds = lua_fn(sx, "runtime.resolution_holds", RESOLUTION_HOLDS)?;
    r.b("is_active_resolution", (v, holds))
}

/// has_federation_type = <type> (CHasFederationTypeTrigger 0x1a17fa0, a federation):
/// `federation_progression = { federation_type }`
fn has_federation_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = kind_text(sx, e, ctx, "federation")? else { return Ok(false) };
    sx.sync()?;
    Ok(is_str(&r.v("federation_field", (t.id(sx)?, "federation_type"))?, v))
}

/// situation_progress <op> x (CSituationProgressTrigger 0x19c10e0, a situation): its `progress`
fn situation_progress(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    Ok(Some(tonumber(&r.v("situation_field", (t.id(sx)?, "progress"))?).unwrap_or(0.0)))
}

/// is_councilor = yes/no (CIsCouncilorTrigger 0x19beb90, a leader): the ruler, or in a council
/// position
fn is_councilor(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("leader") {
        return Ok(false);
    }
    sx.sync()?;
    Ok(is_bool(&r.v("is_councilor", t.id(sx)?)?, yes(e)))
}

/// eval.lua's property trigger: an engine property the world exposes as an attribute
/// (`E.get`; `is_country_type = default`, `is_ai = no`)
pub fn attribute(sx: &Sx, e: &Stmt, ctx: &Ctx, name: &'static str) -> R<bool> {
    let sc = sx.this_some(ctx)?;
    if sc.is_none() {
        return Ok(false);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&sc)?;
    let have = super::base::e(sx, "get", (k, id, name))?;
    Ok(match e.value.text() {
        Some(v @ ("yes" | "no")) => (is_str(&have, "yes") || is_bool(&have, true)) == (v == "yes"),
        Some(v) => !have.is_nil() && tostr(&have) == v,
        None => false,
    })
}

/// has_owner = yes/no on a ship (CHasOwnerTrigger 0x1948730: its fleet's owner exists); the other
/// scopes stay the property trigger's
fn has_owner(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let r = rt(sx)?;
    if t.is("ship") {
        let Some(r) = r else { return Ok(false) };
        sx.sync()?;
        let fleet = r.v("ship_fleet", t.id(sx)?)?;
        return Ok(!r.v("fleet_owner", fleet)?.is_nil() == yes(e));
    }
    attribute(sx, e, ctx, "has_owner")
}

// is_megastructure_type's scope check fails on a scope the property trigger answered for its
// owner or as `= no`: a megastructure only
fn scoped_property(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str, name: &'static str) -> R<bool> {
    if !sx.kind_is(&sx.this_some(ctx)?, kind) {
        return Ok(false);
    }
    attribute(sx, e, ctx, name)
}

/// The carrier of the scope, when it is a planet.
pub fn planet_carrier(sx: &Sx, t: &This, r: &Rt) -> R<Option<Value>> {
    let (kind, id) = carrier_of(sx, t, r)?;
    Ok(if is_str(&kind, "planet") { Some(id) } else { None })
}

pub fn register(b: &mut Builder) {
    b.trigger("resource_stockpile_percent", resource_stockpile_percent);
    b.trigger("has_country_resource", has_country_resource);
    numeric!(b, "has_awareness", &["country"], has_awareness);
    b.trigger("has_special_project", |sx, e, ctx| country_event(sx, e, ctx, "special_project"));
    b.trigger("has_event_chain", |sx, e, ctx| country_event(sx, e, ctx, "event_chain"));
    b.trigger("has_edict", has_edict);
    numeric!(b, "num_ascension_perks", &["country"], num_ascension_perks);
    numeric!(b, "num_ascension_perk_slots", &["country"], num_ascension_perks);
    numeric!(b, "num_rare_techs", &["country"], num_rare_techs);
    b.trigger("has_active_tradition", has_active_tradition);
    b.trigger("is_galactic_community_member", is_galactic_community_member);
    b.trigger("is_galactic_custodian", |sx, e, ctx| gc_holder(sx, e, ctx, false));
    b.trigger("is_galactic_emperor", |sx, e, ctx| gc_holder(sx, e, ctx, true));
    b.trigger("is_active_resolution", is_active_resolution);
    b.trigger("has_federation_type", has_federation_type);
    numeric!(b, "situation_progress", &["situation"], situation_progress);
    b.trigger("is_councilor", is_councilor);
    b.trigger("has_owner", has_owner);
    b.trigger("is_megastructure_type", |sx, e, ctx| scoped_property(sx, e, ctx, "megastructure", "is_megastructure_type"));
}

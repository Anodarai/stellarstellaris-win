//! The most used keywords of vanilla not reached by the 180-day run (docs/script_runtime.md,
//! "Vanilla keywords"): situations, federations, the galactic community and the galaxy setup.

use mlua::{Table, Value};

use super::base::*;
use crate::script::core::{num, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::tree::Stmt;

/// current_situation_approach = <approach> (CCurrentSituationApproachTrigger 0x19c2010): an
/// approach of the situation's type, and the situation's `approach`
fn current_situation_approach(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = super::countries::kind_text(sx, e, ctx, "situation")? else { return Ok(false) };
    sx.sync()?;
    let ty = r.v("situation_field", (t.id(sx)?, "type"))?;
    if !r.b("situation_has_approach", (ty, v))? {
        return Ok(false);
    }
    Ok(is_str(&r.v("situation_field", (t.id(sx)?, "approach"))?, v))
}

/// situation_monthly_progress <op> x (CSituationMonthlyProgressTrigger 0x19c1470): the latest
/// monthly progress (+0x220): engine.situations' computed one, else the saved
/// `last_month_progress` (as engine/situations.lua's own version read it)
fn situation_monthly_progress(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let loaded: Table = sx.lua()?.globals().get::<Table>("package")?.get("loaded")?;
    if let Value::Table(sit) = loaded.get::<Value>("engine.situations")? {
        if let Value::Table(monthly) = sit.get::<Value>("monthly")? {
            let m: Value = monthly.get(t.id(sx)?)?;
            if !m.is_nil() && !matches!(m, Value::Boolean(false)) {
                return Ok(Some(num(&m)? / 100000.0));
            }
        }
    }
    Ok(Some(tonumber(&r.v("situation_field", (t.id(sx)?, "last_month_progress"))?).unwrap_or(0.0)))
}

/// A federation trigger with a text value: (scope, readers, text) after the sync.
fn federation<'a, 's>(sx: &'s Sx, e: &'a Stmt, ctx: &Ctx) -> R<Option<(This, Rt, &'a str)>> {
    let found = super::countries::kind_text(sx, e, ctx, "federation")?;
    if found.is_some() {
        sx.sync()?;
    }
    Ok(found)
}

/// has_federation_law = <law> (CFederation::HasLaw 0x666e80): the law enacted in its category
fn has_federation_law(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = federation(sx, e, ctx)? else { return Ok(false) };
    let laws = r.v("federation_laws", t.id(sx)?)?;
    let Value::Table(laws) = laws else { return crate::script::core::err("bad argument #1 to 'pairs' (table expected)") };
    for pair in laws.pairs::<Value, Value>() {
        if is_str(&pair?.1, v) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// has_any_federation_law_in_category = <category> (0x1a18c10): a law enacted in the category
fn has_any_federation_law_in_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = federation(sx, e, ctx)? else { return Ok(false) };
    Ok(!index(&r.v("federation_laws", t.id(sx)?)?, v)?.is_nil())
}

/// has_federation_perk = <perk> (CHasFederationPerkTrigger 0x1a181b0): an unlocked perk's `type`
fn has_federation_perk(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = federation(sx, e, ctx)? else { return Ok(false) };
    Ok(has_str(&r.l("federation_perks", t.id(sx)?)?, v))
}

/// federation_cohesion <op> x (CFederationCohesionTrigger 0x1a17d60)
fn federation_cohesion(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    Ok(Some(tonumber(&r.v("federation_field", (t.id(sx)?, "cohesion"))?).unwrap_or(0.0)))
}

/// has_galactic_emperor / has_galactic_custodian = yes/no (0x1a07440 / 0x1a07330, any scope)
fn has_gc_holder(sx: &Sx, e: &Stmt, emperor: bool) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let (leader, empire) = r.v2("gc_leader", ())?;
    // `(leader ~= nil and empire) == yes(e)`: false == a boolean when there is no leader
    let have = if leader.is_nil() {
        Value::Boolean(false)
    } else if emperor {
        empire
    } else {
        Value::Boolean(!truthy(&empire))
    };
    Ok(is_bool(&have, yes(e)))
}

/// The galactic community's field.
fn gc_field(sx: &Sx, r: &Rt, key: &str) -> R<Value> {
    let gc = r.v("galactic_community", ())?;
    if !truthy(&gc) {
        return Ok(gc);
    }
    field(sx, &gc, key)
}

/// is_part_of_galactic_council = yes/no (0x1a04830): the community's leader, or in `council`
fn is_part_of_galactic_council(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let id = t.id(sx)?;
    let (leader, _) = r.v2("gc_leader", ())?;
    if same(&leader, &id) {
        return Ok(true);
    }
    for v in world_list(sx, gc_field(sx, r, "council")?)? {
        if tonumber(&v) == tonumber(&id) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// is_galactic_council_established = yes/no (0x1a063e0, any scope): `council_established` set
fn is_galactic_council_established(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let gc = r.v("galactic_community", ())?;
    let is = !gc.is_nil() && !field(sx, &gc, "council_established")?.is_nil();
    Ok(is == yes(e))
}

/// galactic_community_rank <op> n (CGalacticCommunityRankTrigger 0x1a06920): 1 + its index in
/// `members`, -1 when not a member
fn galactic_community_rank(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let id = t.id(sx)?;
    for (i, v) in world_list(sx, gc_field(sx, r, "members")?)?.iter().enumerate() {
        if tonumber(v) == tonumber(&id) {
            return Ok(Some((i + 1) as f64));
        }
    }
    Ok(Some(-1.0))
}

/// imperial_authority <op> x (CImperialAuthorityTrigger 0x1a07080, any scope)
fn imperial_authority(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    sx.sync()?;
    let v = tonumber(&gc_field(sx, &r, "imperial_authority")?).unwrap_or(0.0);
    Ok(e.op.compare(v, value(sx, e, ctx)?))
}

/// galaxy_size = <template> (CGalaxySizeTrigger 0x19b4fc0, any scope): `galaxy = { template }`
fn galaxy_size(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(v) = e.value.text() else { return Ok(false) };
    Ok(is_str(&r.v("galaxy_field", "template")?, v))
}

/// num_guaranteed_colonies <op> n (0x1959200, any scope)
fn num_guaranteed_colonies(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    let v = tonumber(&r.v("galaxy_field", "num_guaranteed_colonies")?).unwrap_or(0.0);
    Ok(e.op.compare(v, value(sx, e, ctx)?))
}

fn difficulty(name: &str) -> Option<f64> {
    ["civilian", "cadet", "ensign", "captain", "commodore", "admiral", "grand_admiral"].iter().position(|d| *d == name).map(|i| i as f64)
}

/// is_difficulty <op> <level> (CIsDifficultyTrigger 0x19776d0, any scope): EDifficulty of
/// `galaxy = { difficulty }`, a level name or a number on the right
fn is_difficulty(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    let Some(have) = difficulty(&tostr(&r.v("galaxy_field", "difficulty")?)) else { return Ok(false) };
    let want = match e.value.text().and_then(difficulty) {
        Some(w) => w,
        None => value(sx, e, ctx)?,
    };
    Ok(e.op.compare(have, want))
}

/// The galaxy setup's value of a setting: its field of `galaxy`; mid/end game and victory years
/// from mid_game_start, end_game_start, victory_year (-1: the defaults 100 / 200 / 300); an
/// unknown setting: -1
pub fn setup_value(r: &Rt, setting: &str) -> R<f64> {
    let spec = match setting {
        "mid_game_year" => Some(("mid_game_start", 100.0)),
        "end_game_year" => Some(("end_game_start", 200.0)),
        "victory_year" => Some(("victory_year", 300.0)),
        _ => None,
    };
    let key = spec.map_or(setting, |s| s.0);
    let mut v = tonumber(&r.v("galaxy_field", key)?);
    if let Some((_, default)) = spec {
        if v.is_none() || v == Some(-1.0) {
            v = Some(default);
        }
    }
    Ok(v.unwrap_or(-1.0))
}

/// check_galaxy_setup_value = { setting = x value <op> y } (CCheckGalaxySetupValueTrigger
/// 0x196b4c0, any scope)
fn check_galaxy_setup_value(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(r) = rt(sx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (Some(setting), Some(val)) = (param_text(e, "setting"), param(e, "value")) else { return Ok(false) };
    let have = setup_value(&r, setting)?;
    Ok(val.op.compare(have, value(sx, val, ctx)?))
}

/// its value (`complex_trigger_modifier = { trigger = check_galaxy_setup_value parameters = {
/// setting = x } }`): the setting's value
fn check_galaxy_setup_value_value(sx: &Sx, _: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let (Some(r), Some(e)) = (rt(sx)?, e) else { return Ok(Some(0.0)) };
    if !e.contains_key("key")? {
        return Ok(Some(0.0));
    }
    let e = sx.stmt(e)?;
    if e.value.text().is_some() {
        return Ok(Some(0.0));
    }
    match param_text(&e, "setting") {
        Some(setting) => Ok(Some(setup_value(&r, setting)?)),
        None => Ok(Some(0.0)),
    }
}

pub fn register(b: &mut Builder) {
    // is_situation_type = <type> (CSituationTypeTrigger 0x19c1630): the situation's `type`
    equals_field!(b, "is_situation_type", &["situation"], |sx, t, r| r.v("situation_field", (t.id(sx)?, "type")));
    b.trigger("current_situation_approach", current_situation_approach);
    // current_stage = <stage> (CCurrentStageTrigger 0x19c1970): the key of the situation's stage
    equals_field!(b, "current_stage", &["situation"], |sx, t, r| r.v("situation_stage_key", t.id(sx)?));
    numeric!(b, "situation_monthly_progress", &["situation"], situation_monthly_progress);
    b.trigger("has_federation_law", has_federation_law);
    b.trigger("has_any_federation_law_in_category", has_any_federation_law_in_category);
    b.trigger("has_federation_perk", has_federation_perk);
    numeric!(b, "federation_cohesion", &["federation"], federation_cohesion);
    b.trigger("has_galactic_emperor", |sx, e, _| has_gc_holder(sx, e, true));
    b.trigger("has_galactic_custodian", |sx, e, _| has_gc_holder(sx, e, false));
    yes_no!(b, "is_part_of_galactic_council", &["country"], is_part_of_galactic_council);
    b.trigger("is_galactic_council_established", is_galactic_council_established);
    numeric!(b, "galactic_community_rank", &["country"], galactic_community_rank);
    b.trigger("imperial_authority", imperial_authority);
    b.trigger("galaxy_size", galaxy_size);
    b.trigger("num_guaranteed_colonies", num_guaranteed_colonies);
    b.trigger("is_difficulty", is_difficulty);
    b.trigger("check_galaxy_setup_value", check_galaxy_setup_value);
    b.value("check_galaxy_setup_value", check_galaxy_setup_value_value);
}

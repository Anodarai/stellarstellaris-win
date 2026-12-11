//! `simscript/handlers/diplomacy.lua`: war, peace and diplomacy: triggers, scope links and
//! iterators about wars, relations, attitudes, pacts, rivals, access and borders, federations, the
//! galactic community, subjects and overlords (docs/script_diplomacy.md has each keyword's class,
//! its semantics in the GOG 4.5.2 build and what is approximated). The world is read through
//! `engine.diplomacy`, the same functions the AI's opinion and attitudes and the fleets' access
//! use.
//!
//! Numeric triggers (`num_rivals > 1`) are also values (`value = trigger:num_rivals`).

use mlua::{Table, Value};

use super::common::*;
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Block as Script, Stmt};
use crate::world::{Block, Value as W, World};

// ---------------------------------------------------------------------------------------------
// helpers

/// a block parameter's scope (`who = root`): the first matching statement whose text resolves
/// (not `diplomacy_common`'s, which takes the first statement only)
fn pscope(sx: &Sx, e: &Stmt, key: &str, ctx: &Ctx) -> R<Option<Scope>> {
    let Some(b) = e.value.block() else { return err("bad argument #1 to 'ipairs' (table expected)") };
    pscope_in(sx, b, key, ctx)
}

fn pscope_in(sx: &Sx, b: &Script, key: &str, ctx: &Ctx) -> R<Option<Scope>> {
    for x in &b.stmts {
        if &*x.lk != key {
            continue;
        }
        if let Some(text) = x.value.text() {
            let (found, sc) = sx.eval_resolve(text, ctx, x)?;
            if found {
                return Ok(sc);
            }
        }
    }
    Ok(None)
}

/// the id of `who = <country>` (a country scope, alive or not)
fn pcountry(sx: &Sx, e: &Stmt, key: &str, ctx: &Ctx) -> R<Option<f64>> {
    let w = pscope(sx, e, key, ctx)?;
    Ok(id_if(sx, w.as_ref(), "country"))
}

fn the<'a>(sc: Option<&'a Scope>) -> R<&'a Scope> {
    match sc {
        Some(s) => Ok(s),
        None => err("attempt to index a nil value (a scope)"),
    }
}

/// the id of a list's or a link's scope, when it is of this kind
fn at(sx: &Sx, sc: Option<&Scope>, kind: &str) -> R<Option<f64>> {
    Ok(id_if(sx, Some(the(sc)?), kind))
}

/// `a == b` where a is a value read and b a statement's text (either may be nil)
fn same_text(w: &World, a: Option<W>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(W::Text(t)), Some(b)) => w.str(t) == b,
        _ => false,
    }
}

/// a trigger `<k> = <country>` on a country scope: f(us, them)
fn pair(sx: &Sx, e: &Stmt, ctx: &Ctx, f: impl FnOnce(&Sx, f64, f64) -> R<bool>) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    let Some(them) = target(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    f(sx, us, them)
}

/// the country a `<trigger> = <target>` names
fn target(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<f64>> {
    let Some(text) = e.value.text() else { return Ok(None) };
    let (found, sc) = sx.eval_resolve(text, ctx, e)?;
    if !found {
        return Ok(None);
    }
    match id_if(sx, sc.as_ref(), "country") {
        Some(id) if alive(sx, id)? => Ok(Some(id)),
        _ => Ok(None),
    }
}

/// a yes/no trigger on a country scope: f(us). Another scope reads the null country (f false, so
/// `= no` holds), unless strict (the trigger tests the country first: false)
fn boolean(sx: &Sx, e: &Stmt, ctx: &Ctx, strict: bool, f: impl FnOnce(&Sx, f64) -> R<bool>) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else {
        return Ok(!strict && !yes(e));
    };
    sx.sync()?;
    Ok(f(sx, us)? == yes(e))
}

// ---------------------------------------------------------------------------------------------
// wars

fn war_obj(sx: &Sx, id: Option<f64>) -> R<Option<Block>> {
    match id {
        Some(id) => object(sx, "war", id),
        None => Ok(None),
    }
}

/// is_at_war = yes/no (CIsAt War::ActualEvaluate 0x1958260): the country's wars (CCountry +0x2bb4)
fn is_at_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    boolean(sx, e, ctx, false, |sx, us| d_true(sx, "at_war", us))
}

/// is_at_war_with = <c> (CIsAtWarWithTrigger 0x194e280): the relation's wars
fn is_at_war_with(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| d_true(sx, "at_war_with", (us, them)))
}

/// has_opinion_modifier = { who = <country> modifier = <key> } (a country): its relation with
/// `who` holds the opinion modifier (the relation's `modifier = { modifier = <key> }`). The
/// galactic community's galcom.61 removes opinion_fellow_galcom_member with it when a member
/// leaves, as the game's save shows. (engine/ethics/script.lua installed the same only while the
/// ethics evaluate.)
fn has_opinion_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let who = pcountry(sx, e, "who", ctx)?;
    let key = param_text(&e.value, "modifier");
    let (Some(who), Some(key)) = (who, key) else { return Ok(false) };
    sx.sync()?;
    let r = d_relation(sx, us, who)?;
    let w = sx.world()?;
    Ok(fblocks(&w, r, "modifier").into_iter().any(|m| fstr(&w, Some(m), "modifier").as_deref() == Some(key)))
}

fn months(days: f64) -> f64 {
    (days / 360.0).floor() * 12.0 + (lmod(days, 360.0) / 30.0).floor()
}

/// recently_lost_war = yes/no (CRecentlyLostWarTrigger 0x1958460): months since last_date_war_lost
/// <= TRUCE_YEARS * 12 (months: year * 12 + day of year / 30)
fn recently_lost_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(!yes(e)) };
    let lost = d_num(sx, "last_war_lost", us)?.unwrap_or(0.0);
    let truce_years = define(sx, "NGameplay", "TRUCE_YEARS", 10.0)?;
    Ok((months(today(sx)?) - months(lost) <= truce_years * 12.0) == yes(e))
}

/// years_of_peace <op> n, years_of_peace = { value <op> n delay = d } (CYearsOfPeaceTrigger
/// 0x19592b0): max(0, year(today) - delay - year(last_date_at_war))
fn years_of_peace(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let mut delay = 0.0;
    if e.value.text().is_none() {
        if let Some(x) = param(&e.value, "delay") {
            if x.value.text().is_some() {
                delay = value(sx, x, ctx)?;
            }
        }
    }
    let v = peace_years(sx, ctx, delay)?;
    compare_value(sx, v, e, ctx)
}

fn peace_years(sx: &Sx, ctx: &Ctx, delay: f64) -> R<Option<f64>> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(None) };
    let at = d_num(sx, "last_at_war", us)?.unwrap_or(0.0);
    let v = (today(sx)? / 360.0).floor() - delay - (at / 360.0).floor();
    Ok(Some(if v < 0.0 { 0.0 } else { v }))
}

/// the wars a country is in, as scopes
fn list_war(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(id) = at(sx, sc, "country")? else { return Ok(Vec::new()) };
    let ids = d_ids(sx, "wars_of", id)?;
    scopes_of(sx, "war", &ids)
}

fn list_war_participant(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(id) = at(sx, sc, "war")? else { return Ok(Vec::new()) };
    let ids = d_ids(sx, "war_participants", id)?;
    countries(sx, &ids)
}

fn war_side_list(sx: &Sx, sc: Option<&Scope>, side: &str) -> R<Vec<Scope>> {
    let Some(id) = at(sx, sc, "war")? else { return Ok(Vec::new()) };
    let ids = d_ids(sx, "war_side", (id, side))?;
    countries(sx, &ids)
}

/// is_war_participant = { who = <c> side = attackers / defenders / <country> }
/// (CIsWarParticipantTrigger 0x1998ef0): in a war scope, who is on the side (no side: in the war;
/// a country: on its side); in a country scope the country, and the war from `war = <target>`
fn is_war_participant(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (kind, id) = this_parts(sx, ctx)?;
    let (mut war, mut who) = (None, None);
    if &*kind == "war" {
        war = id;
        who = pcountry(sx, e, "who", ctx)?;
    } else if &*kind == "country" {
        who = id;
        let w = pscope(sx, e, "war", ctx)?;
        war = id_if(sx, w.as_ref(), "war");
    }
    let (Some(war), Some(who)) = (war, who) else { return Ok(false) };
    if war_obj(sx, Some(war))?.is_none() || !alive(sx, who)? {
        return Ok(false);
    }
    sx.sync()?;
    let side = param_text(&e.value, "side");
    let my = d_str(sx, "side_in", (war, who))?;
    match side {
        Some(s @ ("attackers" | "defenders")) => return Ok(my.as_deref() == Some(s)),
        None | Some("none") => return Ok(my.is_some()),
        _ => {}
    }
    let Some(other) = pcountry(sx, e, "side", ctx)? else { return Ok(false) };
    let os = d_str(sx, "side_in", (war, other))?;
    Ok(my.is_some() && os.is_some() && my == os)
}

/// the war's main attacker / defender (scopes.log `attacker`, `defender`): the side's participant
/// called as `primary`, else its first [I]
pub(super) fn main_of(sx: &Sx, war: Option<f64>, side: &str) -> R<Option<f64>> {
    let w = sx.world()?;
    let obj = war_obj(sx, war)?;
    let mut first = None;
    for p in blocks(&w, fblock(&w, obj, side)) {
        if let Some(c) = dref(&w, fld(&w, Some(p), "country")) {
            if fstr(&w, Some(p), "call_type").as_deref() == Some("primary") {
                return Ok(Some(c));
            }
            first = first.or(Some(c));
        }
    }
    Ok(first)
}

fn war_main_link(sx: &Sx, cur: Option<&Scope>, side: &str) -> R<Option<Scope>> {
    let cur = the(cur)?;
    if !kind_is(sx, cur, "war") {
        return Ok(None);
    }
    match main_of(sx, num_id(sx, cur), side)? {
        Some(c) => Ok(Some(s(sx, "country", c)?)),
        None => Ok(None),
    }
}

/// using_war_goal = { type = <wg> owner = <c> } (CUsingWarGoalTrigger 0x19c4470): the war goal of
/// the owner's side (its attackers' `attacker_war_goal`, else `defender_war_goal`) is of the type
fn war_goal_type(sx: &Sx, war: Option<f64>, side: &str) -> R<Option<W>> {
    let w = sx.world()?;
    let g = fblock(&w, war_obj(sx, war)?, &format!("{side}_war_goal"));
    Ok(fld(&w, g, "type"))
}

fn using_war_goal(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (kind, war) = this_parts(sx, ctx)?;
    if &*kind != "war" || war_obj(sx, war)?.is_none() {
        return Ok(false);
    }
    let Some(o) = pcountry(sx, e, "owner", ctx)? else { return Ok(false) };
    if !alive(sx, o)? {
        return Ok(false);
    }
    let want = param_text(&e.value, "type");
    let side = if d_str(sx, "side_in", (opt_num(war), o))?.as_deref() == Some("attackers") { "attacker" } else { "defender" };
    let Some(want) = want else { return Ok(false) };
    let t = war_goal_type(sx, war, side)?;
    let w = sx.world()?;
    Ok(same_text(&w, t, Some(want)))
}

/// is_total_war = yes/no (CIsTotalWarTrigger 0x19c4870): the attackers' war goal type has
/// `total_war = yes` (common/war_goals) [I: the flag's name, CWarGoalType +0x56c]
fn is_total_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (kind, war) = this_parts(sx, ctx)?;
    if &*kind != "war" {
        return Ok(false);
    }
    let t = war_goal_type(sx, war, "attacker")?;
    let t = tostr(&*sx.world()?, t);
    let d = def_of(sx, "common/war_goals", t.as_deref())?;
    let total = d.is_some_and(|d| dtext(&d, "total_war") == Some("yes"));
    Ok(total == yes(e))
}

/// attacker_war_exhaustion / defender_war_exhaustion <op> x (CAttackerWarExhaustionTrigger
/// 0x1958700 / 0x19588c0): the war's attacker_war_exhaustion (CWar +0x118 / +0x120)
fn war_exhaustion(sx: &Sx, ctx: &Ctx, key: &str) -> R<Option<f64>> {
    let (kind, war) = this_parts(sx, ctx)?;
    if &*kind != "war" {
        return Ok(None);
    }
    let obj = war_obj(sx, war)?;
    let w = sx.world()?;
    Ok(Some(fixed(fnum(&w, obj, key))))
}

// ---------------------------------------------------------------------------------------------
// relations

/// relation flags, `<trigger> = <country>`: the scope's relation towards it
/// (CCountry::GetRelationFlag)
fn flag_pair(sx: &Sx, e: &Stmt, ctx: &Ctx, flag: &str) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| d_true(sx, "flag", (us, them, flag)))
}

/// a pair trigger answered by `D[f](us, them)`
fn d_pair(sx: &Sx, e: &Stmt, ctx: &Ctx, f: &str) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| d_true(sx, f, (us, them)))
}

/// has_established_contact = <c> (CHasEstablishedContactTrigger 0x19793b0): itself, or bit 16
fn has_established_contact(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| Ok(us == them || d_true(sx, "flag", (us, them, "contact"))?))
}

/// has_closed_borders = <c> (CHasClosedBordersTrigger 0x19a3e20): bit 15 and
/// CCountry::CanControlAccessFor(this, target) (0x71c460: not a subject's or the overlord's, not
/// in one federation, no forced open borders, the target needs border access) [I: the subject
/// agreements' and the primitive rules are not ported]
fn has_closed_borders(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| {
        if !d_is(sx, "flag", (us, them, "closed_borders"))? {
            return Ok(false);
        }
        if d_num(sx, "overlord", us)? == Some(them) || d_num(sx, "overlord", them)? == Some(us) {
            return Ok(false);
        }
        if let Some(f) = d_num(sx, "federation", us)? {
            if d_num(sx, "federation", them)? == Some(f) {
                return Ok(false);
            }
        }
        // the target needs border access, or its type is playable (CCountryType flag bit 1)
        if !d_is(sx, "property", (them, "needs_border_access"))? && !d_is(sx, "type_key", (them, "playable", false))? {
            return Ok(false);
        }
        let r = d_relation(sx, us, them)?;
        let v = fld(&*sx.world()?, r, "forced_open_borders");
        let forced = d_num(sx, "date_days", lval(sx, v)?)?;
        match forced {
            Some(f) => Ok(!(f >= today(sx)?)),
            None => Ok(true),
        }
    })
}

/// is_hostile = <c> (CCountry::IsHostile 0x702100) [I: the relation's hostile flag; the parent
/// country, forced neutrality and diplomatic-wars rules are not ported]
fn is_hostile(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| {
        if us == them {
            return Ok(false);
        }
        if d_is(sx, "flag", (us, them, "neutral"))? || d_is(sx, "flag", (us, them, "friendly"))? {
            return Ok(false);
        }
        Ok(d_true(sx, "flag", (us, them, "hostile"))? || d_true(sx, "at_war_with", (us, them))?)
    })
}

/// has_relation_flag = { who = <c> flag = <name> } and reverse_has_relation_flag
/// (CHasRelationFlagTrigger 0x197d3f0): the relation's `flags = { name = date }` (of this towards
/// who, or of who towards this)
fn relation_flag(sx: &Sx, e: &Stmt, ctx: &Ctx, reverse: bool) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let us = this_country(sx, ctx)?;
    let them = pcountry(sx, e, "who", ctx)?;
    let name = param_text(&e.value, "flag");
    let (Some(us), Some(them), Some(name)) = (us, them, name) else { return Ok(false) };
    sx.sync()?;
    let rel = if reverse { d_relation(sx, them, us)? } else { d_relation(sx, us, them)? };
    let flags = fblock(&*sx.world()?, rel, "flags");
    let Some(flags) = flags else { return Ok(false) };
    // present: set (a timed flag is removed when it runs out, as engine.scriptstate's)
    let key = sx.flag_name(name, ctx, Some(&e.lua))?;
    Ok(!sx.world()?.fields(flags, &key).is_empty())
}

/// num_<pacts> <op> n (CNumDiplomacyRelationsTrigger<CDiplomacyCountryModule::GetNum*>
/// 0x19c8b30..0x19c8ef0): the diplomacy module's counters (UpdateDiplomaticCache)
fn num_pacts(sx: &Sx, ctx: &Ctx, field: &str) -> R<Option<f64>> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(Some(0.0)) };
    match d(sx, "counts", us)? {
        Value::Table(t) => Ok(vnum(&t.get::<Value>(field)?)),
        _ => err("attempt to index a nil value (D.counts)"),
    }
}

/// any_rival_country (CRivalCountryListBuilder): the diplomacy module's rivals, in order
fn list_rival_country(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(id) = at(sx, sc, "country")? else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for r in d_ids(sx, "rivals", id)? {
        if alive(sx, r)? {
            out.push(s(sx, "country", r)?);
        }
    }
    Ok(out)
}

/// trust = { who = <c> value <op> n } (CTrustTrigger 0x1960850): the relation's trust, truncated
fn trust(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let us = this_country(sx, ctx)?;
    let w = pcountry(sx, e, "who", ctx)?;
    let (Some(us), Some(them)) = (us, w) else { return Ok(false) };
    sx.sync()?;
    let r = d_relation(sx, us, them)?;
    let t = fnum(&*sx.world()?, r, "trust").unwrap_or(0.0);
    let t = if t >= 0.0 { t.floor() } else { -(-t).floor() };
    compare_value(sx, Some(t), e, ctx)
}

/// highest_threat <op> x (CHighestThreat 0x19b1f50 -> CDiplomacyCountryModule::GetLargestThreat
/// 0x6a3940): the largest threat of the relations towards the module's threats, at least 0
fn highest_threat(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(None) };
    let mut best = 0.0;
    for t in d_ids(sx, "threats", us)? {
        let r = d_relation(sx, us, t)?;
        let v = fixed(fnum(&*sx.world()?, r, "threat"));
        if v > best {
            best = v;
        }
    }
    Ok(Some(best))
}

/// `require("engine.ai.opinion").of(a, b)`
fn opinion(sx: &Sx, a: f64, b: f64) -> R<Value> {
    let f: mlua::Function = sx.module("engine.ai.opinion")?.get("of")?;
    f.call((a, b))
}

/// their_opinion = { who = <c> value <op> n } (CTheirOpinionTrigger 0x1961900): who's opinion of
/// this (engine.ai.opinion)
fn their_opinion(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let us = this_country(sx, ctx)?;
    let w = pcountry(sx, e, "who", ctx)?;
    let (Some(us), Some(w)) = (us, w) else { return Ok(false) };
    if !alive(sx, w)? {
        return Ok(false);
    }
    sx.sync()?;
    let v = vnum(&opinion(sx, w, us)?);
    compare_value(sx, v, e, ctx)
}

/// opinion_level = { who = <c> level <op> terrible/poor/neutral/good/excellent }
/// (COpinionLevelTrigger 0x1960e90, CalculateOpinion 0x1961450): the two opinions summed (ours of
/// who and who's of us), > OPINION_EXCELLENT excellent (4), > OPINION_GOOD good (3), <
/// OPINION_TERRIBLE terrible (0), >= OPINION_POOR neutral (2), else poor (1); compared as levels
fn opinion_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let us = this_country(sx, ctx)?;
    let w = pcountry(sx, e, "who", ctx)?;
    let x = param(&e.value, "level");
    let name = x.and_then(|x| x.value.text());
    let (Some(us), Some(w), Some(x), Some(name)) = (us, w, x, name) else { return Ok(false) };
    if !alive(sx, w)? {
        return Ok(false);
    }
    sx.sync()?;
    let a = crate::script::core::num(&opinion(sx, us, w)?)?;
    let b = crate::script::core::num(&opinion(sx, w, us)?)?;
    let sum = a + b;
    let def = |k: &str, d: f64| define(sx, "NGameplay", k, d);
    let lv = if sum > def("OPINION_EXCELLENT", 750.0)? {
        4.0
    } else if sum > def("OPINION_GOOD", 300.0)? {
        3.0
    } else if sum < def("OPINION_TERRIBLE", -750.0)? {
        0.0
    } else if sum >= def("OPINION_POOR", -300.0)? {
        2.0
    } else {
        1.0
    };
    let want = match name {
        "terrible" => 0.0,
        "poor" => 1.0,
        "neutral" => 2.0,
        "good" => 3.0,
        "excellent" => 4.0,
        _ => 5.0,
    };
    Ok(x.op.compare(lv, want))
}

/// has_casus_belli = { target = <c> type = <cb> } (CHasCasusBelliTrigger 0x19b99b0): not itself,
/// communications with the target, both types with `diplomatic_wars`; then the module's
/// `casus_belli = { { type owner country } }` towards the target (of the type, when given)
fn has_casus_belli(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let us = this_country(sx, ctx)?;
    let t = pcountry(sx, e, "target", ctx)?;
    let (Some(us), Some(t)) = (us, t) else { return Ok(false) };
    if !alive(sx, t)? || t == us {
        return Ok(false);
    }
    if !d_is(sx, "flag", (us, t, "communications"))? {
        return Ok(false);
    }
    if !d_is(sx, "type_key", (us, "diplomatic_wars", false))? || !d_is(sx, "type_key", (t, "diplomatic_wars", false))? {
        return Ok(false);
    }
    let want = param_text(&e.value, "type");
    let m = block_id(sx, &d(sx, "diplomacy_module", us)?)?;
    let w = sx.world()?;
    for cb in blocks(&w, fblock(&w, m, "casus_belli")) {
        if dref(&w, fld(&w, Some(cb), "country")) == Some(t) && want.map_or(true, |want| fstr(&w, Some(cb), "type").as_deref() == Some(want)) {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------------------------
// the AI's attitudes (CIsAttitudeTrigger<SIs*Impl>, 0x19e77b0..0x19eb5a0): the target valid, the
// scope's country has an AI, CCountryAI::GetAttitude(target) is the database's attitude of that
// name (CAIAttitudesDatabase::Init caches them by name)

fn attitude(sx: &Sx, e: &Stmt, ctx: &Ctx, names: &[&str]) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| {
        if !d_is(sx, "has_ai", us)? {
            return Ok(false);
        }
        Ok(d_str(sx, "attitude", (us, them))?.is_some_and(|a| names.contains(&a.as_str())))
    })
}

/// is_rival = <c> (CIsAttitudeTrigger<SIsRivalImpl> 0x19e8000): an AI, and CCountry::IsRivaling
fn is_rival(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| Ok(d_is(sx, "has_ai", us)? && d_true(sx, "is_rivaling", (us, them))?))
}

// ---------------------------------------------------------------------------------------------
// subjects and overlords

fn overlord_of(sx: &Sx, c: f64) -> R<Option<f64>> {
    let obj = country(sx, c)?;
    let w = sx.world()?;
    Ok(dref(&w, fld(&w, obj, "overlord")))
}

/// has_overlord = <c> (CHasOverlord 0x19b1ae0): this's overlord is the target
fn has_overlord(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| Ok(overlord_of(sx, us)? == Some(them)))
}

/// has_subject = <c> (CHasSubject 0x19b1160): the target's overlord is this
fn has_subject(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| Ok(overlord_of(sx, them)? == Some(us)))
}

/// has_any_overlord = yes/no (CHasAnyOverlord 0x19b1df0)
fn has_any_overlord(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    boolean(sx, e, ctx, true, |sx, us| Ok(d_num(sx, "overlord", us)?.is_some()))
}

/// subjects <op> n (CSubjectsTrigger 0x198f520): the count of the subjects array
fn subjects(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    match this_country(sx, ctx)? {
        Some(us) => Ok(Some(d_num(sx, "num_subjects", us)?.unwrap_or(0.0))),
        None => Ok(Some(0.0)),
    }
}

// ---------------------------------------------------------------------------------------------
// federations: the scope's federation (a country's, CScopeObjectReference::GetFederation)

pub(super) fn fed_of(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let (kind, id) = this_parts(sx, ctx)?;
    match (&*kind, id) {
        ("federation", Some(id)) => Ok(object(sx, "federation", id)?.map(|_| id)),
        ("country", Some(id)) => d_num(sx, "federation", id),
        _ => Ok(None),
    }
}

/// `D.fed_progression(f)` of the scope's federation
fn progression(sx: &Sx, ctx: &Ctx) -> R<Option<Block>> {
    match fed_of(sx, ctx)? {
        Some(f) => block_id(sx, &d(sx, "fed_progression", f)?),
        None => Ok(None),
    }
}

/// has_federation = yes/no (CHasFederationTrigger): the country's federation is valid
fn has_federation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(!yes(e)) };
    Ok(d_num(sx, "federation", us)?.is_some() == yes(e))
}

/// has_federation_type = <type> (CHasFederationTypeTrigger 0x1a17fa0): the progression's type
fn has_federation_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(p) = progression(sx, ctx)? else { return Ok(false) };
    let w = sx.world()?;
    Ok(same_text(&w, fld(&w, Some(p), "federation_type"), e.value.text()))
}

/// federation_level / federation_experience / federation_cohesion (0x1a183e0, 0x1a178d0,
/// 0x1a17d60): the progression's levels, experience, cohesion
fn federation_number(sx: &Sx, ctx: &Ctx, field: &str) -> R<Option<f64>> {
    let Some(p) = progression(sx, ctx)? else { return Ok(Some(0.0)) };
    let w = sx.world()?;
    Ok(Some(fixed(fnum(&w, Some(p), field))))
}

/// num_members / num_associates (0x1a18600 / 0x1a18810): the federation's arrays' counts
fn num_members(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let Some(f) = fed_of(sx, ctx)? else { return Ok(Some(0.0)) };
    let obj = object(sx, "federation", f)?;
    let w = sx.world()?;
    let n = list_nums(&w, fblock(&w, obj, "members")).into_iter().filter(|&x| x != NO_ID).count();
    Ok(Some(n as f64))
}

fn num_associates(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let Some(f) = fed_of(sx, ctx)? else { return Ok(Some(0.0)) };
    Ok(Some(d_ids(sx, "associates", f)?.len() as f64))
}

/// has_federation_perk = <perk> (0x1a181b0): a perk of the progression of that type
fn has_federation_perk(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(p) = progression(sx, ctx)? else { return Ok(false) };
    let w = sx.world()?;
    Ok(blocks(&w, fblock(&w, Some(p), "perks")).into_iter().any(|b| same_text(&w, fld(&w, Some(b), "type"), e.value.text())))
}

/// has_federation_law = <law> (CFederation::HasLaw): the law enacted in its category
fn has_federation_law(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = progression(sx, ctx)?;
    let w = sx.world()?;
    let Some(laws) = fblock(&w, p, "laws") else { return Ok(false) };
    let want = e.value.text();
    Ok(w.entries(laws).any(|i| w.key_of(i).is_some() && w.text(i).as_deref() == want))
}

/// has_any_federation_law_in_category = <category> (CFederationProgression::GetEnactedLaw)
fn has_any_federation_law_in_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let p = progression(sx, ctx)?;
    let w = sx.world()?;
    let Some(laws) = fblock(&w, p, "laws") else { return Ok(false) };
    Ok(w.field(laws, e.value.text().unwrap_or("")).is_some())
}

/// has_federation_setting = <setting> (CHasFederationSetting 0x1a18c40): the settings byte
fn has_federation_setting(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(f) = fed_of(sx, ctx)? else { return Ok(false) };
    d_is(sx, "fed_setting", (f, e.value.text().unwrap_or("")))
}

/// any_federation_ally (CFederationAllyListBuilder): the other members of the country's federation
fn list_federation_ally(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(id) = at(sx, sc, "country")? else { return Ok(Vec::new()) };
    let Some(f) = d_num(sx, "federation", id)? else { return Ok(Vec::new()) };
    let ids: Vec<f64> = d_ids(sx, "members", f)?.into_iter().filter(|&m| m != id).collect();
    countries(sx, &ids)
}

/// the federation of a federation or a country scope
fn fed_scope(sx: &Sx, sc: Option<&Scope>) -> R<Option<f64>> {
    let sc = the(sc)?;
    if let Some(f) = id_if(sx, Some(sc), "federation") {
        return Ok(Some(f));
    }
    match id_if(sx, Some(sc), "country") {
        Some(c) => d_num(sx, "federation", c),
        None => Ok(None),
    }
}

/// any_associate (CFederationListAssociatesBuilder)
fn list_associate(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(f) = fed_scope(sx, sc)? else { return Ok(Vec::new()) };
    let ids = d_ids(sx, "associates", f)?;
    countries(sx, &ids)
}

/// federation_leader (scopes.log: a federation's leading empire): its `leader`
fn link_federation_leader(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(f) = fed_scope(sx, cur)? else { return Ok(None) };
    let obj = object(sx, "federation", f)?;
    let l = {
        let w = sx.world()?;
        dref(&w, fld(&w, obj, "leader"))
    };
    match l {
        Some(l) if alive(sx, l)? => Ok(Some(s(sx, "country", l)?)),
        _ => Ok(None),
    }
}

/// any_federation (CFederationListBuilder): every federation
fn list_federation(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let ids: Vec<f64> = sx.world()?.all("federation").into_iter().map(f64::from).collect();
    scopes_of(sx, "federation", &ids)
}

// ---------------------------------------------------------------------------------------------
// the galactic community (CGalacticCommunity, CGameState +0x760)

pub(super) fn community(sx: &Sx) -> R<Option<Block>> {
    block_id(sx, &d(sx, "community", ())?)
}

/// is_galactic_community_member = yes/no (0x1a044b0): the members list
fn is_galactic_community_member(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    boolean(sx, e, ctx, false, |sx, us| d_true(sx, "gc_is_member", us))
}

/// is_part_of_galactic_council = yes/no (0x1a04820): the leader, or the council list
fn is_part_of_galactic_council(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (kind, id) = this_parts(sx, ctx)?;
    let mut r = false;
    if &*kind == "country" {
        if let Some(us) = id {
            r = d_num(sx, "gc_leader", ())? == Some(us) || d_ids(sx, "gc_council", ())?.contains(&us);
        }
    }
    Ok(r == yes(e))
}

/// is_galactic_emperor / is_galactic_custodian = yes/no (0x1a07250 / 0x1a07170): the leader when
/// the Galactic Empire is (not) formed, compared with the scope's country id (-1 for another
/// scope)
fn holder(sx: &Sx, e: &Stmt, ctx: &Ctx, empire: bool) -> R<bool> {
    let formed = matches!(d(sx, "gc_empire", ())?, Value::Boolean(b) if b == empire);
    let holder = if formed { d_num(sx, "gc_leader", ())?.unwrap_or(-1.0) } else { -1.0 };
    let (kind, id) = this_parts(sx, ctx)?;
    let id = match id {
        Some(id) if &*kind == "country" => id,
        _ => -1.0,
    };
    Ok((holder == id) == yes(e))
}

/// has_galactic_emperor = yes/no: there is such a leader
fn has_galactic_emperor(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let empire = d(sx, "gc_empire", ())?;
    if !truthy(&empire) {
        // (`nil and ...` is nil, equal to neither yes nor no)
        return Ok(matches!(empire, Value::Boolean(false)) && !yes(e));
    }
    Ok(d_num(sx, "gc_leader", ())?.is_some() == yes(e))
}

/// has_galactic_custodian = yes/no: there is such a leader
fn has_galactic_custodian(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let r = !d_is(sx, "gc_empire", ())? && d_num(sx, "gc_leader", ())?.is_some();
    Ok(r == yes(e))
}

/// is_galactic_council_established = yes/no (0x1a063e0): the council_established date set
fn is_galactic_council_established(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    Ok(d_is(sx, "gc_council_established", ())? == yes(e))
}

/// is_years_since_community_formation <op> n (0x1a05eb0): -1 when not formed, else the years
fn years_since_formation(sx: &Sx, _: &Ctx) -> R<Option<f64>> {
    let c = community(sx)?;
    let v = fld(&*sx.world()?, c, "community_formed");
    let Some(formed) = d_num(sx, "date_days", lval(sx, v)?)? else { return Ok(Some(-1.0)) };
    Ok(Some((today(sx)? / 360.0).floor() - (formed / 360.0).floor()))
}

/// is_active_resolution = <resolution> (CGalacticCommunity::IsResolutionActive 0x62bc10): the
/// newest passed resolution of the type, unless a newer one of the same category replaced it
/// [I: CResolutionType::CanBeActive and the category's stacking flag are not read]
fn is_active_resolution(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let Some(want) = e.value.text() else { return Ok(false) };
    match d(sx, "gc_passed_types", ())? {
        Value::Table(t) => {
            for x in t.sequence_values::<Value>() {
                if vstr(&x?).as_deref() == Some(want) {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        _ => err("attempt to get length of local 'passed' (a nil value)"),
    }
}

/// galactic_community_rank <op> n (0x1a06920): the place in `members` (kept in diplomatic weight
/// order by the game) + 1, -1 when not a member
fn galactic_community_rank(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let (kind, id) = this_parts(sx, ctx)?;
    let us = if &*kind == "country" { id } else { None };
    let members = d_ids(sx, "gc_members", ())?;
    let at = us.and_then(|us| members.iter().position(|&m| m == us));
    Ok(Some(at.map_or(-1.0, |i| (i + 1) as f64)))
}

/// num_council_positions <op> n (0x1a06790): the community's council size (`council_positions`,
/// CGalacticCommunity +0x2ec)
fn num_council_positions(sx: &Sx, _: &Ctx) -> R<Option<f64>> {
    let c = community(sx)?;
    let w = sx.world()?;
    Ok(Some(fnum(&w, c, "council_positions").unwrap_or(0.0)))
}

/// is_permanent_councillor = yes/no (0x1a06b10): in `permanent_council`
fn is_permanent_councillor(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (kind, id) = this_parts(sx, ctx)?;
    let us = match id {
        Some(id) if &*kind == "country" => id,
        _ => -1.0,
    };
    let c = community(sx)?;
    let w = sx.world()?;
    let r = list_nums(&w, fblock(&w, c, "permanent_council")).into_iter().any(|x| x != NO_ID && x == us);
    Ok(r == yes(e))
}

/// any_galcom_member (CGalcomMemberListBuilder)
fn list_galcom_member(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let ids = d_ids(sx, "gc_members", ())?;
    countries(sx, &ids)
}

/// any_council_member (CGalacticCouncilMemberListBuilder)
fn list_council_member(sx: &Sx, _: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let mut ids = Vec::new();
    let leader = d_num(sx, "gc_leader", ())?;
    ids.extend(leader);
    for c in d_ids(sx, "gc_council", ())? {
        if Some(c) != leader {
            ids.push(c);
        }
    }
    countries(sx, &ids)
}

// ---------------------------------------------------------------------------------------------
// borders

/// the system a scope is in (a planet's, a ship's fleet's, a fleet's, a system)
fn system_of(sx: &Sx, sc: &Scope) -> R<Option<f64>> {
    if kind_is(sx, sc, "system") {
        return Ok(num_id(sx, sc));
    }
    let f = sx.lua_fn(
        "diplomacy.system_of",
        "return function(kind, id) local E = rawget(_G, 'E') if E and E.system_of then local s = E.system_of(kind, id) if s then return tonumber(s) end end return nil end",
    )?;
    let (k, id) = sx.kind_id(sc)?;
    f.call((k, id))
}

fn system_owner(sx: &Sx, system: f64) -> R<Option<f64>> {
    d_num(sx, "system_owner", system)
}

/// is_within_borders_of = <c> (CIsWithinBordersOfTrigger 0x194c540), is_inside_border = <c>
/// (CIsInsideBorder 0x195c5e0): the owner of the scope's system is the target
fn within(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(them) = target(sx, e, ctx)? else { return Ok(false) };
    if sx.this(ctx)?.is_some_and(|s| s.is_none()) {
        return Ok(false);
    }
    sx.sync()?;
    let this = sx.this_some(ctx)?;
    match system_of(sx, &this)? {
        Some(system) => Ok(system_owner(sx, system)? == Some(them)),
        None => Ok(false),
    }
}

/// is_neighbor_of = <c> (CIsNeighborOfTrigger<SNeighborOfImpl> 0x19e7090): a country: its
/// relation towards the target borders (bit 4); another scope: its system borders the target's
/// (CCountryBorderManager::CalcIsBorderingSystem: owned by it or a hyperlane away [I])
fn is_neighbor_of(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(them) = target(sx, e, ctx)? else { return Ok(false) };
    if sx.this(ctx)?.is_some_and(|s| s.is_none()) {
        return Ok(false);
    }
    sx.sync()?;
    let this = sx.this_some(ctx)?;
    if kind_is(sx, &this, "country") {
        return d_is(sx, "flag", (sx.id_of(&this)?, them, "borders"));
    }
    let Some(system) = system_of(sx, &this)? else { return Ok(false) };
    if system_owner(sx, system)? == Some(them) {
        return Ok(true);
    }
    let obj = object(sx, "system", system)?;
    let lanes: Vec<f64> = {
        let w = sx.world()?;
        blocks(&w, fblock(&w, obj, "hyperlane")).into_iter().filter_map(|h| fnum(&w, Some(h), "to")).collect()
    };
    for to in lanes {
        if system_owner(sx, to)? == Some(them) {
            return Ok(true);
        }
    }
    Ok(false)
}

// ---------------------------------------------------------------------------------------------
// claims

/// the game rule can_add_claim (CGameRules::CanAddClaim 0x5b9570): this = the system, root = the
/// claimer
fn can_add_claim(sx: &Sx, system: f64, us: f64) -> R<bool> {
    let f = sx.lua_fn(
        "diplomacy.can_add_claim",
        r#"
local eval = ...
return function(sid, us)
    local defs = require("engine.defs")
    local d = defs.get("common/game_rules", "can_add_claim")
    if not d then return true end
    local S = eval._internal.S
    local ctx = eval.new_ctx(S("system", sid), nil, nil, d.file)
    ctx.root = S("country", us)
    local ok, holds = pcall(eval.trigger, d.block, ctx)
    return ok and holds == true
end
"#,
    )?;
    Ok(truthy(&f.call::<Value>((system, us))?))
}

/// the country's intel level of a system (its `intel_level` list by system index, as the
/// pathfinder's DoesSystemRequireExplorationCached reads it) [I: CCountry::GetIntelLevel]
fn intel_level(sx: &Sx, us: f64, system: f64) -> R<f64> {
    let obj = country(sx, us)?;
    let w = sx.world()?;
    let Some(block) = fblock(&w, obj, "intel_level") else { return Ok(0.0) };
    let index = lmod(system, 16777216.0) as usize;
    Ok(w.list(block).get(index).and_then(|v| crate::world::lua_tonumber(v.as_bytes())).unwrap_or(0.0))
}

/// CGalacticObject::IsClaimableBy(system, us, true, true) (0x864b50): not ours (its primary
/// starbase's owner, else its owner), some intel, an owner we have communications with, and the
/// game rule can_add_claim (the war-ally test is skipped for potential claims)
fn claimable_by(sx: &Sx, system: f64, us: f64) -> R<bool> {
    let owner = system_owner(sx, system)?;
    if owner == Some(us) {
        return Ok(false);
    }
    if intel_level(sx, us, system)? == 0.0 {
        return Ok(false);
    }
    let Some(owner) = owner else { return Ok(false) };
    if !alive(sx, owner)? {
        return Ok(false);
    }
    if !d_is(sx, "flag", (us, owner, "communications"))? {
        return Ok(false);
    }
    can_add_claim(sx, system, us)
}

/// the system's claim blocks (`claims = { { owner claims } }`)
fn claim_blocks(sx: &Sx, system: f64) -> R<Vec<Block>> {
    let obj = object(sx, "system", system)?;
    let w = sx.world()?;
    Ok(blocks(&w, fblock(&w, obj, "claims")))
}

/// a valid claim of us on the system [I: CClaim::IsValid]
fn has_claim_on(sx: &Sx, system: f64, us: f64) -> R<bool> {
    let claims = claim_blocks(sx, system)?;
    let w = sx.world()?;
    Ok(claims.into_iter().any(|c| fnum(&w, Some(c), "owner") == Some(us) && fnum(&w, Some(c), "claims").unwrap_or(0.0) > 0.0))
}

fn claim_on_any(sx: &Sx, of: f64, us: f64) -> R<bool> {
    for system in d_ids(sx, "systems_of", of)? {
        if has_claim_on(sx, system, us)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// CCountry::CanMakePotentialClaimOnCountry(us, other) (0x72ea70): the other's capital system is
/// claimable, or we already claim one of its systems
fn potential_claim_on(sx: &Sx, us: f64, other: f64) -> R<bool> {
    let f = sx.lua_fn(
        "diplomacy.capital_system",
        "return function(other) local E = rawget(_G, 'E') local cap = E and E.get('country', other, 'capital') return cap and E.system_of and tonumber(E.system_of('planet', cap)) or nil end",
    )?;
    let capital: Option<f64> = f.call(other)?;
    if let Some(c) = capital {
        if claimable_by(sx, c, us)? {
            return Ok(true);
        }
    }
    claim_on_any(sx, other, us)
}

/// the claims of us on a system (CGalacticObject::GetClaimsBy)
fn claims_on(sx: &Sx, system: f64, us: f64) -> R<f64> {
    let claims = claim_blocks(sx, system)?;
    let w = sx.world()?;
    for c in claims {
        if fnum(&w, Some(c), "owner") == Some(us) {
            return Ok(fnum(&w, Some(c), "claims").unwrap_or(0.0));
        }
    }
    Ok(0.0)
}

/// has_claim = <system / planet / country> (CHasClaimTrigger 0x19ac130): a valid claim on the
/// system (a planet's system); a country: CDiplomacyCountryModule::HasClaim, a claim on one of its
/// systems [I]
fn has_claim(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    let Some(text) = e.value.text() else { return Ok(false) };
    let (found, t) = sx.eval_resolve(text, ctx, e)?;
    let t = match t {
        Some(t) if found && !t.is_none() => t,
        _ => return Ok(false),
    };
    sx.sync()?;
    let id = num_id(sx, &t);
    if let Some(id) = id {
        if kind_is(sx, &t, "system") {
            return has_claim_on(sx, id, us);
        }
    }
    if kind_is(sx, &t, "planet") {
        return match system_of(sx, &t)? {
            Some(system) => has_claim_on(sx, system, us),
            None => Ok(false),
        };
    }
    if let Some(id) = id {
        if kind_is(sx, &t, "country") {
            return claim_on_any(sx, id, us);
        }
    }
    Ok(false)
}

/// num_claims_on_system = { target = <system> value <op> n } (CNumClaimsOnSystem 0x1a14140): our
/// claims' count on the system
fn num_claims_on_system(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let us = this_country(sx, ctx)?;
    let system = match pscope(sx, e, "target", ctx)? {
        Some(t) => system_of(sx, &t)?,
        None => None,
    };
    let (Some(us), Some(system)) = (us, system) else { return Ok(false) };
    let n = claims_on(sx, system, us)?;
    compare_value(sx, Some(n), e, ctx)
}

/// has_potential_claims = yes/no (CHasPotentialClaimsTrigger 0x19ac650 ->
/// CCountry::HasPotentialClaimTarget 0x72e9c0): over the country's relations
fn has_potential_claims(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let mut r = false;
    if let Some(us) = this_country(sx, ctx)? {
        sx.sync()?;
        let f: mlua::Function = dmod(sx)?.get("relations_of")?;
        let (_, list): (Value, mlua::Table) = f.call(us)?;
        for rel in list.sequence_values::<Value>() {
            let rel = block_id(sx, &rel?)?;
            let other = fnum(&*sx.world()?, rel, "country");
            if let Some(other) = other {
                if alive(sx, other)? && potential_claim_on(sx, us, other)? {
                    r = true;
                    break;
                }
            }
        }
    }
    Ok(r == yes(e))
}

// ---------------------------------------------------------------------------------------------

// ---------------------------------------------------------------------------------------------
// values with parameters (`complex_trigger_modifier = { trigger = <name> parameters = { ... } }`,
// eval.TVAL: e.value is the parameter block)

/// the scope the parameter block's `key` names
fn value_scope(sx: &Sx, e: Option<&Table>, key: &str, ctx: &Ctx) -> R<Option<Scope>> {
    let Some(e) = e else { return err("attempt to index local 'e' (a nil value)") };
    let Value::Table(v) = e.get::<Value>("value")? else { return Ok(None) };
    if !v.raw_get::<Value>("text")?.is_nil() {
        return Ok(None);
    }
    let b = sx.block(&v)?;
    pscope_in(sx, &b, key, ctx)
}

/// num_claims_on_system (`target`), as its trigger reads it
fn value_num_claims_on_system(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let us = this_country(sx, ctx)?;
    let system = match value_scope(sx, e, "target", ctx)? {
        Some(t) => system_of(sx, &t)?,
        None => None,
    };
    let (Some(us), Some(system)) = (us, system) else { return Ok(None) };
    sx.sync()?;
    Ok(Some(claims_on(sx, system, us)?))
}

/// num_favors (`target`): the favors we hold on the target, our relation's `num_favors`
/// (CNumFavorsTrigger 0x3be6110, the relation's +0x108 [V]; the trigger is
/// handlers/general_systems.lua's)
fn value_num_favors(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let us = this_country(sx, ctx)?;
    let t = value_scope(sx, e, "target", ctx)?;
    let (Some(us), Some(them)) = (us, id_if(sx, t.as_ref(), "country")) else { return Ok(None) };
    sx.sync()?;
    let r = d_relation(sx, us, them)?;
    Ok(Some(fnum(&*sx.world()?, r, "num_favors").unwrap_or(0.0)))
}

/// opinion (`who`): the scope country's opinion of who (engine.ai.opinion, the opinion
/// trigger's)
fn value_opinion(sx: &Sx, ctx: &Ctx, e: Option<&Table>) -> R<Option<f64>> {
    let us = this_country(sx, ctx)?;
    let w = value_scope(sx, e, "who", ctx)?;
    let (Some(us), Some(who)) = (us, id_if(sx, w.as_ref(), "country")) else { return Ok(None) };
    if !alive(sx, who)? {
        return Ok(None);
    }
    sx.sync()?;
    Ok(vnum(&opinion(sx, us, who)?))
}

pub fn register(b: &mut Builder) {
    b.value("num_claims_on_system", value_num_claims_on_system);
    b.value_absent("num_favors", value_num_favors);
    b.value("opinion", value_opinion);
    b.trigger_value("years_of_peace", |sx, ctx| {
        sx.sync()?;
        Ok(peace_years(sx, ctx, 0.0)?.unwrap_or(0.0))
    });
    // the fleets' access (engine.diplomacy fills the pathfinder's and the movement's hooks)
    b.setup(|sx| sx.mcall::<()>("engine.diplomacy", "install_access_hooks", ()));

    macro_rules! with {
        ($f:ident, $($name:literal => $arg:expr),+ $(,)?) => {
            $(b.trigger($name, |sx, e, ctx| $f(sx, e, ctx, $arg));)+
        };
    }

    b.trigger("is_at_war", is_at_war);
    b.trigger("is_at_war_with", is_at_war_with);
    b.trigger("has_opinion_modifier", has_opinion_modifier);
    b.trigger("recently_lost_war", recently_lost_war);
    b.trigger("years_of_peace", years_of_peace);
    b.list("war", list_war);
    b.list("war_participant", list_war_participant);
    b.list("attacker", |sx, sc, _| war_side_list(sx, sc, "attackers"));
    b.list("defender", |sx, sc, _| war_side_list(sx, sc, "defenders"));
    b.trigger("is_war_participant", is_war_participant);
    b.link("attacker", |sx, cur, _| war_main_link(sx, cur, "attackers"));
    b.link("defender", |sx, cur, _| war_main_link(sx, cur, "defenders"));
    b.trigger("using_war_goal", using_war_goal);
    b.trigger("is_total_war", is_total_war);
    num_trigger!(b, "attacker_war_exhaustion", |sx, ctx| war_exhaustion(sx, ctx, "attacker_war_exhaustion"));
    num_trigger!(b, "defender_war_exhaustion", |sx, ctx| war_exhaustion(sx, ctx, "defender_war_exhaustion"));

    with!(flag_pair,
        "has_embassy" => "embassy",                    // CHasEmbassyTrigger 0x19a2ef0, bit 18
        "has_defensive_pact" => "defensive_pact",      // CCountry::HasDefensivePactWith 0x7032e0, bit 5
        "has_non_aggression_pact" => "non_aggression_pledge", // CHasNonAggressionPactTrigger 0x19a17e0, bit 10
        "is_guaranteeing" => "guarantee",              // CCountry::IsGuaranteedBy(target, this) 0x703280, bit 8
        "is_forced_friendly" => "friendly",            // CHasForcedRelationTrigger<SHasForcedFriendlyImpl>, bit 2
        "is_forced_neutral" => "neutral",              // <SHasForcedNeutralityImpl>, bit 1
    );
    b.trigger("has_established_contact", has_established_contact);
    // the pacts a federation may grant (CRelation::Has*(true)); has_rival = <c> (CHasRival
    // 0x19b07f0): CCountry::IsRivaling; has_truce = <c> (CHasTruceTrigger 0x1988a60):
    // CCountry::HasTruceWith; has_association_status = <c> (CCountry::HasAssociateStatusWith
    // 0x716860)
    with!(d_pair,
        "has_commercial_pact" => "has_commercial_pact",
        "has_research_agreement" => "has_research_agreement",
        "has_migration_access" => "has_migration_pact",
        "has_diplo_migration_treaty" => "has_migration_pact",
        "has_rival" => "is_rivaling",
        "has_truce" => "has_truce",
        "has_association_status" => "associate",
    );
    b.trigger("has_closed_borders", has_closed_borders);
    b.trigger("is_hostile", is_hostile);
    with!(relation_flag, "has_relation_flag" => false, "reverse_has_relation_flag" => true);
    num_trigger!(b, "num_defensive_pacts", |sx, ctx| num_pacts(sx, ctx, "defensive_pacts"));
    num_trigger!(b, "num_guarantees", |sx, ctx| num_pacts(sx, ctx, "guarantees"));
    num_trigger!(b, "num_non_aggression_pacts", |sx, ctx| num_pacts(sx, ctx, "naps"));
    num_trigger!(b, "num_commercial_pacts", |sx, ctx| num_pacts(sx, ctx, "commercial_pacts"));
    num_trigger!(b, "num_waystation_pacts", |sx, ctx| num_pacts(sx, ctx, "waystation_pacts"));
    num_trigger!(b, "num_research_agreements", |sx, ctx| num_pacts(sx, ctx, "research_agreements"));
    num_trigger!(b, "num_migration_pacts", |sx, ctx| num_pacts(sx, ctx, "migration_pacts"));
    num_trigger!(b, "num_rivals", |sx, ctx| num_pacts(sx, ctx, "rivalries"));
    num_trigger!(b, "num_closed_borders", |sx, ctx| num_pacts(sx, ctx, "closed_borders"));
    num_trigger!(b, "num_truces", |sx, ctx| num_pacts(sx, ctx, "truces"));
    b.list("rival_country", list_rival_country);
    b.trigger("trust", trust);
    num_trigger!(b, "highest_threat", highest_threat);
    b.trigger("their_opinion", their_opinion);
    b.trigger("opinion_level", opinion_level);
    b.trigger("has_casus_belli", has_casus_belli);

    with!(attitude,
        "is_hostile_to" => &["hostile"],
        "is_friendly_to" => &["friendly"],
        "is_protective_to" => &["protective"],
        "is_domineering_to" => &["domineering"],
        "is_cordial_to" => &["cordial"],
        "is_threatened_to" => &["threatened"],
        "is_overlord_to" => &["overlord"],
        "is_loyal_to" => &["loyal"],
        "is_disloyal_to" => &["disloyal"],
        "is_angry_to" => &["angry"],
        "is_berserker_to" => &["berserker"],
        "is_enigmatic_to" => &["enigmatic"],
        "is_patronizing_to" => &["patronizing"],
        "is_custodial_to" => &["custodial"],
        "is_dismissive_to" => &["dismissive"],
        "is_imperious_to" => &["imperious"],
        "is_arrogant_to" => &["arrogant"],
        "is_belligerent_to" => &["belligerent"],
        // unfriendly: unfriendly or rival; neutral: wary, receptive or neutral
        "is_unfriendly_to" => &["unfriendly", "rival"],
        "is_neutral_to" => &["wary", "receptive", "neutral"],
    );
    b.trigger("is_rival", is_rival);

    b.trigger("has_overlord", has_overlord);
    b.trigger("has_subject", has_subject);
    b.trigger("has_any_overlord", has_any_overlord);
    num_trigger!(b, "subjects", subjects);

    b.trigger("has_federation", has_federation);
    b.trigger("has_federation_type", has_federation_type);
    num_trigger!(b, "federation_level", |sx, ctx| federation_number(sx, ctx, "levels"));
    num_trigger!(b, "federation_experience", |sx, ctx| federation_number(sx, ctx, "experience"));
    num_trigger!(b, "federation_cohesion", |sx, ctx| federation_number(sx, ctx, "cohesion"));
    num_trigger!(b, "num_members", num_members);
    num_trigger!(b, "num_associates", num_associates);
    b.trigger("has_federation_perk", has_federation_perk);
    b.trigger("has_federation_law", has_federation_law);
    b.trigger("has_any_federation_law_in_category", has_any_federation_law_in_category);
    b.trigger("has_federation_setting", has_federation_setting);
    b.list("federation_ally", list_federation_ally);
    b.list("associate", list_associate);
    b.link("federation_leader", link_federation_leader);
    b.list("federation", list_federation);

    b.trigger("is_galactic_community_member", is_galactic_community_member);
    b.trigger("is_part_of_galactic_council", is_part_of_galactic_council);
    with!(holder, "is_galactic_emperor" => true, "is_galactic_custodian" => false);
    b.trigger("has_galactic_emperor", has_galactic_emperor);
    b.trigger("has_galactic_custodian", has_galactic_custodian);
    b.trigger("is_galactic_council_established", is_galactic_council_established);
    num_trigger!(b, "is_years_since_community_formation", years_since_formation);
    b.trigger("is_active_resolution", is_active_resolution);
    num_trigger!(b, "galactic_community_rank", galactic_community_rank);
    num_trigger!(b, "num_council_positions", num_council_positions);
    b.trigger("is_permanent_councillor", is_permanent_councillor);
    b.list("galcom_member", list_galcom_member);
    b.list("council_member", list_council_member);

    b.trigger("is_within_borders_of", within);
    b.trigger("is_inside_border", within);
    b.trigger("is_neighbor_of", is_neighbor_of);

    b.trigger("has_claim", has_claim);
    b.trigger("num_claims_on_system", num_claims_on_system);
    b.trigger("has_potential_claims", has_potential_claims);
}

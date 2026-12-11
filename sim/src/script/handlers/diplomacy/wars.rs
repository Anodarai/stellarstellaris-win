//! `simscript/handlers/diplomacy_wars.lua`: wars (docs/script_diplomacy.md): declaring, joining
//! and leaving them, war goals, war exhaustion, proxy wars, the hypothetical war's participants.
//!
//! The war is the save's `war = { <id> = { name start_date attackers defenders battles
//! attacker_war_goal defender_war_goal have_defender_war_goal instigator peak_participants
//! attacker_war_exhaustion defender_war_exhaustion ... } }` (CWar::WriteMembers 0x213a240 [V]), a
//! participant `{ call_type country caller fleets_gone_mia }` (SWarParticipant 0x2156160), a war
//! goal `{ type war actor target win }` (CWarGoal 0x21467e0); each relation between the sides
//! lists the war in `wars`.

use mlua::{Table, Value};

use super::base::main_of;
use super::common::*;
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::{Ctx, F};
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::{Stmt, Val};
use crate::world::{lua_tostring, Block, Token};

const SIDES: [&str; 2] = ["attackers", "defenders"];

// ---------------------------------------------------------------------------------------------
// helpers

fn war_obj(sx: &Sx, w: f64) -> R<Option<Block>> {
    object(sx, "war", w)
}

fn side_of(sx: &Sx, w: f64, c: f64) -> R<Option<String>> {
    d_str(sx, "side_in", (w, c))
}

fn war_side(sx: &Sx, w: f64, side: &str) -> R<Vec<f64>> {
    d_ids(sx, "war_side", (w, side))
}

fn wars_of(sx: &Sx, c: f64) -> R<Vec<f64>> {
    d_ids(sx, "wars_of", c)
}

fn other_side(side: Option<&str>) -> &'static str {
    if side == Some("attackers") {
        "defenders"
    } else {
        "attackers"
    }
}

/// the relations of a country and every country on the other side list (or drop) the war
fn link(sx: &Sx, w: f64, c: f64, on: bool) -> R<()> {
    let Some(side) = side_of(sx, w, c)? else { return Ok(()) };
    for o in war_side(sx, w, other_side(Some(&side)))? {
        for (a, b) in [(c, o), (o, c)] {
            let Some(r) = relation(sx, a, b, on)? else { continue };
            let world = sx.world()?;
            if on {
                list_add(&world, r, "wars", w)?;
            } else {
                list_remove(&world, Some(r), "wars", w);
                if fblock(&world, Some(r), "wars").is_some_and(|l| world.list(l).is_empty()) {
                    remove_key(&world, Some(r), "wars");
                }
            }
        }
    }
    Ok(())
}

/// a participant added to a side (CWar::AddAttacker / AddDefender): `{ call_type country caller
/// fleets_gone_mia }`, the relations linked, peak_participants kept, last_date_at_war set
fn add_participant(sx: &Sx, w: f64, side: &str, c: f64, call: &str, caller: Option<f64>) -> R<bool> {
    let wo = war_obj(sx, w)?;
    let Some(wo) = wo else { return Ok(false) };
    if side_of(sx, w, c)?.is_some() {
        return Ok(false);
    }
    {
        let world = sx.world()?;
        let list = world.child(wo, side)?;
        let p = Tree::new().text("call_type", call).num("country", c).num("caller", caller.unwrap_or(NO_ID)).num("fleets_gone_mia", 0.0).build(&world)?;
        world.push_block(list, p)?;
    }
    link(sx, w, c, true)?;
    let n = (war_side(sx, w, "attackers")?.len() + war_side(sx, w, "defenders")?.len()) as f64;
    {
        let world = sx.world()?;
        if n > fnum(&world, Some(wo), "peak_participants").unwrap_or(0.0) {
            set_num(&world, wo, "peak_participants", n)?;
        }
    }
    let country = country(sx, c)?;
    let date = date_text(sx, None)?;
    set_text(&*sx.world()?, need(country)?, "last_date_at_war", &date)?;
    Ok(true)
}

/// CWar::RemoveParticipant: off its side, the relations unlinked
fn remove_participant(sx: &Sx, w: f64, c: f64) -> R<bool> {
    let Some(wo) = war_obj(sx, w)? else { return Ok(false) };
    let Some(side) = side_of(sx, w, c)? else { return Ok(false) };
    link(sx, w, c, false)?;
    let world = sx.world()?;
    let list = need(fblock(&world, Some(wo), &side))?;
    for p in world.blocks(list).into_iter().rev() {
        if dref(&world, world.field(p, "country")) == Some(c) {
            world.remove_block_entry(list, p);
        }
    }
    Ok(true)
}

/// NWar::ValidateNotAtWarAgainstParticipants [I]: joining a side is refused when the country is
/// already in the war
fn can_join(sx: &Sx, w: f64, c: f64) -> R<bool> {
    Ok(war_obj(sx, w)?.is_some() && side_of(sx, w, c)?.is_none())
}

/// A country called to a side: the country, the call, who called it.
type Called = (f64, &'static str, Option<f64>);

/// the countries a new war calls to each side (CWarParticipants::NewWar) [I: the call rules
/// read: the defender's defensive pacts (defensive), its federation (alliance), its guarantors
/// (guarantee) and its overlord (overlord); the attacker's subjects that join overlord wars
/// (subject); each once, not the other main]. The sides: attackers, defenders.
fn new_war_sides(sx: &Sx, att: f64, def: f64) -> R<[Vec<Called>; 2]> {
    let mut sides: [Vec<Called>; 2] = [vec![(att, "primary", None)], vec![(def, "primary", None)]];
    let mut taken = vec![att, def];
    let mut add = |sx: &Sx, side: usize, c: Option<f64>, call: &'static str, caller: f64| -> R<()> {
        let Some(c) = c else { return Ok(()) };
        if alive(sx, c)? && !taken.contains(&c) {
            taken.push(c);
            sides[side].push((c, call, Some(caller)));
        }
        Ok(())
    };
    let relations_of: mlua::Function = dmod(sx)?.get("relations_of")?;
    let (_, list): (Value, Table) = relations_of.call(def)?;
    for r in list.sequence_values::<Value>() {
        let r = block_id(sx, &r?)?;
        let o = {
            let world = sx.world()?;
            dref(&world, fld(&world, r, "country"))
        };
        if let Some(o) = o {
            if d_is(sx, "flag", (def, o, "defensive_pact"))? {
                add(sx, 1, Some(o), "defensive", def)?;
            }
        }
    }
    if let Some(f) = d_num(sx, "federation", def)? {
        for m in d_ids(sx, "members", f)? {
            add(sx, 1, Some(m), "alliance", def)?;
        }
    }
    let countries = sx.world()?.all("country");
    for id in countries.into_iter().map(f64::from) {
        if alive(sx, id)? && d_is(sx, "flag", (id, def, "guarantee"))? {
            add(sx, 1, Some(id), "guarantee", def)?;
        }
    }
    let overlord = d_num(sx, "overlord", def)?;
    add(sx, 1, overlord, "overlord", def)?;
    for s in d_ids(sx, "subjects", att)? {
        let Value::Table(ag) = d(sx, "agreement", (att, s))? else { continue };
        let block = block_id(sx, &ag.get::<Value>("block")?)?;
        let joins = {
            let world = sx.world()?;
            let td = fblock(&world, block, "term_data");
            matches!(fstr(&world, td, "joins_overlord_wars").as_deref(), Some("offensive" | "all"))
        };
        if joins {
            add(sx, 0, Some(s), "subject", att)?;
        }
    }
    Ok(sides)
}

/// a side's war exhaustion (CWar::CalcWarExhaustion): attrition (the war's
/// attacker/defender_war_exhaustion) and the battles' up to WAR_EXHAUSTION_FROM_UNITS_CUTOFF
fn war_exhaustion(sx: &Sx, w: f64, side: &str) -> R<f64> {
    let Some(wo) = war_obj(sx, w)? else { return Ok(0.0) };
    let key = if side == "attackers" { "attacker_war_exhaustion" } else { "defender_war_exhaustion" };
    let cutoff = define(sx, "NGameplay", "WAR_EXHAUSTION_FROM_UNITS_CUTOFF", 1.0)?;
    let world = sx.world()?;
    let mut v = fnum(&world, Some(wo), key).unwrap_or(0.0);
    for b in blocks(&world, fblock(&world, Some(wo), "battles")) {
        if v >= cutoff {
            break;
        }
        let t = fstr(&world, Some(b), "type");
        if matches!(t.as_deref(), Some("ships" | "armies" | "static_war_exhaustion")) {
            v += fnum(&world, Some(b), key).unwrap_or(0.0).min((cutoff - v).max(0.0));
        }
    }
    Ok(v)
}

// ---------------------------------------------------------------------------------------------
// declaring, joining, leaving

/// declare_war = { target name attacker_war_goal } (CDeclareWarEffect 0x3727290): not when
/// already at war with the target; CDeclareWarAction::ExecuteAccept makes the war: its name
/// (`name`, else war_adj_vs_name [I]), both mains and the countries the war calls, the
/// attackers' war goal; then on_war_beginning for every participant (root = country, from = the
/// war)
fn declare_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(them) = param_country(sx, &e.value, "target", ctx)? else { return Ok(()) };
    if them == us {
        return Ok(());
    }
    sx.sync()?;
    if d_is(sx, "at_war_with", (us, them))? {
        return Ok(());
    }
    let wid = next_id(sx, "war")?;
    let date = date_text(sx, None)?;
    let wo = {
        let world = sx.world()?;
        let wo = Tree::new().build(&world)?;
        let wo = world.create("war", wid as u32, wo)?;
        let name = param_text(&e.value, "name").unwrap_or("war_adj_vs_name");
        append_tree(&world, wo, "name", &Tree::new().quoted("key", name))?;
        append(&world, wo, "start_date", Token::Text(&date), true)?;
        world.child(wo, "attackers")?;
        world.child(wo, "defenders")?;
        wo
    };
    let sides = new_war_sides(sx, us, them)?;
    for (i, side) in SIDES.iter().enumerate() {
        for &(c, call, caller) in &sides[i] {
            add_participant(sx, wid, side, c, call, caller)?;
        }
    }
    {
        let world = sx.world()?;
        let mut g = Tree::new();
        if let Some(wg) = param_text(&e.value, "attacker_war_goal") {
            g = g.quoted("type", wg).num("war", wid).num("actor", us).num("target", them);
        }
        append_tree(&world, wo, "attacker_war_goal", &g)?;
        append_tree(&world, wo, "defender_war_goal", &Tree::new())?;
        set_num(&world, wo, "attacker_war_exhaustion", 0.0)?;
        set_num(&world, wo, "defender_war_exhaustion", 0.0)?;
    }
    script_write(sx)?;
    for side in SIDES {
        for c in war_side(sx, wid, side)? {
            on_action(sx, "on_war_beginning", Some(s(sx, "country", c)?), Some(s(sx, "war", wid)?))?;
        }
    }
    Ok(())
}

/// join_war = <country> (CJoinWarEffect 0x37279f0): every war of the target, on its side (its
/// defenders: AddDefender, else AddAttacker), when not already in it
fn join_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    let Some(them) = target_country(sx, e, ctx)? else { return Ok(()) };
    if them == us {
        return Ok(());
    }
    sx.sync()?;
    let mut n = 0;
    for w in wars_of(sx, them)? {
        if let Some(side) = side_of(sx, w, them)? {
            if can_join(sx, w, us)? && add_participant(sx, w, &side, us, "free", Some(them))? {
                n += 1;
            }
        }
    }
    if n > 0 {
        script_write(sx)?;
    }
    Ok(())
}

/// join_war_on_side = { war side } (CJoinWarOnSideEffect 0x3847440): the war's attackers or
/// defenders, or the side of a country in it (an error when it is not in the war)
fn join_war_on_side(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let sc = param_scope(sx, &e.value, "war", ctx)?;
    let Some(w) = id_if(sx, sc.as_ref(), "war") else { return Ok(()) };
    if war_obj(sx, w)?.is_none() {
        return Ok(());
    }
    let side = match param_text(&e.value, "side") {
        Some(s @ ("attackers" | "defenders")) => Some(s.to_string()),
        _ => match param_country(sx, &e.value, "side", ctx)? {
            Some(c) => side_of(sx, w, c)?,
            None => None,
        },
    };
    let Some(side) = side else { return Ok(()) };
    sx.sync()?;
    if can_join(sx, w, us)? {
        let caller = main_of(sx, Some(w), &side)?;
        if add_participant(sx, w, &side, us, "free", caller)? {
            script_write(sx)?;
        }
    }
    Ok(())
}

/// the scope's war (a war scope whose war is there)
fn this_war(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let (kind, id) = this_parts(sx, ctx)?;
    match id {
        Some(id) if &*kind == "war" && war_obj(sx, id)?.is_some() => Ok(Some(id)),
        _ => Ok(None),
    }
}

/// remove_war_participant = <country> (CRemoveWarParticipantEffect 0x375f4c0): a war scope;
/// CWar::RemoveParticipant (its left-war messages are not modelled)
fn remove_war_participant(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(w) = this_war(sx, ctx)? else { return Ok(()) };
    let Some(c) = target_country(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    if remove_participant(sx, w, c)? {
        script_write(sx)?;
    }
    Ok(())
}

/// the first war of a that b is on the other side of
fn war_between(sx: &Sx, a: f64, b: f64) -> R<Option<f64>> {
    for x in wars_of(sx, a)? {
        let s1 = side_of(sx, x, a)?;
        let s2 = side_of(sx, x, b)?;
        if s1.is_some() && s2.is_some() && s1 != s2 {
            return Ok(Some(x));
        }
    }
    Ok(None)
}

/// set_war_goal = { type target enemy } (CSetWarGoalEffect 0x3769da0): a country at war with the
/// enemy (its war with it), or a war; the goal set on the side of the scope's country (a war: of
/// the target's) [I: the war scope's side]: `{ type war actor target }`
fn set_war_goal(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text().is_some() {
        return Ok(());
    }
    let t = param_text(&e.value, "type");
    let target = param_country(sx, &e.value, "target", ctx)?;
    let enemy = param_country(sx, &e.value, "enemy", ctx)?;
    let Some(t) = t else { return Ok(()) };
    sx.sync()?;
    let (kind, id) = this_parts(sx, ctx)?;
    let (mut w, mut actor) = (None, None);
    if &*kind == "country" {
        actor = id;
        let (Some(a), Some(enemy)) = (id, enemy) else { return Ok(()) };
        if !d_is(sx, "at_war_with", (a, enemy))? {
            return Ok(());
        }
        w = war_between(sx, a, enemy)?;
    } else if let Some(id) = this_war(sx, ctx)? {
        w = Some(id);
        if let Some(target) = target {
            if side_of(sx, id, target)?.is_some() {
                actor = Some(target);
            }
        }
    }
    let (Some(w), Some(actor)) = (w, actor) else { return Ok(()) };
    let side = side_of(sx, w, actor)?;
    let opp = match enemy {
        Some(e) => Some(e),
        None => main_of(sx, Some(w), other_side(side.as_deref()))?,
    };
    let aim = match target {
        Some(t) if t != actor => Some(t),
        _ => opp,
    };
    let mut g = Tree::new().quoted("type", t).num("war", w).num("actor", actor);
    g = match aim {
        Some(a) => g.num("target", a),
        None => g.text("target", "nil"),
    };
    let wo = war_obj(sx, w)?;
    let defenders = side.as_deref() == Some("defenders");
    let key = if side.as_deref() == Some("attackers") { "attacker_war_goal" } else { "defender_war_goal" };
    let world = sx.world()?;
    remove_key(&world, wo, key);
    append_tree(&world, need(wo)?, key, &g)?;
    if defenders {
        set_text(&world, need(wo)?, "have_defender_war_goal", "yes")?;
    }
    script_write(sx)
}

/// add_static_war_exhaustion = { attacker location value_for_planet_destruction } (0x3846210):
/// the war between the scope's country and the attacker (an error without one), a battle of type
/// static_war_exhaustion at the location's colony (CWar::AddBattle), the scope's side's
/// exhaustion WAR_EXHAUSTION_PLANET_DESTRUCTION_MULT x the value [I:
/// CalcSingleBattleWarExhaustionForDestructedPlanet's planet size term]
fn add_static_war_exhaustion(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let att = param_country(sx, &e.value, "attacker", ctx)?;
    let loc = param_scope(sx, &e.value, "location", ctx)?;
    let (Some(att), Some(loc)) = (att, loc) else { return Ok(()) };
    if !kind_is(sx, &loc, "planet") && !kind_is(sx, &loc, "colony") {
        return Ok(());
    }
    sx.sync()?;
    let Some(w) = war_between(sx, us, att)? else { return Ok(()) };
    let mut v = param_value(sx, &e.value, "value_for_planet_destruction", ctx)?.unwrap_or(1.0);
    v = v * define(sx, "NGameplay", "WAR_EXHAUSTION_PLANET_DESTRUCTION_MULT", 5.0)? / 100.0;
    let us_att = side_of(sx, w, us)?.as_deref() == Some("attackers");
    let ours = Tree::new().value(lua_tostring(us));
    let theirs = Tree::new().value(lua_tostring(att));
    let system: Option<f64> = sx
        .lua_fn(
            "diplomacy.planet_system",
            "return function(id) local E = rawget(_G, 'E') return E and E.system_of and tonumber(E.system_of('planet', id)) or nil end",
        )?
        .call(sx.id_of(&loc)?)?;
    let colony = num_id(sx, &loc);
    let (a, d) = if us_att { (theirs, ours) } else { (ours, theirs) };
    // (defenders first, as the Lua appends them: `us_att and atts_l or defs_l`)
    let mut b = Tree::new().block("defenders", a).block("attackers", d).num("system", system.unwrap_or(NO_ID));
    b = match colony {
        Some(c) => b.num("colony", c),
        None => b.text("colony", "nil"),
    };
    let b = b
        .num("attacker_war_exhaustion", fixed(Some(if us_att { v } else { 0.0 })))
        .num("defender_war_exhaustion", fixed(Some(if us_att { 0.0 } else { v })))
        .quoted("date", date_text(sx, None)?)
        .text("type", "static_war_exhaustion");
    let wo = need(war_obj(sx, w)?)?;
    let world = sx.world()?;
    let battles = world.child(wo, "battles")?;
    let b = b.build(&world)?;
    world.push_block(battles, b)?;
    script_write(sx)
}

// ---------------------------------------------------------------------------------------------
// triggers

/// `count_war_participants`' countries the limit holds for
fn count_matching(sx: &Sx, list: &[f64], block: &Val, ctx: &Ctx) -> R<f64> {
    let limit = match param(block, "limit") {
        Some(x) => Some(sx.lh(&x.lua)?.get::<Value>("value")?),
        None => None,
    };
    let mut n = 0.0;
    for &c in list {
        let ok = match &limit {
            Some(l) => {
                let country = s(sx, "country", c)?;
                holds(sx, Some(l.clone()), Some(country), sx.sfield(ctx, F::This)?)?
            }
            None => true,
        };
        if ok {
            n += 1.0;
        }
    }
    Ok(n)
}

fn count_compare(sx: &Sx, n: f64, total: usize, block: &Val, ctx: &Ctx) -> R<bool> {
    let Some(x) = param(block, "count") else { return Ok(n > 0.0) };
    if x.value.text() == Some("all") {
        return Ok(n == total as f64);
    }
    Ok(x.op.compare(n, value(sx, x, ctx)?))
}

/// count_war_participants = { side limit count } (CCountWarParticipantsTrigger 0x3bb7320): a
/// war, the participants on the side of the `side` country that the limit holds for
fn count_war_participants(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let Some(w) = this_war(sx, ctx)? else { return Ok(false) };
    let Some(c) = param_country(sx, &e.value, "side", ctx)? else { return Ok(false) };
    let Some(side) = side_of(sx, w, c)? else { return Ok(false) };
    sx.sync()?;
    let list = war_side(sx, w, &side)?;
    let n = count_matching(sx, &list, &e.value, ctx)?;
    count_compare(sx, n, list.len(), &e.value, ctx)
}

/// the side (of the `side` country) of a new war between `attacker` and `defender`
/// (CWarParticipants::NewWar)
fn hypothetical_side(sx: &Sx, block: &Val, ctx: &Ctx) -> R<Option<Vec<f64>>> {
    let att = param_country(sx, block, "attacker", ctx)?;
    let def = param_country(sx, block, "defender", ctx)?;
    let who = param_country(sx, block, "side", ctx)?;
    let (Some(att), Some(def), Some(who)) = (att, def, who) else { return Ok(None) };
    let sides = new_war_sides(sx, att, def)?;
    Ok(sides.iter().find(|side| side.iter().any(|p| p.0 == who)).map(|side| side.iter().map(|p| p.0).collect()))
}

/// count_potential_war_participants = { attacker defender side limit count }
/// (CCountPotentialWarParticipantsTrigger 0x3bb7e40)
fn count_potential_war_participants(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    sx.sync()?;
    let Some(ids) = hypothetical_side(sx, &e.value, ctx)? else { return Ok(false) };
    let n = count_matching(sx, &ids, &e.value, ctx)?;
    count_compare(sx, n, ids.len(), &e.value, ctx)
}

/// would_join_war = { attacker defender side } (CWouldJoinWarTrigger 0x3bb8220): the scope's
/// country is on the side of the `side` country in that new war
fn would_join_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    sx.sync()?;
    Ok(hypothetical_side(sx, &e.value, ctx)?.is_some_and(|ids| ids.contains(&us)))
}

/// def_war_exhaustion_sum / off_war_exhaustion_sum <op> x (0x3b4ddb0 / 0x3b4d980): over the
/// country's wars it defends / attacks in, CWar::CalcWarExhaustion of its side, summed
fn war_exhaustion_sum(sx: &Sx, ctx: &Ctx, want: &str) -> R<Option<f64>> {
    Ok(match this_country(sx, ctx)? {
        Some(us) => {
            let mut sum = 0.0;
            for w in wars_of(sx, us)? {
                if side_of(sx, w, us)?.as_deref() == Some(want) {
                    sum += war_exhaustion(sx, w, want)?;
                }
            }
            Some(fixed(Some(sum)))
        }
        None => None,
    })
}

fn instigator_of(sx: &Sx, wo: Option<Block>) -> R<Option<f64>> {
    let world = sx.world()?;
    Ok(dref(&world, fld(&world, wo, "instigator")))
}

/// is_from_proxy_war = yes/no (CIsFromProxyWarTrigger 0x3c0c160 -> CWar::IsFromProxyWar): the
/// war has an instigator [I]
fn is_from_proxy_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (kind, id) = this_parts(sx, ctx)?;
    if &*kind != "war" {
        return Ok(false);
    }
    let wo = match id {
        Some(id) => war_obj(sx, id)?,
        None => None,
    };
    Ok(instigator_of(sx, wo)?.is_some() == yes(e))
}

/// num_proxy_war <op> n (CNumProxyWarTrigger 0x3c0c580 -> GetNumProxyWars): the wars this
/// country instigated [I]
fn num_proxy_war(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    Ok(match this_country(sx, ctx)? {
        Some(us) => {
            let mut n = 0.0;
            let wars = sx.world()?.all("war");
            for w in wars {
                let wo = war_obj(sx, w as f64)?;
                if wo.is_some() && instigator_of(sx, wo)? == Some(us) {
                    n += 1.0;
                }
            }
            Some(n)
        }
        None => None,
    })
}

/// instigator (a war's proxy-war instigator)
fn link_instigator(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(cur) = cur else { return err("attempt to index a nil value (a scope)") };
    let Some(w) = id_if(sx, Some(cur), "war") else { return Ok(None) };
    let wo = war_obj(sx, w)?;
    match instigator_of(sx, wo)? {
        Some(i) if alive(sx, i)? => Ok(Some(s(sx, "country", i)?)),
        _ => Ok(None),
    }
}

/// war_begun_num_fleets_gone_mia = { who value } (a war): who's participant entry's
/// fleets_gone_mia
fn war_begun_num_fleets_gone_mia(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let Some(w) = this_war(sx, ctx)? else { return Ok(false) };
    let Some(who) = param_country(sx, &e.value, "who", ctx)? else { return Ok(false) };
    let wo = war_obj(sx, w)?;
    let found = {
        let world = sx.world()?;
        SIDES
            .iter()
            .flat_map(|side| blocks(&world, fblock(&world, wo, side)))
            .find(|&p| dref(&world, world.field(p, "country")) == Some(who))
            .map(|p| fnum(&world, Some(p), "fleets_gone_mia").unwrap_or(0.0))
    };
    match found {
        Some(n) => compare_value(sx, Some(n), e, ctx),
        None => Ok(false),
    }
}

/// is_war_leader = yes/no (CIsWarLeaderTrigger 0x3ba7a20 -> CDiplomacyCountryModule::
/// IsAWarLeader): the main attacker or defender of one of its wars; a pop faction's country is
/// not read [I]
fn is_war_leader(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let mut r = false;
    if let Some(us) = this_country(sx, ctx)? {
        for w in wars_of(sx, us)? {
            if let Some(side) = side_of(sx, w, us)? {
                if main_of(sx, Some(w), &side)? == Some(us) {
                    r = true;
                    break;
                }
            }
        }
    }
    Ok(r == yes(e))
}

/// has_war_goal = yes (CHasWarGoalTrigger 0x3bbd480): only in the diplomatic phrases (the
/// diplomatic action being shown): its war's goal of the actor's side is valid; elsewhere false
fn has_war_goal(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    // (`ctx.diplo_action` is set on a Lua ctx itself, and a pushed ctx does not copy it)
    let action: Value = match ctx.twin() {
        Some(t) => t.raw_get("diplo_action")?,
        None => Value::Nil,
    };
    let mut r = false;
    if let Value::Table(a) = &action {
        let war = vnum(&a.get::<Value>("war")?);
        if let Some(war) = war {
            if war_obj(sx, war)?.is_some() {
                let actor = a.get::<Value>("actor")?;
                let actor = if truthy(&actor) { actor } else { Value::Number(-1.0) };
                if let Some(side) = d_str(sx, "side_in", (war, actor))? {
                    let wo = war_obj(sx, war)?;
                    let world = sx.world()?;
                    let g = fblock(&world, wo, if side == "attackers" { "attacker_war_goal" } else { "defender_war_goal" });
                    r = g.is_some_and(|g| world.field(g, "type").is_some());
                }
            }
        }
    }
    Ok(r == yes(e))
}

/// can_declare_war = { target attacker_war_goal } (CCanDeclareWarTrigger 0x3b9fac0 ->
/// CDeclareWarAction::IsProposable) [I: its conditions as the action's script and the game's
/// rules read: not oneself, communications, not at war with it already, no truce, not in one
/// federation, not its overlord or subject, the war goal (when given) defined and its
/// `potential` (this = us, from = the target) holding]
fn can_declare_war(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let Some(them) = param_country(sx, &e.value, "target", ctx)? else { return Ok(false) };
    if them == us {
        return Ok(false);
    }
    sx.sync()?;
    if !d_is(sx, "flag", (us, them, "communications"))? || d_is(sx, "at_war_with", (us, them))? || d_is(sx, "has_truce", (us, them))? {
        return Ok(false);
    }
    if let Some(f) = d_num(sx, "federation", us)? {
        if d_num(sx, "federation", them)? == Some(f) {
            return Ok(false);
        }
    }
    if d_num(sx, "overlord", us)? == Some(them) || d_num(sx, "overlord", them)? == Some(us) {
        return Ok(false);
    }
    if let Some(wg) = param_text(&e.value, "attacker_war_goal") {
        let Some(d) = def(sx, "common/war_goals", Some(wg))? else { return Ok(false) };
        let potential = def_value(sx, &d, "potential")?;
        if !holds(sx, Some(potential), Some(s(sx, "country", us)?), Some(s(sx, "country", them)?))? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn register(b: &mut Builder) {
    b.effect("declare_war", declare_war);
    b.effect("join_war", join_war);
    b.effect("join_war_on_side", join_war_on_side);
    b.effect("remove_war_participant", remove_war_participant);
    b.effect("set_war_goal", set_war_goal);
    b.effect("add_static_war_exhaustion", add_static_war_exhaustion);
    b.trigger("count_war_participants", count_war_participants);
    b.trigger("count_potential_war_participants", count_potential_war_participants);
    b.trigger("would_join_war", would_join_war);
    num_trigger!(b, "def_war_exhaustion_sum", |sx, ctx| war_exhaustion_sum(sx, ctx, "defenders"));
    num_trigger!(b, "off_war_exhaustion_sum", |sx, ctx| war_exhaustion_sum(sx, ctx, "attackers"));
    b.trigger("is_from_proxy_war", is_from_proxy_war);
    num_trigger!(b, "num_proxy_war", num_proxy_war);
    b.link("instigator", link_instigator);
    b.trigger("war_begun_num_fleets_gone_mia", war_begun_num_fleets_gone_mia);
    b.trigger("is_war_leader", is_war_leader);
    b.trigger("has_war_goal", has_war_goal);
    b.trigger("can_declare_war", can_declare_war);
}

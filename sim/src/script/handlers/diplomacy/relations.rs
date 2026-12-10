//! `simscript/handlers/diplomacy_relations.lua`: the relations between two countries
//! (communications, contact, trust, threat, relation flags, truces, rivals, guarantees), claims
//! and casus belli, intel and intel reports, envoys, and the AI's attitude behaviours
//! (docs/script_diplomacy.md).
//!
//! Each keyword names its class in the Linux 4.5.2 build (/opt/stellaris-headless/re on .24): what
//! its ExecuteActual / ActualEvaluate calls [V], and what is inferred [I]. The fields are the
//! save's (CRelation, CIntelData, CDiplomacyCountryModule, CCasusBelli WriteMembers' names [V]).

use mlua::{Table, Value};

use super::common::*;
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;
use crate::world::{lua_tonumber, lua_tostring, Block, Token};

/// a trigger `<k> = <country>` on a country scope
fn pair(sx: &Sx, e: &Stmt, ctx: &Ctx, f: impl FnOnce(&Sx, f64, f64) -> R<bool>) -> R<bool> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    f(sx, us, them)
}

/// the scope's country and the one the statement names
pub fn us_them(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<(f64, f64)>> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(None) };
    Ok(target_country(sx, e, ctx)?.map(|them| (us, them)))
}

/// the scope's country, of a statement with a block of parameters
fn us_block(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<f64>> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(None) };
    Ok(if e.value.text().is_some() { None } else { Some(us) })
}

/// the scope's country and the block's `<key> = <country>`
fn us_who(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<Option<(f64, f64)>> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(None) };
    Ok(param_country(sx, &e.value, key, ctx)?.map(|them| (us, them)))
}

// ---------------------------------------------------------------------------------------------
// communications and contact

/// CCountry::EstablishCommunications [V call; I its body]: both relations get `communications`
/// and `contact`, the intel towards each other at least INTEL_FROM_COMMUNICATIONS
fn communicate(sx: &Sx, a: f64, b: f64) -> R<()> {
    if a == b {
        return Ok(());
    }
    for (x, y) in [(a, b), (b, a)] {
        if let Some(r) = relation(sx, x, y, true)? {
            let w = sx.world()?;
            set_text(&w, r, "communications", "yes")?;
            set_text(&w, r, "contact", "yes")?;
        }
    }
    script_write(sx)
}

/// establish_communications = <country> (CEstablishCommunicationsEffect 0x375efa0): with the
/// message; _no_message (0x375f1c0) without (the same call)
fn establish_communications(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    communicate(sx, us, them)
}

/// remove_communications = <country> [I: CRemoveCommunicationsEffect has no ExecuteActual of its
/// own in the build read; the documented behaviour]: both relations lose `communications`
fn remove_communications(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    let r = d_relation(sx, us, them)?;
    set_yes(&*sx.world()?, r, "communications", false)?;
    let r = d_relation(sx, them, us)?;
    set_yes(&*sx.world()?, r, "communications", false)?;
    script_write(sx)
}

/// establish_contact = { who location } (CEstablishContactEffect 0x373b910 -> CCountry::Contact):
/// the location's coordinate is needed (an error without one); both relations get `contact`
fn establish_contact(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_who(sx, e, ctx, "who")? else { return Ok(()) };
    if them == us {
        return Ok(());
    }
    if param(&e.value, "location").is_some() && param_scope(sx, &e.value, "location", ctx)?.is_none() {
        return Ok(());
    }
    sx.sync()?;
    for (x, y) in [(us, them), (them, us)] {
        if let Some(r) = relation(sx, x, y, true)? {
            set_text(&*sx.world()?, r, "contact", "yes")?;
        }
    }
    script_write(sx)
}

/// perc_communications_with_playable <op> x (CPercCommunicationsWithPlayableTrigger 0x3ba3280):
/// of the other playable countries (type playable), the share we have communications with
fn perc_communications_with_playable(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    Ok(match this_country(sx, ctx)? {
        Some(us) => {
            let (mut n, mut with) = (0.0, 0.0);
            let ids = sx.world()?.all("country");
            for id in ids.into_iter().map(f64::from) {
                if id != us && alive(sx, id)? && d_is(sx, "type_key", (id, "playable", false))? {
                    n += 1.0;
                    if d_is(sx, "flag", (us, id, "communications"))? {
                        with += 1.0;
                    }
                }
            }
            Some(if n > 0.0 { with / n } else { 0.0 })
        }
        None => None,
    })
}

// ---------------------------------------------------------------------------------------------
// trust and threat

/// add_trust = { amount who } (CAddTrustEffect 0x373abf0): our relation towards who (made if
/// there is none), its trust (+0x118) plus amount, at most CRelation::GetMaxTrust (NDiplomacy
/// MAX_TRUST [I: the pacts' lower maxima apply to the monthly growth]), at least 0 [I]; not on
/// oneself
fn add_trust(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_who(sx, e, ctx, "who")? else { return Ok(()) };
    if them == us {
        return Ok(());
    }
    let amount = param_value(sx, &e.value, "amount", ctx)?.unwrap_or(0.0);
    sx.sync()?;
    let r = relation(sx, us, them, true)?;
    let mut t = fnum(&*sx.world()?, r, "trust").unwrap_or(0.0) + amount;
    let max = define(sx, "NDiplomacy", "MAX_TRUST", 100.0)?;
    if t > max {
        t = max;
    }
    if t < 0.0 {
        t = 0.0;
    }
    set_num(&*sx.world()?, need(r)?, "trust", fixed(Some(t)))?;
    script_write(sx)
}

/// the country a scope belongs to (a country, the owner of a planet, colony, ship or system)
fn owner_of(sx: &Sx, sc: &Scope) -> R<Option<f64>> {
    let (kind, _) = parts(sx, sc);
    let id = num_id(sx, sc);
    match &*kind {
        "country" => Ok(id),
        "system" => match id {
            Some(id) => d_num(sx, "system_owner", id),
            None => Ok(None),
        },
        "planet" | "colony" => {
            let f = sx.lua_fn(
                "diplomacy.planet_owner",
                "return function(id) local E = rawget(_G, 'E') return E and tonumber(E.get('planet', id, 'owner')) or nil end",
            )?;
            let o: Option<f64> = f.call(sx.id_of(sc)?)?;
            if o.is_some() {
                return Ok(o);
            }
            let Some(id) = id else { return Ok(None) };
            let p = object(sx, "planet", id)?;
            let w = sx.world()?;
            Ok(dref(&w, fld(&w, p, "owner")))
        }
        "ship" => {
            let Some(id) = id else { return Ok(None) };
            let ship = object(sx, "ship", id)?;
            if ship.is_none() {
                return Ok(None);
            }
            let fleet = fnum(&*sx.world()?, ship, "fleet");
            let fleet = match fleet {
                Some(f) => object(sx, "fleet", f)?,
                None => None,
            };
            let w = sx.world()?;
            Ok(dref(&w, fld(&w, fleet, "owner")))
        }
        _ => Ok(None),
    }
}

/// add_threat = { who amount } (CAddThreatEffect 0x36ea900): the scope's country (a country, the
/// owner of a planet, colony, ship or system) gets threat from who (CDiplomacyCountryModule::
/// AddThreat): a planet's amount x NAI THREAT_PLANET_MULT, a system's x THREAT_SYSTEM_MULT (x
/// THREAT_STARBASE_MULT with an upgraded starbase); the module's `threats` lists who, our
/// relation's `threat` grows [I: AddThreat's body]
fn add_threat(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(sc) = sx.this(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let who = param_country(sx, &e.value, "who", ctx)?;
    let mut amount = param_value(sx, &e.value, "amount", ctx)?.unwrap_or(0.0);
    sx.sync()?;
    let us = owner_of(sx, &sc)?;
    let (Some(us), Some(who)) = (us, who) else { return Ok(()) };
    if !alive(sx, us)? || who == us {
        return Ok(());
    }
    let (kind, _) = parts(sx, &sc);
    if &*kind == "planet" || &*kind == "colony" {
        amount *= define(sx, "NAI", "THREAT_PLANET_MULT", 1.0)?;
    } else if &*kind == "system" {
        let system = match num_id(sx, &sc) {
            Some(id) => object(sx, "system", id)?,
            None => None,
        };
        let upgraded = {
            let w = sx.world()?;
            fblock(&w, system, "starbases").is_some_and(|b| !w.list(b).is_empty())
        };
        amount *= define(sx, "NAI", if upgraded { "THREAT_STARBASE_MULT" } else { "THREAT_SYSTEM_MULT" }, 1.0)?;
    }
    let c = need(country(sx, us)?)?;
    {
        let w = sx.world()?;
        let modules = w.child(c, "modules")?;
        let m = w.child(modules, "standard_diplomacy_module")?;
        list_add(&w, m, "threats", who)?;
    }
    let r = relation(sx, us, who, true)?;
    let w = sx.world()?;
    let threat = fnum(&w, r, "threat").unwrap_or(0.0) + amount;
    set_num(&w, need(r)?, "threat", fixed(Some(threat)))?;
    script_write(sx)
}

// ---------------------------------------------------------------------------------------------
// relation flags

/// `{ who flag }`: our country, theirs and the flag's name (`flag@from` names made)
fn flag_params(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<(f64, f64, String)>> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(None) };
    let them = param_country(sx, &e.value, "who", ctx)?;
    let x = param(&e.value, "flag");
    let name = x.and_then(|x| x.value.text());
    let (Some(them), Some(x), Some(name)) = (them, x, name) else { return Ok(None) };
    let name = sx.flag_name(name, ctx, Some(&x.lua))?;
    Ok(Some((us, them, name)))
}

/// set_relation_flag = { who flag } (CSetRelationFlagEffect 0x3741f70): our relation towards who
/// (made if none), its `flags = { name = <hour> }` (CreateDynamicFlag: `flag@from` names)
fn set_relation_flag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them, name)) = flag_params(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    let r = need(relation(sx, us, them, true)?)?;
    let f = sx.world()?.child(r, "flags")?;
    remove_key(&*sx.world()?, Some(f), &name);
    let hour = hour(sx)?;
    append(&*sx.world()?, f, &name, Token::Num(hour), false)?;
    script_write(sx)
}

/// remove_relation_flag = { who flag } (CRemoveRelationFlagEffect 0x3742730)
fn remove_relation_flag(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them, name)) = flag_params(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    let r = d_relation(sx, us, them)?;
    let removed = {
        let w = sx.world()?;
        let f = fblock(&w, r, "flags");
        remove_key(&w, f, &name)
    };
    if removed {
        script_write(sx)?;
    }
    Ok(())
}

/// the names of a bare list written in a script block (`relations = { <flag> ... }`): the bare
/// values and the statements' keys, in order (the lowered block keeps only statements, so the
/// Lua table is read)
fn bare_names(sx: &Sx, x: &Stmt) -> R<Vec<String>> {
    let mut out = Vec::new();
    if x.value.block().is_none() {
        return Ok(out);
    }
    let t: Table = sx.lh(&x.lua)?.get("value")?;
    for v in t.sequence_values::<Table>() {
        let v = v?;
        let mut name = vstr(&v.get::<Value>("text")?);
        if name.is_none() {
            if let Value::Table(k) = v.get::<Value>("key")? {
                name = vstr(&k.get::<Value>("text")?);
            }
        }
        out.extend(name);
    }
    Ok(out)
}

/// clear_relations = { target relations = { <flag> ... } } (CClearRelationsEffect 0x37f33f0): our
/// relation towards target (an error without one), the listed relation flags cleared [I: both
/// ways; the list's names are CRelation's (`defensive_pact`, `non_aggression_pledge`, ...)]
fn clear_relations(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_who(sx, e, ctx, "target")? else { return Ok(()) };
    sx.sync()?;
    let r1 = d_relation(sx, us, them)?;
    let r2 = d_relation(sx, them, us)?;
    let Some(r1) = r1 else { return Ok(()) };
    let names = match param(&e.value, "relations") {
        Some(x) => bare_names(sx, x)?,
        None => Vec::new(),
    };
    let w = sx.world()?;
    for n in &names {
        remove_key(&w, Some(r1), n);
        remove_key(&w, r2, n);
    }
    script_write(sx)
}

// ---------------------------------------------------------------------------------------------
// truces, rivals, guarantees

fn truce_of(sx: &Sx, rel: Option<Block>) -> R<Option<f64>> {
    d_num(sx, "truce_of", bval(sx, rel)?)
}

/// end_truce = <country> (CEndTruceEffect 0x375e6f0): only with a truce (HasTruceWith);
/// CRelation::EndTruce: our relation's `truce` taken out [I: theirs as well, the truce object
/// removed when no relation refers to it]
fn end_truce(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    if !d_is(sx, "has_truce", (us, them))? {
        return Ok(());
    }
    let mut t = truce_of(sx, d_relation(sx, us, them)?)?;
    if t.is_none() {
        t = truce_of(sx, d_relation(sx, them, us)?)?;
    }
    let r = d_relation(sx, us, them)?;
    remove_key(&*sx.world()?, r, "truce");
    let r = d_relation(sx, them, us)?;
    remove_key(&*sx.world()?, r, "truce");
    // the truce object, when no other relation refers to it
    if let Some(t) = t {
        let mut used = false;
        let ids = sx.world()?.all("country");
        let relations_of: mlua::Function = dmod(sx)?.get("relations_of")?;
        'all: for id in ids {
            let (_, list): (Value, Table) = relations_of.call(id)?;
            for r in list.sequence_values::<Value>() {
                let r = block_id(sx, &r?)?;
                let w = sx.world()?;
                if dref(&w, fld(&w, r, "truce")) == Some(t) {
                    used = true;
                    break 'all;
                }
            }
        }
        if !used {
            sx.world()?.remove("truce", t as u32)?;
        }
    }
    script_write(sx)
}

/// a new truce object of the type: its id. `name` is the war's name block (shared), or None for
/// an empty name
pub fn new_truce(sx: &Sx, kind: &str, name: Option<Block>) -> R<f64> {
    let tid = next_id(sx, "truce")?;
    let date = date_text(sx, None)?;
    let w = sx.world()?;
    let t = Tree::new().build(&w)?;
    let t = w.create("truce", tid as u32, t)?;
    let name = match name {
        Some(n) => n,
        None => Tree::new().quoted("key", "").build(&w)?,
    };
    w.append_child(t, "name", name)?;
    append(&w, t, "start_date", Token::Text(&date), true)?;
    set_text(&w, t, "truce_type", kind)?;
    Ok(tid)
}

pub fn set_truce_between(sx: &Sx, a: f64, b: f64, tid: f64) -> R<()> {
    for (x, y) in [(a, b), (b, a)] {
        if let Some(r) = relation(sx, x, y, true)? {
            set_num(&*sx.world()?, r, "truce", tid)?;
        }
    }
    Ok(())
}

/// set_truce = { target type } (CSetTruceEffect 0x375dcd0 -> CGameState::CreateNewTruce): a
/// truce of the type (war, liberation, alliance, guarantee, none) between us and the target
/// country, or between the sides of the target war
fn set_truce(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(()) };
    let t = param_scope(sx, &e.value, "target", ctx)?;
    let kind = param_text(&e.value, "type").unwrap_or("war");
    let Some(t) = t else { return Ok(()) };
    sx.sync()?;
    let war = id_if(sx, Some(&t), "war");
    let country_id = id_if(sx, Some(&t), "country");
    let war = match war {
        Some(w) if object(sx, "war", w)?.is_some() => Some(w),
        _ => None,
    };
    if let Some(war) = war {
        let tid = new_truce(sx, kind, None)?;
        for a in d_ids(sx, "war_side", (war, "attackers"))? {
            for d in d_ids(sx, "war_side", (war, "defenders"))? {
                set_truce_between(sx, a, d, tid)?;
            }
        }
    } else {
        match country_id {
            Some(c) if alive(sx, c)? && c != us => {
                let tid = new_truce(sx, kind, None)?;
                set_truce_between(sx, us, c, tid)?;
            }
            _ => return Ok(()),
        }
    }
    script_write(sx)
}

/// end_rivalry = <country> (CEndRivalryEffect 0x375d7e0): only when rivaling;
/// CDiplomacyCountryModule::RemoveRival: the module's `rivals` loses it, our relation's
/// `is_rival` and `rival_date` go [I: the relation's fields]
fn end_rivalry(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    if !d_is(sx, "is_rivaling", (us, them))? {
        return Ok(());
    }
    let m = block_id(sx, &d(sx, "diplomacy_module", us)?)?;
    list_remove(&*sx.world()?, m, "rivals", them);
    let r = d_relation(sx, us, them)?;
    let w = sx.world()?;
    remove_key(&w, r, "is_rival");
    remove_key(&w, r, "rival_date");
    script_write(sx)
}

/// guarantee_country = <country> or { target } (CGuaranteeCountryEffect 0x376fd00): our relation
/// towards it (made if none) gets `guarantee`; not on oneself
fn guarantee_country(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    let them = if e.value.text().is_some() { target_country(sx, e, ctx)? } else { param_country(sx, &e.value, "target", ctx)? };
    let Some(them) = them else { return Ok(()) };
    if them == us {
        return Ok(());
    }
    sx.sync()?;
    let r = need(relation(sx, us, them, true)?)?;
    set_text(&*sx.world()?, r, "guarantee", "yes")?;
    script_write(sx)
}

// ---------------------------------------------------------------------------------------------
// claims (a system's `claims = { { owner claims } }`)

fn claims_entry(sx: &Sx, system: Block, owner: f64, create: bool) -> R<Option<Block>> {
    let w = sx.world()?;
    for c in blocks(&w, fblock(&w, Some(system), "claims")) {
        if dref(&w, fld(&w, Some(c), "owner")) == Some(owner) {
            return Ok(Some(c));
        }
    }
    if !create {
        return Ok(None);
    }
    let list = w.child(system, "claims")?;
    let c = Tree::new().num("owner", owner).num("claims", 0.0).build(&w)?;
    Ok(Some(w.push_block(list, c)?))
}

/// the system scope's object, the claimer and the number of claims
fn claim_params(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<Option<(f64, Block, f64, f64)>> {
    let (kind, id) = this_parts(sx, ctx)?;
    if &*kind != "system" || e.value.text().is_some() {
        return Ok(None);
    }
    let system = match id {
        Some(id) => object(sx, "system", id)?.map(|o| (id, o)),
        None => None,
    };
    let who = param_country(sx, &e.value, "who", ctx)?;
    let (Some((id, system)), Some(who)) = (system, who) else { return Ok(None) };
    let n = param_value(sx, &e.value, "num_of_claims", ctx)?.unwrap_or(1.0);
    sx.sync()?;
    Ok(Some((id, system, who, n)))
}

/// add_claims = { who num_of_claims show_notification } (CAddClaimsEffect 0x3726260 ->
/// CGalacticObject::AddClaims): not on a system the claimer owns; its claims grow
fn add_claims(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((id, system, who, n)) = claim_params(sx, e, ctx)? else { return Ok(()) };
    if d_num(sx, "system_owner", id)? == Some(who) {
        return Ok(());
    }
    let c = need(claims_entry(sx, system, who, true)?)?;
    let w = sx.world()?;
    let total = (fnum(&w, Some(c), "claims").unwrap_or(0.0) + n).floor();
    set_num(&w, c, "claims", total)?;
    script_write(sx)
}

/// remove_claims = { who num_of_claims } (CRemoveClaimsEffect 0x3726bc0 ->
/// CGalacticObject::RemoveClaims): the claims shrink, the entry goes at 0 [I]
fn remove_claims(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((_, system, who, n)) = claim_params(sx, e, ctx)? else { return Ok(()) };
    let Some(c) = claims_entry(sx, system, who, false)? else { return Ok(()) };
    let w = sx.world()?;
    let left = (fnum(&w, Some(c), "claims").unwrap_or(0.0) - n).floor();
    if left > 0.0 {
        set_num(&w, c, "claims", left)?;
    } else if let Some(b) = fblock(&w, Some(system), "claims") {
        w.remove_block_entry(b, c);
    }
    script_write(sx)
}

// ---------------------------------------------------------------------------------------------
// casus belli (the diplomacy module's `casus_belli = { { type owner country } }`)

/// CCasusBelli::AllowCasusBelliBetween [I: its body]: both countries alive, not the same, the
/// type's `potential` (this = owner, from = target) holds
fn allow_cb(sx: &Sx, kind: &str, owner: f64, target: f64) -> R<bool> {
    if owner == target || !alive(sx, owner)? || !alive(sx, target)? {
        return Ok(false);
    }
    let Some(d) = def(sx, "common/casus_belli", Some(kind))? else { return Ok(false) };
    let potential = def_value(sx, &d, "potential")?;
    holds(sx, Some(potential), Some(s(sx, "country", owner)?), Some(s(sx, "country", target)?))
}

fn is_cb(sx: &Sx, cb: Block, kind: &str, target: f64) -> R<bool> {
    let w = sx.world()?;
    Ok(dref(&w, fld(&w, Some(cb), "country")) == Some(target) && fstr(&w, Some(cb), "type").as_deref() == Some(kind))
}

fn add_cb(sx: &Sx, owner: f64, kind: &str, target: f64) -> R<bool> {
    let c = need(country(sx, owner)?)?;
    let w = sx.world()?;
    let modules = w.child(c, "modules")?;
    let m = w.child(modules, "standard_diplomacy_module")?;
    for cb in blocks(&w, fblock(&w, Some(m), "casus_belli")) {
        if is_cb(sx, cb, kind, target)? {
            return Ok(false);
        }
    }
    let list = w.child(m, "casus_belli")?;
    let cb = Tree::new().quoted("type", kind).num("owner", owner).num("country", target).build(&w)?;
    w.push_block(list, cb)?;
    Ok(true)
}

fn remove_cb(sx: &Sx, owner: f64, kind: &str, target: f64) -> R<bool> {
    let m = block_id(sx, &d(sx, "diplomacy_module", owner)?)?;
    let w = sx.world()?;
    let Some(list) = fblock(&w, m, "casus_belli") else { return Ok(false) };
    for cb in w.blocks(list).into_iter().rev() {
        if is_cb(sx, cb, kind, target)? {
            w.remove_block_entry(list, cb);
            return Ok(true);
        }
    }
    Ok(false)
}

/// add_casus_belli = { type who days } (CAddCasusBelliEffect 0x378c8f0): AllowCasusBelliBetween,
/// then CDiplomacyCountryModule::AddCasusBelli; its days (the CB's expiry) are not saved [I:
/// kept in the script state, eval.state.casus_belli_days]
fn add_casus_belli(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(()) };
    let t = param_text(&e.value, "type");
    let who = param_country(sx, &e.value, "who", ctx)?;
    let (Some(t), Some(who)) = (t, who) else { return Ok(()) };
    sx.sync()?;
    if !allow_cb(sx, t, us, who)? {
        return Ok(());
    }
    if add_cb(sx, us, t, who)? {
        script_write(sx)?;
    }
    if let Some(days) = param_value(sx, &e.value, "days", ctx)? {
        let f = sx.lua_fn(
            "diplomacy.casus_belli_days",
            "local eval = ... return function(us, t, who, days) local st = eval.state.casus_belli_days or {} eval.state.casus_belli_days = st st[us .. ':' .. t .. ':' .. who] = eval.today() + days end",
        )?;
        f.call::<()>((us, t, who, days))?;
    }
    Ok(())
}

/// the countries of our relations that are there
fn relation_countries(sx: &Sx, us: f64) -> R<Vec<f64>> {
    let f: mlua::Function = dmod(sx)?.get("relations_of")?;
    let (_, list): (Value, Table) = f.call(us)?;
    let mut out = Vec::new();
    for r in list.sequence_values::<Value>() {
        let r = block_id(sx, &r?)?;
        let c = {
            let w = sx.world()?;
            dref(&w, fld(&w, r, "country"))
        };
        if let Some(c) = c {
            if alive(sx, c)? {
                out.push(c);
            }
        }
    }
    Ok(out)
}

/// check_casus_belli_valid = { target type } (CCheckCasusBelliValidEffect 0x379bc70 ->
/// UpdateCasusBelliWithTypeAgainst): the type (every type without one) re-evaluated against the
/// target (every country with relations without one): kept or made when `potential` and
/// `is_valid` hold, removed otherwise
fn check_casus_belli_valid(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    let block = e.value.text().is_none();
    let want = if block { param_text(&e.value, "type") } else { None };
    let target = if block { param_country(sx, &e.value, "target", ctx)? } else { None };
    sx.sync()?;
    let types = match want {
        Some(w) => vec![w.to_string()],
        None => def_names(sx, "common/casus_belli")?,
    };
    let targets = match target {
        Some(t) => vec![t],
        None => relation_countries(sx, us)?,
    };
    let mut changed = false;
    for t in &types {
        let d = def(sx, "common/casus_belli", Some(t))?;
        for &c in &targets {
            let ok = match &d {
                Some(d) if allow_cb(sx, t, us, c)? => {
                    let valid = def_value(sx, d, "is_valid")?;
                    holds(sx, Some(valid), Some(s(sx, "country", us)?), Some(s(sx, "country", c)?))?
                }
                _ => false,
            };
            changed |= if ok { add_cb(sx, us, t, c)? } else { remove_cb(sx, us, t, c)? };
        }
    }
    if changed {
        script_write(sx)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// intel (the country's `intel_manager = { intel = { { <country> { intel reports stale_intel } } } }`)

/// the intel data of us on them (CIntelManager::GetIntelData), made when create
pub fn intel_data(sx: &Sx, us: f64, them: f64, create: bool) -> R<Option<Block>> {
    let c = country(sx, us)?;
    let w = sx.world()?;
    let im = fblock(&w, c, "intel_manager");
    if let Some(list) = fblock(&w, im, "intel") {
        for item in w.entries(list) {
            let Some(v) = w.block_of(item) else { continue };
            // each element is `{ <country> { ... } }`: a number then a block
            let (mut id, mut data) = (None, None);
            for x in w.entries(v) {
                match w.key_of(x) {
                    None => match w.block_of(x) {
                        Some(b) => data = Some(b),
                        None => {
                            if id.is_none() {
                                id = w.text(x).and_then(|t| lua_tonumber(t.as_bytes()));
                            }
                        }
                    },
                    Some(k) => {
                        if let Some(n) = w.num_of(k) {
                            id = Some(n);
                            data = w.block_of(x);
                        }
                    }
                }
            }
            if id == Some(them) && data.is_some() {
                return Ok(data);
            }
        }
    }
    let Some(c) = c else { return Ok(None) };
    if !create {
        return Ok(None);
    }
    let im = w.child(c, "intel_manager")?;
    let list = w.child(im, "intel")?;
    // (each element reads as `{ <country> = { ... } }`)
    let pair = Tree::new().build(&w)?;
    w.push_block(list, pair)?;
    let data = Tree::new().num("intel", 0.0).build(&w)?;
    Ok(Some(w.append_child(pair, &lua_tostring(them), data)?))
}

fn intel_value(sx: &Sx, data: Option<Block>) -> R<f64> {
    Ok(fnum(&*sx.world()?, data, "intel").unwrap_or(0.0))
}

pub fn intel_of(sx: &Sx, us: f64, them: f64) -> R<f64> {
    let d = intel_data(sx, us, them, false)?;
    intel_value(sx, d)
}

/// add_intel = { amount who } (CAddIntelEffect 0x3803c40 -> CIntelData::AddIntelValue): only with
/// intel data between the two (an error otherwise); capped at INTEL_CAP [I], at least 0
fn add_intel(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, who)) = us_who(sx, e, ctx, "who")? else { return Ok(()) };
    let amount = param_value(sx, &e.value, "amount", ctx)?.unwrap_or(0.0);
    sx.sync()?;
    let Some(d) = intel_data(sx, us, who, false)? else { return Ok(()) };
    let mut v = intel_value(sx, Some(d))? + amount;
    let cap = define(sx, "NGameplay", "INTEL_CAP", 100.0)?;
    if v > cap {
        v = cap;
    }
    if v < 0.0 {
        v = 0.0;
    }
    set_num(&*sx.world()?, d, "intel", fixed(Some(v)))?;
    script_write(sx)
}

/// `{ who category }`
fn who_category<'a>(sx: &Sx, e: &'a Stmt, ctx: &Ctx) -> R<Option<(f64, f64, &'a str)>> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(None) };
    let who = param_country(sx, &e.value, "who", ctx)?;
    let cat = param_text(&e.value, "category");
    Ok(match (who, cat) {
        (Some(who), Some(cat)) => Some((us, who, cat)),
        _ => None,
    })
}

/// add_intel_report = { category level days who } (CAddIntelReportEffect 0x38045b0 ->
/// CIntelData::AddIntelReport): a report of the category at the level until today + days (0:
/// forever, no end_date)
fn add_intel_report(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, who, cat)) = who_category(sx, e, ctx)? else { return Ok(()) };
    let level = param_value(sx, &e.value, "level", ctx)?.unwrap_or(0.0).floor();
    let days = param_value(sx, &e.value, "days", ctx)?.unwrap_or(0.0).floor();
    sx.sync()?;
    let Some(d) = intel_data(sx, us, who, false)? else { return Ok(()) };
    let mut r = Tree::new().text("category", cat).num("level", level);
    if days > 0.0 {
        r = r.quoted("end_date", date_text(sx, Some(today(sx)? + days))?);
    }
    let w = sx.world()?;
    let list = w.child(d, "reports")?;
    let r = r.build(&w)?;
    w.push_block(list, r)?;
    script_write(sx)
}

/// clear_intel_report = { category who }: the category's reports removed
fn clear_intel_report(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, who, cat)) = who_category(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    let d = intel_data(sx, us, who, false)?;
    let w = sx.world()?;
    let Some(list) = fblock(&w, d, "reports") else { return Ok(()) };
    let mut n = 0;
    for r in w.blocks(list).into_iter().rev() {
        if fstr(&w, Some(r), "category").as_deref() == Some(cat) {
            w.remove_block_entry(list, r);
            n += 1;
        }
    }
    if n > 0 {
        script_write(sx)?;
    }
    Ok(())
}

/// the report level of a category: the highest current report's (one past its end_date ignored)
fn report_level(sx: &Sx, data: Option<Block>, cat: &str) -> R<f64> {
    let reports = {
        let w = sx.world()?;
        blocks(&w, fblock(&w, data, "reports"))
    };
    let mut best = 0.0_f64;
    for r in reports {
        let (of_cat, end, level) = {
            let w = sx.world()?;
            (fstr(&w, Some(r), "category").as_deref() == Some(cat), fld(&w, Some(r), "end_date"), fnum(&w, Some(r), "level").unwrap_or(0.0))
        };
        if !of_cat {
            continue;
        }
        let ends = d_num(sx, "date_days", lval(sx, end)?)?;
        let current = match ends {
            Some(ends) => ends >= today(sx)?,
            None => true,
        };
        if current {
            best = best.max(level);
        }
    }
    Ok(best)
}

/// the n-th bare value's text of a block's table
fn bare_text(t: &Table, n: usize) -> R<Option<String>> {
    match t.get::<Value>(n)? {
        Value::Table(x) => Ok(vstr(&x.get::<Value>("text")?)),
        _ => Ok(None),
    }
}

/// the category's level from the intel value (common/intel_levels: the level whose `intel = { lo
/// hi }` holds it, its <category> field)
fn level_of_intel(sx: &Sx, v: f64, cat: &str) -> R<f64> {
    for name in def_names(sx, "common/intel_levels")? {
        let Some(d) = def(sx, "common/intel_levels", Some(&name))? else { continue };
        if let Value::Table(range) = def_value(sx, &d, "intel")? {
            let lo = bare_text(&range, 1)?.and_then(|t| lua_tonumber(t.as_bytes()));
            let hi = bare_text(&range, 2)?.and_then(|t| lua_tonumber(t.as_bytes()));
            if let (Some(lo), Some(hi)) = (lo, hi) {
                if v >= lo && v <= hi {
                    let b = def_block(sx, &d)?;
                    return Ok(b.and_then(|b| dtext(&b, cat).and_then(|t| lua_tonumber(t.as_bytes()))).unwrap_or(0.0));
                }
            }
        }
    }
    Ok(0.0)
}

/// CIntelData::GetIntelCategoryLevel [I]: the higher of the intel's level and the reports'
pub fn category_level(sx: &Sx, us: f64, them: f64, cat: &str) -> R<f64> {
    let d = intel_data(sx, us, them, false)?;
    let by_value = level_of_intel(sx, intel_value(sx, d)?, cat)?;
    Ok(by_value.max(report_level(sx, d, cat)?))
}

/// intel = { who value } (CIntelTrigger 0x3c26330): the intel value
fn intel(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((us, who)) = us_who(sx, e, ctx, "who")? else { return Ok(false) };
    sx.sync()?;
    let v = intel_of(sx, us, who)?;
    compare_value(sx, Some(v), e, ctx)
}

/// has_intel_level = { who category level } (CHasIntelLevelTrigger 0x3c26770)
fn has_intel_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((us, who, cat)) = who_category(sx, e, ctx)? else { return Ok(false) };
    let Some(x) = param(&e.value, "level") else { return Ok(false) };
    sx.sync()?;
    let level = category_level(sx, us, who, cat)?;
    Ok(x.op.compare(level, value(sx, x, ctx)?))
}

/// has_intel_report = { who category level } (CHasIntelReportTrigger 0x3c26c10): the reports'
/// level
fn has_intel_report(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((us, who, cat)) = who_category(sx, e, ctx)? else { return Ok(false) };
    let Some(x) = param(&e.value, "level") else { return Ok(false) };
    sx.sync()?;
    let d = intel_data(sx, us, who, false)?;
    let lv = report_level(sx, d, cat)?;
    let want = value(sx, x, ctx)?;
    if x.op == crate::script::tree::Op::Eq {
        return Ok(lv >= want);
    }
    Ok(x.op.compare(lv, want))
}

/// an intel item's category and level (common/intel_categories: `<category> = { intel_level = {
/// items } ... }`, the n-th intel_level block is level n - 1)
fn item_of(sx: &Sx, name: &str) -> R<Option<(String, f64)>> {
    let mut found = None;
    for cat in def_names(sx, "common/intel_categories")? {
        let Some(d) = def(sx, "common/intel_categories", Some(&cat))? else { continue };
        let Value::Table(block) = d.get::<Value>("block")? else { continue };
        let mut n = 0.0;
        for x in block.sequence_values::<Table>() {
            let x = x?;
            if !truthy(&x.get::<Value>("op")?) {
                continue;
            }
            let Value::Table(key) = x.get::<Value>("key")? else { continue };
            if vstr(&key.get::<Value>("text")?).as_deref() != Some("intel_level") {
                continue;
            }
            let Value::Table(items) = x.get::<Value>("value")? else { continue };
            if truthy(&items.get::<Value>("text")?) {
                continue;
            }
            for it in items.sequence_values::<Table>() {
                if vstr(&it?.get::<Value>("text")?).as_deref() == Some(name) {
                    found = Some((cat.clone(), n));
                }
            }
            n += 1.0;
        }
    }
    Ok(found)
}

/// CIntelData::GetIntelAvailability [I]: available when the category's level reaches the item's,
/// stale when it does not but the data's `stale_intel` keeps it
fn availability(sx: &Sx, us: f64, them: f64, name: &str) -> R<&'static str> {
    let Some((cat, level)) = item_of(sx, name)? else { return Ok("none") };
    if category_level(sx, us, them, &cat)? >= level {
        return Ok("available");
    }
    let d = intel_data(sx, us, them, false)?;
    let w = sx.world()?;
    if let Some(st) = fblock(&w, d, "stale_intel") {
        if w.field(st, name).is_some() || w.list(st).iter().any(|v| v == name) {
            return Ok("stale");
        }
    }
    Ok("none")
}

/// has_intel = { who intel } (CHasIntelTrigger 0x3c271e0), has_stale_intel (0x3c27660)
fn has_intel(sx: &Sx, e: &Stmt, ctx: &Ctx, want: &str) -> R<bool> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(false) };
    let who = param_country(sx, &e.value, "who", ctx)?;
    let name = param_text(&e.value, "intel");
    let (Some(who), Some(name)) = (who, name) else { return Ok(false) };
    sx.sync()?;
    Ok(availability(sx, us, who, name)? == want)
}

/// intel_level = { level <op> <name> system } (CIntelLevelTrigger 0x3b9ee00): our intel level of
/// the system (the country's `intel_level` list by system index) against the named level (none,
/// low, medium, high, full: 0..4 [I])
fn intel_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(false) };
    let sc = param_scope(sx, &e.value, "system", ctx)?;
    let x = param(&e.value, "level");
    let (Some(sc), Some(x)) = (sc, x) else { return Ok(false) };
    let mut system = id_if(sx, Some(&sc), "system");
    if system.is_none() {
        let f = sx.lua_fn(
            "diplomacy.system_of_any",
            "return function(kind, id) if rawget(_G, 'E') and E.system_of then return tonumber(E.system_of(kind, id)) end return nil end",
        )?;
        system = f.call(sx.kind_id(&sc)?)?;
    }
    let Some(system) = system else { return Ok(false) };
    let text = x.value.text();
    let want = match text.unwrap_or("") {
        "none" => Some(0.0),
        "low" => Some(1.0),
        "medium" => Some(2.0),
        "high" => Some(3.0),
        "full" => Some(4.0),
        _ => text.and_then(|t| lua_tonumber(t.as_bytes())),
    };
    let Some(want) = want else { return Ok(false) };
    let c = country(sx, us)?;
    let w = sx.world()?;
    let mut lv = 0.0;
    if let Some(block) = fblock(&w, c, "intel_level") {
        let index = lmod(system, 16777216.0) as usize;
        lv = w.list(block).get(index).and_then(|v| lua_tonumber(v.as_bytes())).unwrap_or(0.0);
    }
    Ok(x.op.compare(lv, want))
}

// ---------------------------------------------------------------------------------------------
// envoys (leaders of class envoy, `location = { type assignment id }`)

pub struct Envoy {
    pub id: f64,
    pub block: Block,
    pub location: Option<Block>,
}

/// the leader's class, its quotes left out
fn is_envoy(sx: &Sx, leader: Block) -> R<bool> {
    let w = sx.world()?;
    Ok(tostr(&w, w.field(leader, "class")).is_some_and(|c| c.replace('"', "") == "envoy"))
}

pub fn envoys_of(sx: &Sx, us: f64) -> R<Vec<Envoy>> {
    let c = country(sx, us)?;
    let ids = {
        let w = sx.world()?;
        list_nums(&w, fblock(&w, c, "owned_leaders"))
    };
    let mut out = Vec::new();
    for id in ids.into_iter().filter(|&x| x != NO_ID) {
        let Some(block) = object(sx, "leader", id)? else { continue };
        if is_envoy(sx, block)? {
            let location = fblock(&*sx.world()?, Some(block), "location");
            out.push(Envoy { id, block, location });
        }
    }
    Ok(out)
}

/// an envoy's `location`: its type, assignment and id
fn assignment(sx: &Sx, env: &Envoy) -> R<(Option<String>, Option<String>, Option<f64>)> {
    let Some(loc) = env.location else { return Ok((None, None, None)) };
    let w = sx.world()?;
    Ok((fstr(&w, Some(loc), "type"), fstr(&w, Some(loc), "assignment"), dref(&w, w.field(loc, "id"))))
}

/// is_improving_relations_with / is_harming_relations_with = <country> [I: an envoy of ours at
/// the country (`type = empire`) with that assignment]
fn envoy_with(sx: &Sx, e: &Stmt, ctx: &Ctx, want: &str) -> R<bool> {
    pair(sx, e, ctx, |sx, us, them| {
        for env in envoys_of(sx, us)? {
            let (t, a, id) = assignment(sx, &env)?;
            if t.as_deref() == Some("empire") && a.as_deref() == Some(want) && id == Some(them) {
                return Ok(true);
            }
        }
        Ok(false)
    })
}

/// num_envoys_to_federation / num_envoys_to_galcom <op> n (CNumEnvoysToFederation 0x3be4fe0: the
/// country's leaders whose location is the federation / the galactic community)
fn num_envoys_to(sx: &Sx, ctx: &Ctx, want: &str) -> R<Option<f64>> {
    let mut n = 0.0;
    if let Some(us) = this_country(sx, ctx)? {
        for env in envoys_of(sx, us)? {
            if assignment(sx, &env)?.0.as_deref() == Some(want) {
                n += 1.0;
            }
        }
    }
    Ok(Some(n))
}

/// envoy_opinion_change = { who value } (CEnvoyOpinionChangeTrigger 0x3b5c140 ->
/// CRelation::GetEnvoyOpinionEffect): our relation towards who, its envoy_opinion_positive +
/// envoy_opinion_negative [I: the sum]
fn envoy_opinion_change(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((us, who)) = us_who(sx, e, ctx, "who")? else { return Ok(false) };
    sx.sync()?;
    let r = d_relation(sx, us, who)?;
    let v = {
        let w = sx.world()?;
        fnum(&w, r, "envoy_opinion_positive").unwrap_or(0.0) + fnum(&w, r, "envoy_opinion_negative").unwrap_or(0.0)
    };
    compare_value(sx, Some(v), e, ctx)
}

/// remove_envoys_to = <country> (CRemoveEnvoysToEffect 0x37f38e0): our envoys at the country
/// (improving or harming relations) and our spy network's envoy against it unassigned
/// (CLeaderLocation::SetLeader: no location), the country's relation towards us loses them from
/// its `foreign_envoys` (CleanupForeignEnvoys)
fn remove_envoys_to(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(()) };
    sx.sync()?;
    let mut nets: Vec<(f64, Block)> = Vec::new();
    for id in all(sx, "spy_network")? {
        let id = id as f64;
        let Some(n) = object(sx, "spy_network", id)? else { continue };
        let w = sx.world()?;
        if dref(&w, w.field(n, "owner")) == Some(us) && dref(&w, w.field(n, "target")) == Some(them) {
            nets.push((id, n));
        }
    }
    let mut n = 0;
    for env in envoys_of(sx, us)? {
        let (t, _, id) = assignment(sx, &env)?;
        let net = nets.iter().find(|x| Some(x.0) == id).map(|x| x.1);
        let spy = t.as_deref() == Some("spy_network") && net.is_some();
        if !((t.as_deref() == Some("empire") && id == Some(them)) || spy) {
            continue;
        }
        {
            let w = sx.world()?;
            remove_key(&w, Some(env.block), "location");
            let loc = Tree::new().text("type", "none").text("assignment", "none").num("id", NO_ID);
            append_tree(&w, env.block, "location", &loc)?;
        }
        let r = d_relation(sx, them, us)?;
        let w = sx.world()?;
        list_remove(&w, r, "foreign_envoys", env.id);
        if t.as_deref() == Some("spy_network") {
            remove_key(&w, net, "leader");
        }
        n += 1;
    }
    if n > 0 {
        script_write(sx)?;
    }
    Ok(())
}

/// has_envoy_cooldown = yes/no (CHasEnvoyCooldownTrigger 0x3b9bec0): an envoy (an error
/// otherwise) whose location's assignment changed recently [I: the leader's `cooldown`-like
/// fields are not in the saves read; no cooldown]
fn has_envoy_cooldown(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (kind, id) = this_parts(sx, ctx)?;
    if &*kind != "leader" {
        return Ok(false);
    }
    let leader = match id {
        Some(id) => object(sx, "leader", id)?,
        None => None,
    };
    let Some(o) = leader else { return Ok(false) };
    if !is_envoy(sx, o)? {
        return Ok(false);
    }
    let v = sx.world()?.field(o, "cooldown");
    let cd = d_num(sx, "date_days", lval(sx, v)?)?;
    let on = match cd {
        Some(cd) => cd > today(sx)?,
        None => false,
    };
    Ok(on == yes(e))
}

/// envoy_location_country (scopes.log: an envoy to the empire it is appointed to): its
/// location's country (`type = empire`)
fn link_envoy_location_country(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(cur) = cur else { return err("attempt to index a nil value (a scope)") };
    let Some(id) = id_if(sx, Some(cur), "leader") else { return Ok(None) };
    let o = object(sx, "leader", id)?;
    let c = {
        let w = sx.world()?;
        let loc = fblock(&w, o, "location");
        if fstr(&w, loc, "type").as_deref() != Some("empire") {
            return Ok(None);
        }
        dref(&w, fld(&w, loc, "id"))
    };
    match c {
        Some(c) if alive(sx, c)? => Ok(Some(s(sx, "country", c)?)),
        _ => Ok(None),
    }
}

// ---------------------------------------------------------------------------------------------
// power, weight, the AI

/// diplomacy_weight <op> x (CDiplomacyWeightTrigger 0x3b89f40: CCountry +0x2f40, a modifier
/// total the game recomputes) [I: not in the save; the engine's value when it has one, else the
/// country's economy, fleet and technology power summed as the base diplomatic weight's
/// contributions]
fn diplomacy_weight(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    Ok(match this_country(sx, ctx)? {
        Some(us) => {
            let f = sx.lua_fn(
                "diplomacy.weight",
                "return function(us) local E = rawget(_G, 'E') if E and E.diplomatic_weight then return true, E.diplomatic_weight(us) end return false end",
            )?;
            let (has, v): (bool, Value) = f.call(us)?;
            if has {
                vnum(&v)
            } else {
                let c = country(sx, us)?;
                let w = sx.world()?;
                let n = |k: &str| fnum(&w, c, k).unwrap_or(0.0);
                Some(n("economy_power") + n("military_power") + n("tech_power"))
            }
        }
        None => None,
    })
}

fn power(sx: &Sx, ids: &[f64], cat: &str) -> R<f64> {
    let mut p = 0.0;
    for &id in ids {
        let c = country(sx, id)?;
        let (f, ec, t) = {
            let w = sx.world()?;
            let n = |k: &str| fnum(&w, c, k).unwrap_or(0.0);
            (n("military_power"), n("economy_power"), n("tech_power"))
        };
        match cat {
            "fleet" => p += f,
            "economy" => p += ec,
            "technology" => p += t,
            _ => {
                p = p
                    + f * define(sx, "NAI", "RELATIVE_POWER_FLEET_MULT", 2.0)?
                    + ec * define(sx, "NAI", "RELATIVE_POWER_ECONOMY_MULT", 3.0)?
                    + t * define(sx, "NAI", "RELATIVE_POWER_TECH_MULT", 1.0)?;
            }
        }
    }
    Ok(p)
}

/// relative_power = { who category value <op> <level> } (CRelativePowerTrigger 0x3bcac00 ->
/// CalculateRelativePower): our power over theirs in the category (fleet: military_power,
/// economy, technology; all: weighted by RELATIVE_POWER_FLEET/ECONOMY/TECH_MULT), the ratio's
/// level: < 1/OVERWHELMING pathetic, < 1/SUPERIOR inferior, <= SUPERIOR equivalent [I: the
/// boundary], <= OVERWHELMING superior, else overwhelming; a federation sums its members
fn relative_power(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (kind, id) = this_parts(sx, ctx)?;
    let ours = match (&*kind, id) {
        ("country", Some(id)) if alive(sx, id)? => vec![id],
        ("federation", Some(id)) if object(sx, "federation", id)?.is_some() => d_ids(sx, "members", id)?,
        _ => return Ok(false),
    };
    let who = param_country(sx, &e.value, "who", ctx)?;
    let x = param(&e.value, "value");
    let (Some(who), Some(x)) = (who, x) else { return Ok(false) };
    let cat = param_text(&e.value, "category").unwrap_or("all");
    sx.sync()?;
    let a = power(sx, &ours, cat)?;
    let b = power(sx, &[who], cat)?;
    let ratio = if b > 0.0 {
        a / b
    } else if a > 0.0 {
        f64::INFINITY
    } else {
        1.0
    };
    let sup = define(sx, "NAI", "RELATIVE_POWER_SUPERIOR", 1.5)?;
    let over = define(sx, "NAI", "RELATIVE_POWER_OVERWHELMING", 2.5)?;
    let lv = if ratio < 1.0 / over {
        0.0
    } else if ratio < 1.0 / sup {
        1.0
    } else if ratio <= sup {
        2.0
    } else if ratio <= over {
        3.0
    } else {
        4.0
    };
    let want = match x.value.text().unwrap_or("") {
        "pathetic" => 0.0,
        "inferior" => 1.0,
        "equivalent" => 2.0,
        "superior" => 3.0,
        "overwhelming" => 4.0,
        _ => return Ok(false),
    };
    Ok(x.op.compare(lv, want))
}

/// has_attitude_behavior = { target behavior } (CHasAttitudeBehavior 0x3b60960): the AI's
/// attitude towards the target (CCountryAI::GetAttitude), its behaviour list (common/
/// ai_attitudes `behaviour = { attack = yes ... }`) has the named one
fn has_attitude_behavior(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = us_block(sx, e, ctx)? else { return Ok(false) };
    let them = param_country(sx, &e.value, "target", ctx)?;
    let want = param_text(&e.value, "behavior");
    let (Some(them), Some(want)) = (them, want) else { return Ok(false) };
    if !d_is(sx, "has_ai", us)? {
        return Ok(false);
    }
    sx.sync()?;
    let att = d_str(sx, "attitude", (us, them))?;
    let d = def_of(sx, "common/ai_attitudes", att.as_deref())?;
    Ok(d.is_some_and(|d| dblock(&d, "behaviour").is_some_and(|b| dtext(b, want) == Some("yes"))))
}

/// ai_wants_to_negotiate_agreement (CAiWantsToNegotiateAgreementTrigger): the AI's wish to
/// renegotiate an agreement [I: the AI's agreement evaluation is not ported; an AI subject or
/// overlord whose agreement's preset no longer matches its terms]
fn ai_wants_to_negotiate_agreement(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let mut r = false;
    if let Some(us) = this_country(sx, ctx)? {
        if d_is(sx, "has_ai", us)? {
            sx.sync()?;
            if let Value::Table(list) = d(sx, "agreements", ())? {
                for a in list.sequence_values::<Table>() {
                    let block = block_id(sx, &a?.get::<Value>("block")?)?;
                    let w = sx.world()?;
                    let o = dref(&w, fld(&w, block, "owner"));
                    let t = dref(&w, fld(&w, block, "target"));
                    if o == Some(us) || t == Some(us) {
                        if let Some(td) = fblock(&w, block, "term_data") {
                            if w.field(td, "agreement_preset").is_none() {
                                r = true;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }
    if e.value.text() == Some("no") {
        return Ok(!r);
    }
    Ok(r)
}

/// run_ai_strategic_war_data = yes (CRunAIStrategicWarDataEffect 0x37857f0 [V]: the country's AI
/// (+0x1ad8) gets CCountryAI::SetNeedAIStrategicWarData, a request for its strategic war data to
/// be computed again; not saved): the request kept in the script state
/// (eval.state.ai_war_data_requests[country]) for engine.ai
fn run_ai_strategic_war_data(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text() != Some("yes") {
        return Ok(());
    }
    let f = sx.lua_fn(
        "diplomacy.war_data_request",
        "local eval = ... return function(us) local r = eval.state.ai_war_data_requests or {} eval.state.ai_war_data_requests = r r[us] = true end",
    )?;
    f.call::<()>(us)?;
    script_write(sx)
}

/// force_show_diplomacy / force_show_espionage = <country> (CForceShowDiplomacyEffectBase
/// 0x37f3c30): for the local human only, CInGameIdler::ShowDiplomacyView on the target (the
/// diplomacy or espionage tab); the request is left in the script state (eval.state.ui_request)
/// for the front end to show
fn force_show(sx: &Sx, e: &Stmt, ctx: &Ctx, tab: &str) -> R<()> {
    let Some((us, them)) = us_them(sx, e, ctx)? else { return Ok(()) };
    if !d_is(sx, "flag", (us, them, "communications"))? {
        return Ok(());
    }
    let f = sx.lua_fn(
        "diplomacy.ui_request",
        "local eval = ... return function(tab, us, them) eval.state.ui_request = { view = 'diplomacy', tab = tab, country = us, target = them } end",
    )?;
    f.call::<()>((tab, us, them))?;
    script_write(sx)
}

pub fn register(b: &mut Builder) {
    macro_rules! triggers {
        ($f:ident, $($name:literal => $arg:expr),+ $(,)?) => {
            $(b.trigger($name, |sx, e, ctx| $f(sx, e, ctx, $arg));)+
        };
    }
    macro_rules! effects {
        ($f:ident, $($name:literal => $arg:expr),+ $(,)?) => {
            $(b.effect($name, |sx, e, ctx| $f(sx, e, ctx, $arg));)+
        };
    }

    b.effect("establish_communications", establish_communications);
    b.effect("establish_communications_no_message", establish_communications);
    b.effect("remove_communications", remove_communications);
    b.effect("establish_contact", establish_contact);
    num_trigger!(b, "perc_communications_with_playable", perc_communications_with_playable);
    b.effect("add_trust", add_trust);
    b.effect("add_threat", add_threat);
    b.effect("set_relation_flag", set_relation_flag);
    b.effect("remove_relation_flag", remove_relation_flag);
    b.effect("clear_relations", clear_relations);
    b.effect("end_truce", end_truce);
    b.effect("set_truce", set_truce);
    b.effect("end_rivalry", end_rivalry);
    b.effect("guarantee_country", guarantee_country);
    b.effect("add_claims", add_claims);
    b.effect("remove_claims", remove_claims);
    b.effect("add_casus_belli", add_casus_belli);
    b.effect("check_casus_belli_valid", check_casus_belli_valid);
    b.effect("add_intel", add_intel);
    b.effect("add_intel_report", add_intel_report);
    b.effect("clear_intel_report", clear_intel_report);
    b.trigger("intel", intel);
    b.trigger("has_intel_level", has_intel_level);
    b.trigger("has_intel_report", has_intel_report);
    triggers!(has_intel, "has_intel" => "available", "has_stale_intel" => "stale");
    b.trigger("intel_level", intel_level);
    triggers!(envoy_with, "is_improving_relations_with" => "improve_relations", "is_harming_relations_with" => "harm_relations");
    num_trigger!(b, "num_envoys_to_federation", |sx, ctx| num_envoys_to(sx, ctx, "federation"));
    num_trigger!(b, "num_envoys_to_galcom", |sx, ctx| num_envoys_to(sx, ctx, "galactic_community"));
    b.trigger("envoy_opinion_change", envoy_opinion_change);
    b.effect("remove_envoys_to", remove_envoys_to);
    b.trigger("has_envoy_cooldown", has_envoy_cooldown);
    b.link("envoy_location_country", link_envoy_location_country);
    num_trigger!(b, "diplomacy_weight", diplomacy_weight);
    b.trigger("relative_power", relative_power);
    b.trigger("has_attitude_behavior", has_attitude_behavior);
    b.trigger("ai_wants_to_negotiate_agreement", ai_wants_to_negotiate_agreement);
    b.effect("run_ai_strategic_war_data", run_ai_strategic_war_data);
    effects!(force_show, "force_show_diplomacy" => "diplomacy", "force_show_espionage" => "espionage");
}

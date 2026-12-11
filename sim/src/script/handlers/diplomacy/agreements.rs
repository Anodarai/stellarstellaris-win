//! `simscript/handlers/diplomacy_agreements.lua`: subject agreements and subjects
//! (docs/script_diplomacy.md): making a subject, the agreement's preset, terms and rules, loyalty
//! and the specialist conversion, and the triggers on them.
//!
//! An agreement is the save's `agreements = { agreements = { <id> = { owner target active_status
//! date_added date_changed term_data subject_specialization } } }` (CAgreement::WriteMembers
//! 0x220b6d0 [V]); its term_data has the rules (`can_subject_be_integrated
//! can_subject_do_diplomacy can_subject_vote has_access has_sensors joins_overlord_wars
//! calls_overlord_to_war subject_expansion_type`), `agreement_preset` and the `discrete_terms` /
//! `resource_terms` lists of `{ key value }` (as the game's save after set_subject_of shows). The
//! subject has `overlord`, `subject_date` and `loyalty`, the overlord `subjects`, both relations
//! `subject = yes`.

use std::cell::RefCell;

use mlua::{Table, Value};

use super::common::*;
use crate::script::core::{err, truthy, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;
use crate::world::{Block, Token, Value as W};

/// the scope's agreement (a scope of that kind only): its id and block
fn agreement(sx: &Sx, ctx: &Ctx) -> R<Option<(f64, Block)>> {
    let sc = sx.this(ctx)?;
    let Some(id) = id_if(sx, sc.as_ref(), "agreement") else { return Ok(None) };
    Ok(object(sx, "agreement", id)?.map(|b| (id, b)))
}

fn term_data(sx: &Sx, a: Block, create: bool) -> R<Option<Block>> {
    let w = sx.world()?;
    if create {
        return Ok(Some(w.child(a, "term_data")?));
    }
    Ok(fblock(&w, Some(a), "term_data"))
}

fn made_term_data(sx: &Sx, a: Block) -> R<Block> {
    need(term_data(sx, a, true)?)
}

/// a term's entry (`{ key value }`) in the list
fn term_entry(sx: &Sx, td: Option<Block>, list: &str, key: &str) -> R<Option<Block>> {
    let w = sx.world()?;
    Ok(blocks(&w, fblock(&w, td, list)).into_iter().find(|&b| fstr(&w, Some(b), "key").as_deref() == Some(key)))
}

/// a discrete or resource term's value
fn term_value(sx: &Sx, td: Option<Block>, key: &str) -> R<Option<W>> {
    let b = match term_entry(sx, td, "discrete_terms", key)? {
        Some(b) => Some(b),
        None => term_entry(sx, td, "resource_terms", key)?,
    };
    Ok(fld(&*sx.world()?, b, "value"))
}

/// a term's value as it is given: a text, or a number a definition's table has
enum Term {
    Text(String),
    Num(f64),
}

impl Term {
    fn token(&self) -> Token<'_> {
        match self {
            Term::Text(t) => Token::Text(t),
            Term::Num(n) => Token::Num(*n),
        }
    }
}

fn set_term(sx: &Sx, td: Block, list: &str, key: &str, value: &Term) -> R<()> {
    let w = sx.world()?;
    match term_entry(sx, Some(td), list, key)? {
        Some(b) => {
            w.set(b, "value", value.token()).map_err(crate::world::Error::from)?;
        }
        None => {
            let t = Tree::new().text("key", key);
            let t = match value {
                Term::Text(v) => t.text("value", v.clone()),
                Term::Num(n) => t.num("value", *n),
            };
            let b = t.build(&w)?;
            let l = w.child(td, list)?;
            w.push_block(l, b)?;
        }
    }
    Ok(())
}

/// the rules (CAgreementTermData::Set*: the term_data's fields), each from its effect's value; a
/// discrete term's activate_effect sets them (common/agreement_term_values)
fn rule(name: &str) -> (&'static str, &'static [&'static str]) {
    const YES_NO: &[&str] = &["yes", "no"];
    const WARS: &[&str] = &["none", "defensive", "offensive", "all"];
    match name {
        "set_rule_can_subject_be_integrated" => ("can_subject_be_integrated", YES_NO),
        "set_rule_can_subject_do_diplomacy" => ("can_subject_do_diplomacy", YES_NO),
        "set_rule_can_subject_vote" => ("can_subject_vote", YES_NO),
        "set_rule_can_subject_expand" => ("subject_expansion_type", &["can_expand", "can_expand_with_tithe", "cannot_expand"]),
        "set_rule_join_overlord_wars" => ("joins_overlord_wars", WARS),
        "set_rule_join_subject_wars" => ("calls_overlord_to_war", WARS),
        "set_rule_subject_has_access" => ("has_access", YES_NO),
        _ => ("has_sensors", YES_NO),
    }
}

/// one rival pair taken out: `a`'s `rivals` loses `b`, its relation its `is_rival`
fn unrival(sx: &Sx, a: f64, b: f64) -> R<()> {
    let m = block_id(sx, &d(sx, "diplomacy_module", a)?)?;
    list_remove(&*sx.world()?, m, "rivals", b);
    let r = d_relation(sx, a, b)?;
    remove_key(&*sx.world()?, r, "is_rival");
    Ok(())
}

/// set_rule_* = <value> (CSetRule*Effect 0x37d17a0..0x37d2080): the agreement's rule; a subject
/// that may no longer do diplomacy loses its rivals and is no one's rival
/// (ClearRivalsAndReverseRivals); one that may vote again has its voting rights checked
fn set_rule(sx: &Sx, e: &Stmt, ctx: &Ctx, name: &str) -> R<()> {
    let (field, allowed) = rule(name);
    let Some((_, a)) = agreement(sx, ctx)? else { return Ok(()) };
    let Some(v) = e.value.text().filter(|v| allowed.contains(v)) else { return Ok(()) };
    sx.sync()?;
    let td = made_term_data(sx, a)?;
    set_text(&*sx.world()?, td, field, v)?;
    if name == "set_rule_can_subject_do_diplomacy" && v == "no" {
        let subj = {
            let w = sx.world()?;
            dref(&w, w.field(a, "target"))
        };
        if let Some(subj) = subj {
            for r in d_ids(sx, "rivals", subj)? {
                unrival(sx, subj, r)?;
            }
            let ids = sx.world()?.all("country");
            for id in ids.into_iter().map(f64::from) {
                if d_is(sx, "is_rivaling", (id, subj))? {
                    unrival(sx, id, subj)?;
                }
            }
        }
    }
    script_write(sx)
}

thread_local! {
    /// the (agreement, term value) activations under way
    static ACTIVATING: RefCell<Vec<(u64, String)>> = const { RefCell::new(Vec::new()) };
}

/// takes the last of `ACTIVATING` off when the activation ends
struct Activating;

impl Drop for Activating {
    fn drop(&mut self) {
        ACTIVATING.with(|a| a.borrow_mut().pop());
    }
}

/// a term value's activate_effect (common/agreement_term_values), the agreement's scope.
/// Not again while it runs: specialist_none's effect is `convert_to_specialist = none`, which
/// activates specialist_none. The Lua recursed until a stack overflow that `H.run`'s pcall caught
/// (the same world, as each level writes the same); here that overflow would end the process.
fn activate(sx: &Sx, aid: f64, value: &Term) -> R<()> {
    let Term::Text(value) = value else { return Ok(()) };
    let key = (aid.to_bits(), value.to_string());
    if ACTIVATING.with(|a| a.borrow().contains(&key)) {
        return Ok(());
    }
    ACTIVATING.with(|a| a.borrow_mut().push(key));
    let _active = Activating;
    if let Some(d) = def(sx, "common/agreement_term_values", Some(value))? {
        let effect = def_value(sx, &d, "activate_effect")?;
        run(sx, Some(effect), Some(s(sx, "agreement", aid)?), None)?;
    }
    Ok(())
}

fn text_of(v: &Value) -> Option<String> {
    match v {
        Value::Table(t) => vstr(&t.raw_get::<Value>("text").ok()?),
        _ => None,
    }
}

/// the terms of a block `{ key value ... }` (a preset's term_data, set_agreement_terms) applied:
/// discrete terms set and activated, resource subsidies (resource_subsidies_<r> = n) set
fn apply_terms(sx: &Sx, aid: f64, a: Block, block: &Table) -> R<()> {
    let td = made_term_data(sx, a)?;
    let field: mlua::Function = sx.module("engine.world")?.get("field")?;
    for x in block.clone().sequence_values::<Value>() {
        let x = x?;
        let Value::Table(t) = &x else { continue };
        let op: Value = t.raw_get("op")?;
        let key: Value = t.raw_get("key")?;
        if truthy(&op) && truthy(&key) {
            let (Some(k), Some(v)) = (text_of(&key), text_of(&t.raw_get::<Value>("value")?)) else { continue };
            let v = Term::Text(v);
            if k.starts_with("resource_subsidies_") {
                set_term(sx, td, "resource_terms", &k, &v)?;
            } else if def(sx, "common/agreement_terms", Some(&k))?.is_some() {
                set_term(sx, td, "discrete_terms", &k, &v)?;
                activate(sx, aid, &v)?;
            }
        } else if !truthy(&op) && !truthy(&t.raw_get::<Value>("text")?) {
            // `{ key value }` entries (a preset's discrete_terms / resource_terms lists)
            let k: Value = field.call((t.clone(), "key"))?;
            let v: Value = field.call((t.clone(), "value"))?;
            if !truthy(&k) || !truthy(&v) {
                continue;
            }
            let Some(k) = vstr(&k) else { return err("attempt to call method 'match' (a nil value)") };
            let v = match &v {
                Value::String(_) => Term::Text(vstr(&v).unwrap_or_default()),
                other => match vnum(other) {
                    Some(n) => Term::Num(n),
                    None => continue,
                },
            };
            if k.starts_with("resource_subsidies_") {
                set_term(sx, td, "resource_terms", &k, &v)?;
            } else {
                set_term(sx, td, "discrete_terms", &k, &v)?;
                activate(sx, aid, &v)?;
            }
        }
    }
    Ok(())
}

/// a preset's terms (common/agreement_presets `term_data = { discrete_terms = { { key value } }
/// resource_terms = { ... } }`)
fn apply_preset(sx: &Sx, aid: f64, a: Block, preset: &str, terms: bool) -> R<bool> {
    let Some(d) = def(sx, "common/agreement_presets", Some(preset))? else { return Ok(false) };
    let td = made_term_data(sx, a)?;
    set_quoted(&*sx.world()?, td, "agreement_preset", preset)?;
    if terms {
        if let Value::Table(data) = def_value(sx, &d, "term_data")? {
            let field: mlua::Function = sx.module("engine.defs")?.get("field")?;
            for list in ["discrete_terms", "resource_terms"] {
                if let Value::Table(l) = field.call::<Value>((data.clone(), list))? {
                    apply_terms(sx, aid, a, &l)?;
                }
            }
        }
    }
    Ok(true)
}

fn changed_today(sx: &Sx, a: Block) -> R<()> {
    let date = date_text(sx, None)?;
    set_text(&*sx.world()?, a, "date_changed", &date)?;
    script_write(sx)
}

/// set_agreement_preset = { preset apply_terms } (CSetAgreementPresetEffect 0x37d3200): the
/// preset, its terms applied unless apply_terms = no (EnsureTermsArePossible not modelled)
fn set_agreement_preset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((aid, a)) = agreement(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(preset) = param_text(&e.value, "preset") else { return Ok(()) };
    sx.sync()?;
    if apply_preset(sx, aid, a, preset, param_text(&e.value, "apply_terms") != Some("no"))? {
        changed_today(sx, a)?;
    }
    Ok(())
}

/// set_agreement_terms = { <term> = <value> resource_subsidies_<r> = n ... }
/// (CSetAgreementTermsEffect 0x37d2880: SetDiscreteValue / SetResourceValue)
fn set_agreement_terms(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((aid, a)) = agreement(sx, ctx)? else { return Ok(()) };
    let Some(b) = e.value.block() else { return Ok(()) };
    sx.sync()?;
    apply_terms(sx, aid, a, &sx.lh(&b.lua)?)?;
    changed_today(sx, a)
}

/// `tostring(world.field(td, "agreement_preset") or ""):gsub('"', "")`
fn preset_of(sx: &Sx, td: Block) -> R<String> {
    let w = sx.world()?;
    Ok(tostr(&w, w.field(td, "agreement_preset")).unwrap_or_default().replace('"', ""))
}

/// agreement_preset = <preset> (CAgreementPresetTrigger 0x3c0d590)
fn agreement_preset(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((_, a)) = agreement(sx, ctx)? else { return Ok(false) };
    let Some(td) = term_data(sx, a, false)? else { return Ok(false) };
    Ok(Some(preset_of(sx, td)?.as_str()) == e.value.text())
}

/// has_term_value = { term value } (CHasTermValueTrigger 0x3c0c8d0: GetDiscreteValue)
fn has_term_value(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((_, a)) = agreement(sx, ctx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let (t, v) = (param_text(&e.value, "term"), param_text(&e.value, "value"));
    let Some(t) = t else { return Ok(false) };
    let have = term_value(sx, term_data(sx, a, false)?, t)?;
    let w = sx.world()?;
    Ok(match (have, v) {
        (None, None) => true,
        (Some(W::Text(x)), Some(v)) => w.str(x) == v,
        _ => false,
    })
}

/// the specialization (`subject_specialization = { subject_conversion_process = { progress
/// in_progress done ignore } level experience }`): active with a specialist_type term other than
/// specialist_none and no conversion running [I: CSubjectSpecialization::IsActive]
fn has_active_specialization(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((_, a)) = agreement(sx, ctx)? else { return Ok(false) };
    let Some(want) = e.value.text() else { return Ok(false) };
    let sp = term_value(sx, term_data(sx, a, false)?, "specialist_type")?;
    let w = sx.world()?;
    // (None: no term, `specialist_none`; a number equals no text)
    let sp: Option<String> = match sp {
        None => Some("specialist_none".into()),
        Some(W::Text(t)) => Some(w.str(t).into_owned()),
        Some(_) => None,
    };
    let proc = w.path(a, &["subject_specialization", "subject_conversion_process"]).and_then(W::block);
    let converting = fstr(&w, proc, "in_progress").as_deref() == Some("yes");
    if sp.as_deref() == Some("specialist_none") || converting {
        return Ok(false);
    }
    Ok(want == "any" || sp.as_deref() == Some(want))
}

/// convert_to_specialist = <type / none> (CConvertToSpecialistEffect 0x37d2250): none finishes
/// the conversion at specialist_none (FinishConversion); a type starts its conversion
/// (StartConversion: the process in progress from 0, its target kept as `type` [I])
fn convert_to_specialist(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((aid, a)) = agreement(sx, ctx)? else { return Ok(()) };
    let Some(v) = e.value.text() else { return Ok(()) };
    if v != "none" && def(sx, "common/specialist_subject_types", Some(v))?.is_none() {
        return Ok(());
    }
    sx.sync()?;
    let w = sx.world()?;
    let ss = w.child(a, "subject_specialization")?;
    let proc = w.child(ss, "subject_conversion_process")?;
    if v == "none" {
        let none = Term::Text("specialist_none".into());
        set_term(sx, made_term_data(sx, a)?, "discrete_terms", "specialist_type", &none)?;
        activate(sx, aid, &none)?;
        set_text(&w, proc, "in_progress", "no")?;
        set_text(&w, proc, "done", "no")?;
        set_num(&w, proc, "progress", 0.0)?;
        remove_key(&w, Some(proc), "type");
    } else {
        set_text(&w, proc, "in_progress", "yes")?;
        set_text(&w, proc, "done", "no")?;
        set_num(&w, proc, "progress", 0.0)?;
        set_text(&w, proc, "type", v)?;
    }
    script_write(sx)
}

/// add_loyalty = <n> (CAddLoyaltyEffect 0x37d3440): the agreement's subject (target), its
/// loyalty plus n within SUBJECT_LOYALTY_MIN..MAX [I: the bounds]
fn add_loyalty(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some((_, a)) = agreement(sx, ctx)? else { return Ok(()) };
    let subj = {
        let w = sx.world()?;
        dref(&w, w.field(a, "target"))
    };
    let Some(subj) = subj else { return Ok(()) };
    if !alive(sx, subj)? {
        return Ok(());
    }
    let v = value(sx, e, ctx)?;
    sx.sync()?;
    let c = need(country(sx, subj)?)?;
    let l = fnum(&*sx.world()?, Some(c), "loyalty").unwrap_or(0.0) + v;
    let min = define(sx, "NGameplay", "SUBJECT_LOYALTY_MIN", -100.0)?;
    let max = define(sx, "NGameplay", "SUBJECT_LOYALTY_MAX", 100.0)?;
    set_num(&*sx.world()?, c, "loyalty", fixed(Some(l.min(max).max(min))))?;
    script_write(sx)
}

/// a new agreement's rules before its preset's terms set theirs [I]
const DEFAULT_RULES: [(&str, &str); 8] = [
    ("can_subject_be_integrated", "no"),
    ("can_subject_do_diplomacy", "yes"),
    ("can_subject_vote", "no"),
    ("has_access", "yes"),
    ("has_sensors", "no"),
    ("joins_overlord_wars", "none"),
    ("calls_overlord_to_war", "none"),
    ("subject_expansion_type", "can_expand"),
];

/// `D.agreement(overlord, subject)`: its id and block
fn between(sx: &Sx, overlord: f64, subject: f64) -> R<Option<(f64, Block)>> {
    match d(sx, "agreement", (overlord, subject))? {
        Value::Table(t) => {
            let id = vnum(&t.get::<Value>("id")?);
            let b = block_id(sx, &t.get::<Value>("block")?)?;
            Ok(id.zip(b))
        }
        _ => Ok(None),
    }
}

/// the overlord dropped (CCountry::ClearOverlord): the subject's `overlord`, the overlord's
/// `subjects`, both relations' `subject`, their agreement
fn clear_overlord(sx: &Sx, subj: f64) -> R<()> {
    let o = match d_num(sx, "overlord", subj)? {
        Some(o) => Some(o),
        None => {
            let c = country(sx, subj)?;
            let w = sx.world()?;
            dref(&w, fld(&w, c, "overlord"))
        }
    };
    let Some(o) = o else { return Ok(()) };
    let w = sx.world()?;
    remove_key(&w, country(sx, subj)?, "overlord");
    remove_key(&w, country(sx, subj)?, "subject_date");
    list_remove(&w, country(sx, o)?, "subjects", subj);
    let r = d_relation(sx, subj, o)?;
    remove_key(&w, r, "subject");
    let r = d_relation(sx, o, subj)?;
    remove_key(&w, r, "subject");
    if let Some((id, _)) = between(sx, o, subj)? {
        w.remove(store("agreement"), id as u32)?;
    }
    Ok(())
}

/// set_subject_of = { who use_demanded_terms allow_instant_negotiation preset } (CSetSubjectOfEffect
/// 0x37676c0): the old overlord cleared; with an agreement already between the two only its
/// preset changes; else CCountry::SetNewOverlord: `overlord`, `subject_date`, the overlord's
/// `subjects`, `subject = yes` both ways, a new agreement (owner = overlord, target = subject) with
/// the preset's terms (preset_vassal without one [I: the default preset])
fn set_subject_of(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(who) = param_country(sx, &e.value, "who", ctx)? else { return Ok(()) };
    if who == us {
        return Ok(());
    }
    let preset = param_text(&e.value, "preset").unwrap_or("preset_vassal");
    sx.sync()?;
    if let Some((id, b)) = between(sx, who, us)? {
        let owner = {
            let w = sx.world()?;
            dref(&w, w.field(b, "owner"))
        };
        if owner == Some(who) {
            apply_preset(sx, id, b, preset, true)?;
            return script_write(sx);
        }
    }
    clear_overlord(sx, us)?;
    let c = need(country(sx, us)?)?;
    let w = sx.world()?;
    set_num(&w, c, "overlord", who)?;
    let date = date_text(sx, None)?;
    append(&w, c, "subject_date", Token::Text(&date), true)?;
    list_add(&w, need(country(sx, who)?)?, "subjects", us)?;
    for (x, y) in [(us, who), (who, us)] {
        let r = need(relation(sx, x, y, true)?)?;
        set_text(&w, r, "subject", "yes")?;
    }
    let aid = next_id(sx, "agreement")?;
    let empty = Tree::new().build(&w)?;
    let a = w.create(store("agreement"), aid as u32, empty)?;
    append(&w, a, "owner", Token::Num(who), false)?;
    append(&w, a, "target", Token::Num(us), false)?;
    append(&w, a, "active_status", Token::Text("active"), false)?;
    let date = date_text(sx, None)?;
    append(&w, a, "date_added", Token::Text(&date), true)?;
    append(&w, a, "date_changed", Token::Text(&date), true)?;
    let td = w.child(a, "term_data")?;
    for (k, v) in DEFAULT_RULES {
        set_text(&w, td, k, v)?;
    }
    apply_preset(sx, aid, a, preset, true)?;
    let ss = w.child(a, "subject_specialization")?;
    let proc = w.child(ss, "subject_conversion_process")?;
    set_num(&w, proc, "progress", 0.0)?;
    set_text(&w, proc, "in_progress", "no")?;
    set_text(&w, proc, "done", "no")?;
    set_text(&w, proc, "ignore", "no")?;
    set_num(&w, ss, "level", 0.0)?;
    set_num(&w, ss, "experience", 0.0)?;
    if w.field(c, "loyalty").is_none() {
        set_num(&w, c, "loyalty", 0.0)?;
    }
    script_write(sx)
}

/// vassals <op> n (CVassalsTrigger 0x3ba4ef0): the subjects whose agreement's preset
/// (CalcSubjectAgreementPreset) is the vassal preset
fn vassals(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(None) };
    let mut n = 0.0;
    for subj in d_ids(sx, "subjects", us)? {
        let Some((_, b)) = between(sx, us, subj)? else { continue };
        if let Some(td) = term_data(sx, b, false)? {
            if preset_of(sx, td)? == "preset_vassal" {
                n += 1.0;
            }
        }
    }
    Ok(Some(n))
}

/// subject_can_diplomacy = <country> (CSubjectCanDiplomacy 0x3ba5350 -> CalcCanDoDiplomacy): a
/// subject (an error otherwise) whose agreement lets it do diplomacy [I: the target is not read]
fn subject_can_diplomacy(sx: &Sx, _: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    let Some(o) = d_num(sx, "overlord", us)? else { return Ok(false) };
    let Some((_, b)) = between(sx, o, us)? else { return Ok(false) };
    let td = term_data(sx, b, false)?;
    let w = sx.world()?;
    Ok(fstr(&w, td, "can_subject_do_diplomacy").as_deref() == Some("yes"))
}

/// has_secret_fealty_from_subject_of = <country> (CHasSecretFealtyFromSubjectOfTrigger
/// 0x3c16580): a subject of the target (its `subjects`) whose relation towards us has
/// `secret_fealty`
fn has_secret_fealty_from_subject_of(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    let Some(them) = target_country(sx, e, ctx)? else { return Ok(false) };
    for subj in d_ids(sx, "subjects", them)? {
        if d_is(sx, "flag", (subj, us, "secret_fealty"))? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// any_agreement / every_agreement / ... (a country's agreements, as overlord or subject; every
/// agreement without a country)
fn list_agreement(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let mut out = Vec::new();
    let all: Value = d(sx, "agreements", ())?;
    let Value::Table(all) = all else { return Ok(out) };
    let country_scope = sc.is_some_and(|s| kind_is(sx, s, "country"));
    let me = sc.and_then(|s| num_id(sx, s));
    for a in all.sequence_values::<Table>() {
        let a = a?;
        let Some(id) = vnum(&a.get::<Value>("id")?) else { continue };
        let b = block_id(sx, &a.get::<Value>("block")?)?;
        let (o, t) = {
            let w = sx.world()?;
            (dref(&w, fld(&w, b, "owner")), dref(&w, fld(&w, b, "target")))
        };
        if !country_scope || o == me || t == me {
            out.push(s(sx, "agreement", id)?);
        }
    }
    Ok(out)
}

pub fn register(b: &mut Builder) {
    macro_rules! rules {
        ($($name:literal),*) => {
            $(b.effect($name, |sx, e, ctx| set_rule(sx, e, ctx, $name));)*
        };
    }
    rules!(
        "set_rule_can_subject_be_integrated",
        "set_rule_can_subject_do_diplomacy",
        "set_rule_can_subject_vote",
        "set_rule_can_subject_expand",
        "set_rule_join_overlord_wars",
        "set_rule_join_subject_wars",
        "set_rule_subject_has_access",
        "set_rule_subject_has_sensors"
    );
    b.effect("set_agreement_preset", set_agreement_preset);
    b.effect("set_agreement_terms", set_agreement_terms);
    b.trigger("agreement_preset", agreement_preset);
    b.trigger("has_term_value", has_term_value);
    b.trigger("has_active_specialization", has_active_specialization);
    b.effect("convert_to_specialist", convert_to_specialist);
    b.effect("add_loyalty", add_loyalty);
    b.effect("set_subject_of", set_subject_of);
    num_trigger!(b, "vassals", vassals);
    b.trigger("subject_can_diplomacy", subject_can_diplomacy);
    b.trigger("has_secret_fealty_from_subject_of", has_secret_fealty_from_subject_of);
    b.list("agreement", list_agreement);
}

//! `simscript/handlers/diplomacy_federations.lua`: federations and the galactic community
//! (docs/script_diplomacy.md): members and associates, the progression (cohesion, experience, laws,
//! settings, succession, type), leaving and dissolving; the community's members, resolutions and
//! votes.
//!
//! The federation is the save's `federation = { <id> = { name federation_progression members
//! associates start_date leader ... } }` (CFederation::WriteMembers 0x258f930 [V]), its progression
//! `{ federation_type experience base_cohesion cohesion laws action_settings envoy levels perks
//! succession_type succession_term ... <settings> }` (CFederationProgression 0x25a16e0 [V]); a member
//! country's `federation`, an associate's `associated_federation`. The community is the top-level
//! `galactic_community = { leader members council proposed passed failed emissaries voting last ...
//! category_timers }` (CGalacticCommunity 0x25cf220 [V]), a resolution the `resolution` store's
//! `{ type country target supporters opponents voting pass_date }` (CResolution 0x1f06510 [V]).

use mlua::{Table, Value};

use super::base::{community, fed_of};
use super::common::*;
use super::relations::{new_truce, set_truce_between};
use crate::script::core::{err, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;
use crate::world::{lua_tonumber, lua_tostring, Block, Token};

/// `D.id_list(block)`: the references of a list block
fn id_list(sx: &Sx, obj: Option<Block>, key: &str) -> R<Vec<f64>> {
    let w = sx.world()?;
    Ok(list_nums(&w, fblock(&w, obj, key)).into_iter().filter(|&x| x != NO_ID).collect())
}

/// `D.ref(world.field(obj, key))`
fn fref(sx: &Sx, obj: Option<Block>, key: &str) -> R<Option<f64>> {
    let w = sx.world()?;
    Ok(dref(&w, fld(&w, obj, key)))
}

/// `D.federation(c)`
fn federation(sx: &Sx, c: f64) -> R<Option<f64>> {
    d_num(sx, "federation", c)
}

fn members(sx: &Sx, f: f64) -> R<Vec<f64>> {
    d_ids(sx, "members", f)
}

fn is_member_of(sx: &Sx, f: f64, c: f64) -> R<bool> {
    d_is(sx, "is_member_of", (f, c))
}

fn fed_obj(sx: &Sx, f: f64) -> R<Option<Block>> {
    object(sx, "federation", f)
}

/// the scope's federation when the scope is one: its id
fn federation_scope(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let (kind, id) = this_parts(sx, ctx)?;
    Ok(if &*kind == "federation" { id } else { None })
}

/// the federation's progression (made when `create`)
fn prog(sx: &Sx, f: f64, create: bool) -> R<Option<Block>> {
    let Some(fo) = fed_obj(sx, f)? else { return Ok(None) };
    let w = sx.world()?;
    if create {
        return Ok(Some(w.child(fo, "federation_progression")?));
    }
    Ok(fblock(&w, Some(fo), "federation_progression"))
}

/// alliance relations between a country and the other members (`alliance = yes` both ways), set
/// or cleared
fn ally(sx: &Sx, c: f64, f: f64, on: bool) -> R<()> {
    for m in members(sx, f)? {
        if m != c {
            for (a, b) in [(c, m), (m, c)] {
                if let Some(r) = relation(sx, a, b, on)? {
                    set_yes(&*sx.world()?, Some(r), "alliance", on)?;
                }
            }
        }
    }
    Ok(())
}

/// CFederation::AddMember [I: its body]: in `members`, the country's `federation`, the alliance
/// relations, its associate status dropped
fn add_member(sx: &Sx, f: f64, c: f64) -> R<bool> {
    let Some(fo) = fed_obj(sx, f)? else { return Ok(false) };
    if is_member_of(sx, f, c)? {
        return Ok(false);
    }
    let w = sx.world()?;
    list_add(&w, fo, "members", c)?;
    let cb = country(sx, c)?;
    set_num(&w, need(cb)?, "federation", f)?;
    remove_key(&w, cb, "associated_federation");
    list_remove(&w, Some(fo), "associates", c);
    ally(sx, c, f, true)?;
    Ok(true)
}

/// the leaders of country `c` taken out of the id list `obj.key`
fn remove_leaders_of(sx: &Sx, obj: Option<Block>, key: &str, c: f64) -> R<()> {
    let w = sx.world()?;
    let Some(list) = fblock(&w, obj, key) else { return Ok(()) };
    for l in id_list(sx, obj, key)? {
        let lo = object(sx, "leader", l)?;
        if lo.is_some() && fref(sx, lo, "country")? == Some(c) {
            w.remove_value(list, &lua_tostring(l));
        }
    }
    Ok(())
}

/// CFederation::RemoveMember (0x2590eb0, re_fed_gc_buttons.md): out of `members`, its `federation`
/// gone, its envoys out of `envoy`, the alliance relations cleared; a leaving leader passes the
/// lead to the first other member [I: the succession law's pick]
fn remove_member(sx: &Sx, f: f64, c: f64) -> R<bool> {
    let Some(fo) = fed_obj(sx, f)? else { return Ok(false) };
    if !is_member_of(sx, f, c)? {
        return Ok(false);
    }
    ally(sx, c, f, false)?;
    let w = sx.world()?;
    list_remove(&w, Some(fo), "members", c);
    remove_key(&w, country(sx, c)?, "federation");
    let p = prog(sx, f, false)?;
    remove_leaders_of(sx, p, "envoy", c)?;
    if fref(sx, Some(fo), "leader")? == Some(c) {
        if let Some(&first) = members(sx, f)?.first() {
            set_num(&w, fo, "leader", first)?;
        }
    }
    Ok(true)
}

/// CFederation::End: every member and associate out, the federation removed (the game at the
/// next day's tick, ToBeKilled; here at once [I])
fn end_federation(sx: &Sx, f: f64) -> R<()> {
    let Some(fo) = fed_obj(sx, f)? else { return Ok(()) };
    let w = sx.world()?;
    for m in id_list(sx, Some(fo), "members")? {
        ally(sx, m, f, false)?;
        remove_key(&w, country(sx, m)?, "federation");
    }
    for a in d_ids(sx, "associates", f)? {
        remove_key(&w, country(sx, a)?, "associated_federation");
    }
    w.remove("federation", f as u32)?;
    Ok(())
}

/// `systems.effects.add_opinion_modifier` of opinion_broke_federation, when there is one
const OPINION_CHUNK: &str = r#"
return function(m, c)
    pcall(require, "engine.script.creation")
    local ok, systems = pcall(require, "engine.systems")
    if ok and systems.effects.add_opinion_modifier then
        pcall(systems.effects.add_opinion_modifier, { kind = "country", id = m, who = c, modifier = "opinion_broke_federation" })
    end
end
"#;

/// CLeaveFederationAction::ExecuteAccept (0x2654c60): RemoveMember; with each remaining member a
/// truce (alliance) and, with the opinion penalty, opinion_broke_federation towards the leaver;
/// cohesion FEDERATION_LEAVE_COHESION_PENALTY; fewer than 2 members end it
fn leave(sx: &Sx, c: f64, penalty: bool) -> R<bool> {
    let Some(f) = federation(sx, c)? else { return Ok(false) };
    remove_member(sx, f, c)?;
    if let Some(p) = prog(sx, f, false)? {
        let was = fnum(&*sx.world()?, Some(p), "cohesion").unwrap_or(0.0);
        let coh = was + define(sx, "NGameplay", "FEDERATION_LEAVE_COHESION_PENALTY", -100.0)?;
        set_num(&*sx.world()?, p, "cohesion", fixed(Some(coh.max(-100.0))))?;
    }
    let rest = members(sx, f)?;
    for &m in &rest {
        let t = new_truce(sx, "alliance", None)?;
        set_truce_between(sx, c, m, t)?;
        if penalty {
            sx.lua_fn("diplomacy.broke_federation", OPINION_CHUNK)?.call::<()>((m, c))?;
        }
    }
    if rest.len() < 2 {
        end_federation(sx, f)?;
    }
    Ok(true)
}

/// a new federation led by `them` [I: the new federation's name and type: a default_federation
/// named NAME_<n> as the game's own new ones]
fn found(sx: &Sx, them: f64) -> R<f64> {
    let f = next_id(sx, "federation")?;
    let w = sx.world()?;
    let empty = Tree::new().build(&w)?;
    let fo = w.create("federation", f as u32, empty)?;
    append_tree(&w, fo, "name", &Tree::new().quoted("key", "NAME_Rebellion"))?;
    let p = Tree::new()
        .quoted("federation_type", "default_federation")
        .num("experience", 0.0)
        .num("base_cohesion", 0.0)
        .num("cohesion", 0.0)
        .num("levels", 1.0);
    append_tree(&w, fo, "federation_progression", &p)?;
    w.child(fo, "members")?;
    let date = date_text(sx, None)?;
    append(&w, fo, "start_date", Token::Text(&date), true)?;
    append(&w, fo, "leader", Token::Num(them), false)?;
    add_member(sx, f, them)?;
    Ok(f)
}

/// join_alliance = { who override_requirements } (CJoinAllianceEffect 0x37281a0): the scope's
/// country leaves its federation (CLeaveFederationAction), then joins the target's
/// (CInviteToFederationAction::ExecuteAccept); a target without one founds a new federation with
/// it, the target leading
fn join_alliance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(them) = param_country(sx, &e.value, "who", ctx)? else { return Ok(()) };
    if them == us {
        return Ok(());
    }
    sx.sync()?;
    let f = federation(sx, them)?;
    let mine = federation(sx, us)?;
    if mine.is_some() && mine != f {
        leave(sx, us, false)?;
    }
    let f = match f {
        Some(f) => f,
        None => found(sx, them)?,
    };
    if add_member(sx, f, us)? {
        script_write(sx)?;
    }
    Ok(())
}

/// leave_alliance = { override_requirements apply_opinion_penalty } (CLeaveAllianceEffect
/// 0x3728e40): CLeaveFederationAction when proposable (override: always)
fn leave_alliance(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    sx.sync()?;
    let penalty = e.value.text().is_none() && param_text(&e.value, "apply_opinion_penalty") == Some("yes");
    if leave(sx, us, penalty)? {
        script_write(sx)?;
    }
    Ok(())
}

/// remove_from_federation = yes (CRemoveFromFederationEffect 0x37f3ac0): CFederation::RemoveMember
/// only (no truce, no opinion); the federation ends with fewer than 2 members
fn remove_from_federation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if !is_yes(e) {
        return Ok(());
    }
    sx.sync()?;
    if let Some(f) = federation(sx, us)? {
        if remove_member(sx, f, us)? {
            if members(sx, f)?.len() < 2 {
                end_federation(sx, f)?;
            }
            script_write(sx)?;
        }
    }
    Ok(())
}

/// dissolve_federation = yes (CDissolveFederationEffect 0x37f9840): CFederation::SetToBeKilled
fn dissolve_federation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    if !is_yes(e) || fed_obj(sx, f)?.is_none() {
        return Ok(());
    }
    sx.sync()?;
    end_federation(sx, f)?;
    script_write(sx)
}

/// add_associate_member = { who override_requirements } (CAddAssociateMemberEffect 0x37f9030): not
/// a member or associate; CFederation::AddAssociate (override, else when the association offer
/// to the leader is proposable [I: always])
fn add_associate_member(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let fo = fed_obj(sx, f)?;
    let who = param_country(sx, &e.value, "who", ctx)?;
    let (Some(fo), Some(who)) = (fo, who) else { return Ok(()) };
    if is_member_of(sx, f, who)? {
        return Ok(());
    }
    sx.sync()?;
    let c = country(sx, who)?;
    if fref(sx, c, "associated_federation")? == Some(f) {
        return Ok(());
    }
    let w = sx.world()?;
    list_add(&w, fo, "associates", who)?;
    set_num(&w, need(c)?, "associated_federation", f)?;
    script_write(sx)
}

/// remove_associate_member = { who override_requirements } (CRemoveAssociateMemberEffect
/// 0x37f94c0): an error when it is not an associate; CFederation::RemoveAssociate
fn remove_associate_member(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(who) = param_country(sx, &e.value, "who", ctx)? else { return Ok(()) };
    let c = country(sx, who)?;
    if fref(sx, c, "associated_federation")? != Some(f) {
        return Ok(());
    }
    sx.sync()?;
    remove_key(&*sx.world()?, country(sx, who)?, "associated_federation");
    let fo = fed_obj(sx, f)?;
    list_remove(&*sx.world()?, fo, "associates", who);
    script_write(sx)
}

/// set_federation_leader = <country> (CSetFederationLeaderEffect 0x3768ef0): a federation or a
/// country in one; the target must be a member; CFederation::SetLeader
fn set_federation_leader(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let f = fed_of(sx, ctx)?;
    let c = target_country(sx, e, ctx)?;
    let (Some(f), Some(c)) = (f, c) else { return Ok(()) };
    if !is_member_of(sx, f, c)? {
        return Ok(());
    }
    sx.sync()?;
    let fo = fed_obj(sx, f)?;
    set_num(&*sx.world()?, need(fo)?, "leader", c)?;
    script_write(sx)
}

/// the scope's federation's progression, made when it has none
fn scope_progression(sx: &Sx, ctx: &Ctx) -> R<Option<Block>> {
    match federation_scope(sx, ctx)? {
        Some(f) => prog(sx, f, true),
        None => Ok(None),
    }
}

/// add_cohesion = <value> (CAddCohesionEffect 0x37f8e30 -> CFederationProgression::AddCohesion):
/// within +-FEDERATION_COHESION_RANGE [I]
fn add_cohesion(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(p) = scope_progression(sx, ctx)? else { return Ok(()) };
    let v = value(sx, e, ctx)?;
    sx.sync()?;
    let range = define(sx, "NGameplay", "FEDERATION_COHESION_RANGE", 100.0)?;
    let w = sx.world()?;
    let c = (fnum(&w, Some(p), "cohesion").unwrap_or(0.0) + v).min(range).max(-range);
    set_num(&w, p, "cohesion", fixed(Some(c)))?;
    script_write(sx)
}

/// the folder's files' @variables (stellar.script.source.definitions' third result), read once
const VARIABLE_CHUNK: &str = r#"
local file_vars
return function(file, name)
    if not file_vars then
        local defs = require("engine.defs")
        local ok, _, _, vars = pcall(require("stellar.script.source").definitions, defs.fs, "common/federation_types")
        file_vars = ok and vars or {}
    end
    local v = file_vars[file]
    return v and tonumber(v[name:sub(2)]) or nil
end
"#;

/// the type's levels' experience (common/federation_types `levels = { level_N = { experience } }`,
/// the file's @variables)
fn level_thresholds(sx: &Sx, ftype: &str) -> R<Vec<f64>> {
    let mut out = Vec::new();
    let Some(d) = def(sx, "common/federation_types", Some(ftype))? else { return Ok(out) };
    let Some(block) = def_block(sx, &d)? else { return Ok(out) };
    let Some(levels) = dblock(&block, "levels") else { return Ok(out) };
    for x in &levels.stmts {
        let v = x.value.block().and_then(|b| dtext(b, "experience"));
        let mut n = v.and_then(|t| lua_tonumber(t.as_bytes()));
        if let (None, Some(v)) = (n, v) {
            if v.starts_with('@') {
                n = sx.lua_fn("diplomacy.federation_variable", VARIABLE_CHUNK)?.call((d.get::<Value>("file")?, v))?;
            }
        }
        out.push(n.unwrap_or(f64::INFINITY));
    }
    Ok(out)
}

/// add_federation_experience = <value> (CAddFederationExperienceEffect 0x37f7c10 ->
/// CFederationProgression::SetExperience(experience + value)): at least 0; the level the
/// experience reaches (the type's thresholds) [I: the new levels' perks are not unlocked here]
fn add_federation_experience(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(p) = scope_progression(sx, ctx)? else { return Ok(()) };
    let v = value(sx, e, ctx)?;
    sx.sync()?;
    let w = sx.world()?;
    let x = (fnum(&w, Some(p), "experience").unwrap_or(0.0) + v).max(0.0);
    set_num(&w, p, "experience", fixed(Some(x)))?;
    let ftype = tostr(&w, fld(&w, Some(p), "federation_type")).unwrap_or_default().replace('"', "");
    let th = level_thresholds(sx, &ftype)?;
    if !th.is_empty() {
        let mut lv = 1;
        for (i, &t) in th[..th.len() - 1].iter().enumerate() {
            if x >= t {
                lv = i + 2;
            }
        }
        set_num(&w, p, "levels", lv as f64)?;
    }
    script_write(sx)
}

/// the bare texts of a definition's list
fn bare_texts(v: &Value) -> R<Vec<String>> {
    let mut out = Vec::new();
    if let Value::Table(t) = v {
        for x in t.clone().sequence_values::<Value>() {
            if let Value::Table(x) = x? {
                if let Value::String(s) = x.raw_get::<Value>("text")? {
                    out.push(s.to_string_lossy().to_string());
                }
            }
        }
    }
    Ok(out)
}

/// the bare texts of the list `key` of each definition of a folder, by name (sorted)
fn def_lists(sx: &Sx, folder: &str, key: &str) -> R<Vec<(String, Vec<String>)>> {
    let mut out = Vec::new();
    for name in def_names(sx, folder)? {
        if let Some(d) = def(sx, folder, Some(&name))? {
            let list: Value = def_value(sx, &d, key)?;
            out.push((name, bare_texts(&list)?));
        }
    }
    Ok(out)
}

/// the category of a law (common/federation_law_categories `laws`; the last one that lists it)
fn category_of(sx: &Sx, law: &str) -> R<Option<String>> {
    let lists = def_lists(sx, "common/federation_law_categories", "laws")?;
    Ok(lists.into_iter().rev().find(|(_, l)| l.iter().any(|x| x == law)).map(|(c, _)| c))
}

/// set_federation_law = <law> (CSetFederationLawEffect 0x37f7b30 -> CFederation::SetLaw): the law's
/// category (common/federation_law_categories `laws`) gets it in `laws`, its on_enact runs
/// (federation scope)
fn set_federation_law(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    let Some(law) = e.value.text() else { return Ok(()) };
    let cat = category_of(sx, law)?;
    let p = prog(sx, f, true)?;
    let (Some(cat), Some(p)) = (cat, p) else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    let laws = w.child(p, "laws")?;
    set_text(&w, laws, &cat, law)?;
    script_write(sx)?;
    if let Some(d) = def(sx, "common/federation_laws", Some(law))? {
        let on_enact = def_value(sx, &d, "on_enact")?;
        run(sx, Some(on_enact), Some(s(sx, "federation", f)?), Some(s(sx, "federation", f)?))?;
    }
    Ok(())
}

/// set_federation_settings = { <setting> = <value> ... } (CSetFederationSettingsEffect 0x37f8d10 ->
/// SetSetting): the progression's settings (`commercial_pact = yes` ...)
fn set_federation_settings(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    let Some(b) = e.value.block() else { return Ok(()) };
    let Some(p) = prog(sx, f, true)? else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    let mut n = 0;
    for x in &b.stmts {
        if let Some(t) = x.value.text() {
            set_text(&w, p, &x.key, t)?;
            n += 1;
        }
    }
    if n > 0 {
        script_write(sx)?;
    }
    Ok(())
}

fn set_setting(sx: &Sx, e: &Stmt, ctx: &Ctx, setting: &str) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    let Some(t) = e.value.text() else { return Ok(()) };
    let Some(p) = prog(sx, f, true)? else { return Ok(()) };
    sx.sync()?;
    set_text(&*sx.world()?, p, setting, if t == "yes" { "yes" } else { "no" })?;
    script_write(sx)
}

/// set_allow_subjects_to_join / set_equal_voting_power = yes/no (0x37f82e0, SetSetting)
fn set_allow_subjects_to_join(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_setting(sx, e, ctx, "allow_subjects_to_join")
}

fn set_equal_voting_power(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_setting(sx, e, ctx, "equal_voting_power")
}

fn set_succession(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str, allowed: &[&str]) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    let Some(t) = e.value.text().filter(|t| allowed.contains(t)) else { return Ok(()) };
    let Some(p) = prog(sx, f, true)? else { return Ok(()) };
    sx.sync()?;
    set_text(&*sx.world()?, p, key, t)?;
    script_write(sx)
}

/// set_federation_succession_term / _type = <value> (0x37f80b0 / 0x37f7f20): the progression's
/// succession_term (status_change, years_10 ... years_40) / succession_type (strongest,
/// diplomatic_weight, rotation, challenge, random)
fn set_federation_succession_term(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_succession(sx, e, ctx, "succession_term", &["status_change", "years_10", "years_20", "years_30", "years_40"])
}

fn set_federation_succession_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    set_succession(sx, e, ctx, "succession_type", &["strongest", "diplomatic_weight", "rotation", "challenge", "random"])
}

/// set_federation_type = <type> (CSetFederationTypeEffect 0x37f7d90 -> SetType)
fn set_federation_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    let Some(t) = e.value.text() else { return Ok(()) };
    if def(sx, "common/federation_types", Some(t))?.is_none() {
        return Ok(());
    }
    let Some(p) = prog(sx, f, true)? else { return Ok(()) };
    sx.sync()?;
    set_quoted(&*sx.world()?, p, "federation_type", t)?;
    script_write(sx)
}

/// set_diplomacy_action_setting = { action settings = { vote_type acceptance_type } }
/// (0x37f85a0 -> SetActionSetting): the progression's `action_settings = { "<action>" = { ... } }`
///
/// (An action with no entry yet is an error, as in the Lua: it assigns `as[#as + 1]` on a block
/// handle, which has no `__newindex`.)
fn set_diplomacy_action_setting(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(f) = federation_scope(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let action = param_text(&e.value, "action");
    let settings = param(&e.value, "settings");
    let p = prog(sx, f, true)?;
    let (Some(action), Some(settings), Some(p)) = (action, settings, p) else { return Ok(()) };
    sx.sync()?;
    let w = sx.world()?;
    let all = w.child(p, "action_settings")?;
    let Some(&last) = w.fields(all, action).last() else {
        return err("'struct pdx_handle' cannot be indexed with 'number'");
    };
    // (an entry whose value is a token is written only in the view the Lua got: nothing)
    if let (Some(b), Some(want)) = (w.value(last).and_then(|v| v.block()), settings.value.block()) {
        for x in &want.stmts {
            if let Some(t) = x.value.text() {
                set_text(&w, b, &x.key, t)?;
            }
        }
    }
    script_write(sx)
}

/// federation_cohesion_growth <op> x (CFederationCohesionGrowthTrigger 0x3c1c4d0 ->
/// CFederationProgression::CalcCohesionGrowth) [I: a modifier total the game recomputes:
/// FEDERATION_BASE_COHESION, + FEDERATION_ENVOY_BASE_EFFECT a federation envoy, - the members'
/// distinct ethics beyond the first]
fn cohesion_growth(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let Some(f) = fed_of(sx, ctx)? else { return Ok(None) };
    let Some(p) = prog(sx, f, false)? else { return Ok(None) };
    let mut g = define(sx, "NGameplay", "FEDERATION_BASE_COHESION", 5.0)?;
    let envoys = id_list(sx, Some(p), "envoy")?.len() as f64;
    g += envoys * define(sx, "NGameplay", "FEDERATION_ENVOY_BASE_EFFECT", 1.0)?;
    let mut ethics: Vec<String> = Vec::new();
    for m in members(sx, f)? {
        let c = country(sx, m)?;
        let w = sx.world()?;
        let Some(ethos) = fblock(&w, c, "ethos") else { continue };
        for i in w.fields(ethos, "ethic") {
            if let Some(t) = w.text(i) {
                if !ethics.iter().any(|x| *x == t) {
                    ethics.push(t.into_owned());
                }
            }
        }
    }
    Ok(Some(fixed(Some(g - (ethics.len() as f64 - 1.0).max(0.0)))))
}

/// is_alliance_fleet = yes/no (CIsAllianceFleet 0x3bf6d80 -> CFleet::IsFederationFleet 0x2931170
/// [V]): the fleet's first ship's owner type is the federation (CShip::GetOwnerType: its design's
/// `ship_owner_type = federation`, the ship's `ship_design_implementation = { design }`)
///
/// (A fleet whose first ship has no design implementation block is an error, as in the Lua.)
fn is_alliance_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let (kind, id) = this_parts(sx, ctx)?;
    let mut r = false;
    if &*kind == "fleet" {
        let fleet = match id {
            Some(id) => object(sx, "fleet", id)?,
            None => None,
        };
        let w = sx.world()?;
        let first = fblock(&w, fleet, "ships").and_then(|b| w.list(b).first().and_then(|t| lua_tonumber(t.as_bytes())));
        let ship = match first {
            Some(i) => object(sx, "ship", i)?,
            None => None,
        };
        let Some(design) = fblock(&w, ship, "ship_design_implementation") else {
            return err("attempt to index a boolean value");
        };
        let d = match fnum(&w, Some(design), "design") {
            Some(i) => object(sx, "ship_design", i)?,
            None => None,
        };
        r = d.is_some() && fstr(&w, d, "ship_owner_type").as_deref() == Some("federation");
    }
    Ok(r == yes(e))
}

fn country_link(sx: &Sx, cur: Option<&Scope>) -> R<Option<f64>> {
    match cur {
        Some(sc) => Ok(id_if(sx, Some(sc), "country")),
        None => err("attempt to index a nil value (a scope)"),
    }
}

/// alliance (a country to its federation)
fn link_alliance(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(c) = country_link(sx, cur)? else { return Ok(None) };
    match federation(sx, c)? {
        Some(f) => Ok(Some(s(sx, "federation", f)?)),
        None => Ok(None),
    }
}

/// associated_federation (a country to the federation it is associated to)
fn link_associated_federation(sx: &Sx, cur: Option<&Scope>, _: &Ctx) -> R<Option<Scope>> {
    let Some(c) = country_link(sx, cur)? else { return Ok(None) };
    let Some(f) = fref(sx, country(sx, c)?, "associated_federation")? else { return Ok(None) };
    match fed_obj(sx, f)? {
        Some(_) => Ok(Some(s(sx, "federation", f)?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------------------------
// the galactic community

fn res_obj(sx: &Sx, id: Option<f64>) -> R<Option<Block>> {
    match id {
        Some(id) => object(sx, "resolution", id),
        None => Ok(None),
    }
}

fn res_type(sx: &Sx, r: Block) -> R<String> {
    let w = sx.world()?;
    Ok(tostr(&w, w.field(r, "type")).unwrap_or_default().replace('"', ""))
}

/// the category of a resolution type (common/resolution_categories `resolution_types`)
fn res_category(sx: &Sx, t: &str) -> R<Option<String>> {
    let lists = def_lists(sx, "common/resolution_categories", "resolution_types")?;
    Ok(lists.into_iter().find(|(_, l)| l.iter().any(|x| x.replace('"', "") == t)).map(|(c, _)| c))
}

/// the community's `key` resolution (`voting`, `last`): its id and block
fn current(sx: &Sx, key: &str) -> R<(Option<f64>, Option<Block>)> {
    let g = community(sx)?;
    let id = fref(sx, g, key)?;
    Ok((id, res_obj(sx, id)?))
}

/// CGalacticCommunity::AddMember (0x25d9400, re_fed_gc_buttons.md): `members` appended,
/// on_galactic_community_formed for the first, on_add_community_member [the member's
/// communications with the others not modelled]
fn add_gc_member(sx: &Sx, c: f64) -> R<bool> {
    let Some(g) = community(sx)? else { return Ok(false) };
    if d_is(sx, "gc_is_member", c)? {
        return Ok(false);
    }
    let first = d_ids(sx, "gc_members", ())?.is_empty();
    list_add(&*sx.world()?, g, "members", c)?;
    if first {
        on_action(sx, "on_galactic_community_formed", Some(s(sx, "country", c)?), Some(s(sx, "country", c)?))?;
    }
    on_action(sx, "on_add_community_member", Some(s(sx, "country", c)?), Some(s(sx, "country", c)?))?;
    Ok(true)
}

/// add_to_galactic_community(_no_message) = yes (0x37fe420 / 0x37fe6a0): AddMember
fn add_to_galactic_community(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if !is_yes(e) {
        return Ok(());
    }
    sx.sync()?;
    if add_gc_member(sx, us)? {
        script_write(sx)?;
    }
    Ok(())
}

/// remove_from_galactic_community = yes (0x37fe920 -> CGalacticCommunity::RemoveMember 0x25d97b0):
/// out of `members` and the council, its emissaries out, on_remove_community_member
fn remove_from_galactic_community(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if !is_yes(e) {
        return Ok(());
    }
    sx.sync()?;
    let Some(g) = community(sx)? else { return Ok(()) };
    if !d_is(sx, "gc_is_member", us)? {
        return Ok(());
    }
    let w = sx.world()?;
    list_remove(&w, Some(g), "members", us);
    list_remove(&w, Some(g), "council", us);
    remove_leaders_of(sx, Some(g), "emissaries", us)?;
    script_write(sx)?;
    on_action(sx, "on_remove_community_member", Some(s(sx, "country", us)?), Some(s(sx, "country", us)?))
}

/// has_galactic_community_emissary = yes/no (0x3c22e90 -> HasAssignedEmissaryFrom): an emissary of
/// the country in `emissaries`
fn has_galactic_community_emissary(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let mut r = false;
    if let Some(us) = this_country(sx, ctx)? {
        let g = community(sx)?;
        for l in id_list(sx, g, "emissaries")? {
            let lo = object(sx, "leader", l)?;
            if lo.is_some() && fref(sx, lo, "country")? == Some(us) {
                r = true;
                break;
            }
        }
    }
    Ok(r == yes(e))
}

/// a new resolution (CGameState::CreateNewResolution): `{ type country target supporters }`
fn new_resolution(sx: &Sx, t: &str, us: Option<f64>, target: Option<f64>) -> R<(f64, Block)> {
    let id = next_id(sx, "resolution")?;
    let w = sx.world()?;
    let empty = Tree::new().build(&w)?;
    let r = w.create("resolution", id as u32, empty)?;
    set_quoted(&w, r, "type", t)?;
    append(&w, r, "country", Token::Num(us.unwrap_or(NO_ID)), false)?;
    if let Some(target) = target {
        append(&w, r, "target", Token::Num(target), false)?;
    }
    if let Some(us) = us {
        list_add(&w, r, "supporters", us)?;
    }
    Ok((id, r))
}

/// the first (oldest) proposed, voted on or failed resolution of the type (and target)
fn find_open(sx: &Sx, t: &str, target: Option<f64>) -> R<Option<(f64, Block)>> {
    let g = community(sx)?;
    let mut ids: Vec<f64> = fref(sx, g, "voting")?.into_iter().collect();
    for k in ["proposed", "failed"] {
        ids.extend(id_list(sx, g, k)?);
    }
    ids.sort_by(f64::total_cmp);
    for id in ids {
        if let Some(r) = res_obj(sx, Some(id))? {
            if res_type(sx, r)? == t && (target.is_none() || fref(sx, Some(r), "target")? == target) {
                return Ok(Some((id, r)));
            }
        }
    }
    Ok(None)
}

/// CGalacticCommunity::PassResolutionType: the open resolution of the type (else a new one of the
/// scope's country) passed: out of the queue, its pass_date, in `passed`, `last`; the category's
/// timer (`category_timers`, unless no_cooldown); its `effect` runs in its country's scope (the
/// game's save after pass_resolution: the proposer's flag and modifier only), a targeted one's in
/// the target's
fn pass(sx: &Sx, t: &str, us: Option<f64>, target: Option<f64>, no_cooldown: bool) -> R<bool> {
    let g = community(sx)?;
    let d: Option<Table> = def(sx, "common/resolutions", Some(t))?;
    let (Some(g), Some(d)) = (g, d) else { return Ok(false) };
    let (id, r) = match find_open(sx, t, target)? {
        Some(x) => x,
        None => new_resolution(sx, t, us, target)?,
    };
    let w = sx.world()?;
    for k in ["proposed", "failed"] {
        list_remove(&w, Some(g), k, id);
    }
    if fref(sx, Some(g), "voting")? == Some(id) {
        remove_key(&w, Some(g), "voting");
    }
    let date = date_text(sx, None)?;
    set_q(&w, r, "pass_date", Token::Text(&date), true)?;
    list_add(&w, g, "passed", id)?;
    set_num(&w, g, "last", id)?;
    if !no_cooldown {
        if let Some(cat) = res_category(sx, t)? {
            let timers = w.child(g, "category_timers")?;
            let date = date_text(sx, None)?;
            set_q(&w, timers, &cat, Token::Text(&date), true)?;
        }
    }
    // the effect: in the proposer's scope, or with a target in the target's with the proposer
    // as from (common/resolutions/99_README_RESOLUTIONS.txt)
    let owner = fref(sx, Some(r), "country")?.or(us);
    let target = fref(sx, Some(r), "target")?.or(target);
    let effect = def_value(sx, &d, "effect")?;
    match target {
        Some(t) => {
            let from = match owner {
                Some(o) => Some(s(sx, "country", o)?),
                None => None,
            };
            run(sx, Some(effect), Some(s(sx, "country", t)?), from)?;
        }
        None => {
            let this = sx.sc("country", &opt_num(owner))?;
            run(sx, Some(effect), Some(this), None)?;
        }
    }
    Ok(true)
}

fn pass_named(sx: &Sx, e: &Stmt, ctx: &Ctx, no_cooldown: bool) -> R<()> {
    let Some(t) = e.value.text() else { return Ok(()) };
    sx.sync()?;
    if pass(sx, t, this_country(sx, ctx)?, None, no_cooldown)? {
        script_write(sx)?;
    }
    Ok(())
}

/// pass_resolution / pass_resolution_no_cooldown = <type> (0x37ffb00 / 0x37ffc20)
fn pass_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    pass_named(sx, e, ctx, false)
}

fn pass_resolution_no_cooldown(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    pass_named(sx, e, ctx, true)
}

/// pass_targeted_resolution = { resolution target } (0x3801820: the target not validated)
fn pass_targeted_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    if e.value.text().is_some() {
        return Ok(());
    }
    let t = param_text(&e.value, "resolution");
    let target = param_country(sx, &e.value, "target", ctx)?;
    let (Some(t), Some(target)) = (t, target) else { return Ok(()) };
    sx.sync()?;
    if pass(sx, t, this_country(sx, ctx)?, Some(target), false)? {
        script_write(sx)?;
    }
    Ok(())
}

/// propose_resolution = { resolution target } (0x37ffe90 -> CGalacticCommunity::ProposeResolution):
/// a new resolution of the scope's country, in `proposed`, the country supporting it
fn propose_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let Some(t) = param_text(&e.value, "resolution") else { return Ok(()) };
    if def(sx, "common/resolutions", Some(t))?.is_none() || community(sx)?.is_none() {
        return Ok(());
    }
    let target = param_country(sx, &e.value, "target", ctx)?;
    sx.sync()?;
    let (id, _) = new_resolution(sx, t, Some(us), target)?;
    let g = community(sx)?;
    list_add(&*sx.world()?, need(g)?, "proposed", id)?;
    script_write(sx)
}

/// cancel_resolution = <type> (0x3800500 -> CGalacticCommunity::CancelResolution): the latest
/// resolution of the type, whatever its state, removed from the community's lists and the store
fn cancel_resolution(sx: &Sx, e: &Stmt, _: &Ctx) -> R<()> {
    let t = e.value.text();
    let g = community(sx)?;
    let (Some(t), Some(g)) = (t, g) else { return Ok(()) };
    sx.sync()?;
    let mut best: Option<f64> = None;
    for id in all(sx, "resolution")?.into_iter().map(f64::from) {
        if let Some(r) = res_obj(sx, Some(id))? {
            if res_type(sx, r)? == t && best.map_or(true, |b| id > b) {
                best = Some(id);
            }
        }
    }
    let Some(best) = best else { return Ok(()) };
    let w = sx.world()?;
    for k in ["proposed", "passed", "failed"] {
        list_remove(&w, Some(g), k, best);
    }
    for k in ["voting", "last"] {
        if fref(sx, Some(g), k)? == Some(best) {
            remove_key(&w, Some(g), k);
        }
    }
    w.remove(store("resolution"), best as u32)?;
    script_write(sx)
}

/// has_passed_resolution = { days / months / years } (CHasPassedResolutionTrigger 0x3c23110): a
/// passed resolution of the country's within that time
fn has_passed_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some(us) = this_country(sx, ctx)? else { return Ok(false) };
    if e.value.text().is_some() {
        return Ok(false);
    }
    let mut within = None;
    for (unit, mult) in [("days", 1.0), ("months", 30.0), ("years", 360.0)] {
        if let Some(x) = param(&e.value, unit) {
            within = Some(value(sx, x, ctx)? * mult);
        }
    }
    let Some(within) = within else { return Ok(false) };
    let g = community(sx)?;
    for id in id_list(sx, g, "passed")? {
        let Some(r) = res_obj(sx, Some(id))? else { continue };
        let date = {
            let v = sx.world()?.field(r, "pass_date");
            lval(sx, v)?
        };
        let d = d_num(sx, "date_days", date)?;
        if fref(sx, Some(r), "country")? == Some(us) {
            if let Some(d) = d {
                if today(sx)? - d <= within {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// is_proposing_resolution = <type / any> (CIsProposingResolution 0x3c20f00): a proposed
/// resolution of the country's (of the type)
fn is_proposing_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let us = this_country(sx, ctx)?;
    let (Some(us), Some(want)) = (us, e.value.text()) else { return Ok(false) };
    let g = community(sx)?;
    for id in id_list(sx, g, "proposed")? {
        if let Some(r) = res_obj(sx, Some(id))? {
            if fref(sx, Some(r), "country")? == Some(us) && (want == "any" || res_type(sx, r)? == want) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// is_voting_on_resolution = <type / any> (0x3c20cb0): the community's `voting` resolution
fn is_voting_on_resolution(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let (_, r) = current(sx, "voting")?;
    let (Some(r), Some(want)) = (r, e.value.text()) else { return Ok(false) };
    Ok(want == "any" || res_type(sx, r)? == want)
}

/// last_resolution_changed = <type> (0x3c210d0): the community's `last` resolution
fn last_resolution_changed(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let (_, Some(r)) = current(sx, "last")? else { return Ok(false) };
    Ok(Some(res_type(sx, r)?.as_str()) == e.value.text())
}

/// last_resolution_category_changed = <category> (0x3c21210)
fn last_resolution_category_changed(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let (_, Some(r)) = current(sx, "last")? else { return Ok(false) };
    let t = res_type(sx, r)?;
    Ok(res_category(sx, &t)?.as_deref() == e.value.text())
}

/// position_on_current_resolution / position_on_last_resolution = support/oppose/abstain: the
/// country among the `voting` / `last` resolution's supporters, opponents, else abstaining
fn position(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let us = this_country(sx, ctx)?;
    let (_, r) = current(sx, key)?;
    let (Some(us), Some(r)) = (us, r) else { return Ok(false) };
    let w = sx.world()?;
    let p = if list_has(&w, fblock(&w, Some(r), "supporters"), us) {
        "support"
    } else if list_has(&w, fblock(&w, Some(r), "opponents"), us) {
        "oppose"
    } else {
        "abstain"
    };
    Ok(Some(p) == e.value.text())
}

fn position_on_current_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    position(sx, e, ctx, "voting")
}

fn position_on_last_resolution(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    position(sx, e, ctx, "last")
}

const FAVORS_CHUNK: &str = r#"
local eval = ...
return function(us, last)
    local st = eval.state.favors_on_resolution or {}
    return st[us .. ":" .. last] or 0
end
"#;

/// used_favors_on_last_resolution <op> n (CUsedFavorsOnLastResolutionTrigger 0x3c235f0 ->
/// CCountry::GetNumFavorsUsedForResolution(last)) [I: not in the saves read: kept in the script
/// state by resolution, 0 without]
fn used_favors_on_last_resolution(sx: &Sx, ctx: &Ctx) -> R<Option<f64>> {
    let us = this_country(sx, ctx)?;
    let g = community(sx)?;
    let last = fref(sx, g, "last")?;
    match (us, last) {
        (Some(us), Some(last)) => sx.lua_fn("diplomacy.favors_on_resolution", FAVORS_CHUNK)?.call((us, last)),
        _ => Ok(Some(0.0)),
    }
}

pub fn register(b: &mut Builder) {
    b.effect("join_alliance", join_alliance);
    b.effect("leave_alliance", leave_alliance);
    b.effect("remove_from_federation", remove_from_federation);
    b.effect("dissolve_federation", dissolve_federation);
    b.effect("add_associate_member", add_associate_member);
    b.effect("remove_associate_member", remove_associate_member);
    b.effect("set_federation_leader", set_federation_leader);
    b.effect("add_cohesion", add_cohesion);
    b.effect("add_federation_experience", add_federation_experience);
    b.effect("set_federation_law", set_federation_law);
    b.effect("set_federation_settings", set_federation_settings);
    b.effect("set_allow_subjects_to_join", set_allow_subjects_to_join);
    b.effect("set_equal_voting_power", set_equal_voting_power);
    b.effect("set_federation_succession_term", set_federation_succession_term);
    b.effect("set_federation_succession_type", set_federation_succession_type);
    b.effect("set_federation_type", set_federation_type);
    b.effect("set_diplomacy_action_setting", set_diplomacy_action_setting);
    num_trigger!(b, "federation_cohesion_growth", cohesion_growth);
    b.trigger("is_alliance_fleet", is_alliance_fleet);
    b.link("alliance", link_alliance);
    b.link("associated_federation", link_associated_federation);

    b.effect("add_to_galactic_community", add_to_galactic_community);
    b.effect("add_to_galactic_community_no_message", add_to_galactic_community);
    b.effect("remove_from_galactic_community", remove_from_galactic_community);
    b.trigger("has_galactic_community_emissary", has_galactic_community_emissary);
    b.effect("pass_resolution", pass_resolution);
    b.effect("pass_resolution_no_cooldown", pass_resolution_no_cooldown);
    b.effect("pass_targeted_resolution", pass_targeted_resolution);
    b.effect("propose_resolution", propose_resolution);
    b.effect("cancel_resolution", cancel_resolution);
    b.trigger("has_passed_resolution", has_passed_resolution);
    b.trigger("is_proposing_resolution", is_proposing_resolution);
    b.trigger("is_voting_on_resolution", is_voting_on_resolution);
    b.trigger("last_resolution_changed", last_resolution_changed);
    b.trigger("last_resolution_category_changed", last_resolution_category_changed);
    b.trigger("position_on_current_resolution", position_on_current_resolution);
    b.trigger("position_on_last_resolution", position_on_last_resolution);
    num_trigger!(b, "used_favors_on_last_resolution", used_favors_on_last_resolution);
}

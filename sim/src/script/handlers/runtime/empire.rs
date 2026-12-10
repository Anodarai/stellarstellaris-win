//! Vanilla's keywords on countries, pop factions, leaders and species rights.

use std::collections::HashMap;

use mlua::Value;

use super::base::*;
use super::countries::country_text;
use crate::script::core::{Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

/// has_tech_option = <technology> (CHasTechnologyOptionTrigger 0x1954d90): among the research
/// options of the technology's area (`tech_status = { alternatives = { <area> = { } } }`)
fn has_tech_option(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    let area = r.v("tech_area", v)?;
    if !truthy(&area) {
        return Ok(false);
    }
    Ok(has_str(&r.l("tech_alternatives", (t.id(sx)?, area))?, v))
}

struct Research<'a> {
    sx: &'a Sx,
    defs: Defs,
    cctx: Value,
    memo: HashMap<String, bool>,
}

impl Research<'_> {
    fn can(&mut self, tech: &str, depth: u32) -> R<bool> {
        if let Some(&c) = self.memo.get(tech) {
            return Ok(c);
        }
        let d = self.defs.get("common/technology", tech)?;
        if !truthy(&d) || depth > 64 {
            self.memo.insert(tech.to_string(), false);
            return Ok(false);
        }
        self.memo.insert(tech.to_string(), true);
        let block = index(&d, "block")?;
        let mut ok = true;
        for pre in bare(&self.defs.field(&block, "prerequisites")?)? {
            if !self.can(&pre, depth + 1)? {
                ok = false;
                break;
            }
        }
        if ok {
            let pot = self.defs.field(&block, "potential")?;
            if is_table(&pot) && !def_trigger(self.sx, &pot, self.cctx.clone())? {
                ok = false;
            }
        }
        self.memo.insert(tech.to_string(), ok);
        Ok(ok)
    }
}

/// can_research_technology = <technology> (CCountry::CanResearchTechnology 0x72ebb0): every
/// prerequisite can be researched in turn, and the technology's `potential` holds for the country
/// (no potential: holds); researched or not does not matter
fn can_research_technology(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    let cctx = new_ctx(sx, &t.sc, "can_research_technology")?;
    Research { sx, defs: defs(&r)?, cctx, memo: HashMap::new() }.can(v, 0)
}

/// has_notification_modifier = <modifier> (0x19abb30): in `notification_modifiers`
fn has_notification_modifier(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    Ok(has_str(&r.l("country_list", (t.id(sx)?, "notification_modifiers"))?, v))
}

fn country_field(sx: &Sx, t: &This, r: &Rt, key: &str) -> R<Value> {
    r.v("country_field", (t.id(sx)?, key))
}

fn country_num(sx: &Sx, t: &This, r: &Rt, key: &str) -> R<Option<f64>> {
    Ok(Some(tonumber(&country_field(sx, t, r, key)?).unwrap_or(0.0)))
}

/// has_valid_ai_personality = yes/no (0x1957600): `personality` names a personality
fn has_valid_ai_personality(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let p = country_field(sx, t, r, "personality")?;
    Ok(matches!(p, Value::String(_)) && !defs(r)?.get("common/personalities", p)?.is_nil())
}

/// is_preferred_weapons = <weapon type> (CIsFavoriteWeaponTrigger 0x199f4c0): the country's
/// ai_weapon_preference_override, else its personality's weapon_preferences
fn preferred_weapons(sx: &Sx, t: &This, r: &Rt) -> R<Value> {
    let o = country_field(sx, t, r, "ai_weapon_preference_override")?;
    if matches!(&o, Value::String(s) if !s.as_bytes().is_empty()) {
        return Ok(o);
    }
    let p = country_field(sx, t, r, "personality")?;
    if matches!(p, Value::String(_)) {
        let defs = defs(r)?;
        let d = defs.get("common/personalities", p)?;
        if truthy(&d) {
            let w = defs.field(&index(&d, "block")?, "weapon_preferences")?;
            if truthy(&w) {
                return Ok(w);
            }
        }
    }
    lstr(sx, "")
}

/// galaxy_percentage <op> x (CGalaxyPercentageTrigger 0x19962c0): the systems it owns over all
fn galaxy_percentage(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    let all = r.l("all", "system")?;
    if all.is_empty() {
        return Ok(Some(-1.0));
    }
    let id = t.id(sx)?;
    let mut n = 0.0;
    for sid in &all {
        if same(&r.v("system_owner", sid.clone())?, &id) {
            n += 1.0;
        }
    }
    Ok(Some(n / all.len() as f64))
}

/// current_awareness_level <op> <level> (CAwarenessStageTrigger 0x1974790, a primitive country):
/// the stage of its awareness: < 1 none, < 30 low, < 60 medium, < 100 high, else full
fn current_awareness_level(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") {
        return Ok(false);
    }
    sx.sync()?;
    if !is_str(&r.v("country_type_flag", (t.id(sx)?, "faction", "primitive"))?, "yes") {
        return Ok(false);
    }
    let a = tonumber(&country_field(sx, &t, &r, "awareness")?).unwrap_or(0.0);
    let stage = if a < 1.0 {
        1.0
    } else if a < 30.0 {
        2.0
    } else if a < 60.0 {
        3.0
    } else if a < 100.0 {
        4.0
    } else {
        5.0
    };
    let level = e.value.text().and_then(|v| ["none", "low", "medium", "high", "full"].iter().position(|l| *l == v));
    let want = match level {
        Some(i) => (i + 1) as f64,
        None => value(sx, e, ctx)?,
    };
    Ok(e.op.compare(stage, want))
}

/// num_tradition_categories <op> n (0x197eb30): `tradition_categories`
fn num_tradition_categories(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    Ok(Some(r.l("country_list", (t.id(sx)?, "tradition_categories"))?.len() as f64))
}

/// category_last_picked_tradition = <category> (0x1a23160): the category of
/// `last_picked_tradition`
fn category_last_picked_tradition(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    let last = country_field(sx, &t, &r, "last_picked_tradition")?;
    Ok(matches!(last, Value::String(_)) && is_str(&r.v("tradition_category", last)?, v))
}

/// has_failed_special_project_in_log = <project> (CHasSpecialProjectStatusTrigger<Failed>
/// 0x19e5460): a special project of the key aborted, failed or timed out
fn has_failed_special_project_in_log(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    for b in r.l("country_events", (t.id(sx)?, "special_project"))? {
        if is_str(&field(sx, &b, "special_project")?, v) && matches!(tostr(&field(sx, &b, "status")?).as_str(), "aborted" | "failed" | "timed_out") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// has_completed_event_chain_counter = { event_chain = x counter = y } (0x1979780): an active
/// chain of the key whose tracker count of the counter reached the counter's max (`counter = { n
/// ... }` in counter order of common/event_chains [I])
fn has_completed_event_chain_counter(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") || e.value.text().is_some() {
        return Ok(false);
    }
    let (Some(chain), Some(counter)) = (param_text(e, "event_chain"), param_text(e, "counter")) else { return Ok(false) };
    sx.sync()?;
    let defs = defs(&r)?;
    let d = defs.get("common/event_chains", chain)?;
    let cdefs = if truthy(&d) { defs.field(&index(&d, "block")?, "counter")? } else { Value::Nil };
    let mut found: Option<(usize, Option<f64>)> = None;
    let mut i = 0;
    for (key, v) in statements(&cdefs)? {
        if index(&v, "text")?.is_nil() {
            i += 1;
            if key == counter {
                found = Some((i, tonumber(&defs.field(&v, "max")?)));
            }
        }
    }
    let Some((idx, Some(max))) = found else { return Ok(false) };
    for b in r.l("country_events", (t.id(sx)?, "event_chain"))? {
        if is_str(&field(sx, &b, "event_chain")?, chain) {
            let counts = world_list(sx, field(sx, &b, "counter")?)?;
            return Ok(counts.get(idx - 1).and_then(tonumber).unwrap_or(0.0) >= max);
        }
    }
    Ok(false)
}

/// has_active_event = { <event ids> } or <event> (CHasActiveEventTrigger 0x19b2260 ->
/// CGameState::HasOpenPlayerEvent): an open player event of one of the ids for the country
/// (`player_event = { event country }`; AI countries have none)
fn has_active_event(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let t = this(sx, ctx)?;
    let Some(r) = rt(sx)? else { return Ok(false) };
    if !t.is("country") {
        return Ok(false);
    }
    let ids: Vec<String> = match (e.value.text(), e.value.block()) {
        (Some(v), _) => vec![v.to_string()],
        // (bare values: the lowered block leaves them out, so its table is read)
        (None, Some(b)) => bare(&Value::Table(sx.lh(&b.lua)?))?,
        _ => Vec::new(),
    };
    sx.sync()?;
    let id = t.id(sx)?;
    for pe in r.l("player_events", ())? {
        if ids.contains(&tostr(&field(sx, &pe, "event")?)) && tonumber(&field(sx, &pe, "country")?) == tonumber(&id) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// has_election_type = democratic / oligarchic / none (CHasElectionTypeTrigger 0x195bb10): the
/// election type of the authority's advanced_authority_swap that applies to the country (the first
/// whose trigger holds and that sets one), else the authority's
fn has_election_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    let gov = country_field(sx, &t, &r, "government")?;
    if !is_table(&gov) {
        return Ok(false);
    }
    let auth = field(sx, &gov, "authority")?;
    if !truthy(&auth) {
        return Ok(false);
    }
    let defs = defs(&r)?;
    let d = defs.get("common/governments/authorities", auth)?;
    if !truthy(&d) {
        return Ok(false);
    }
    let block = index(&d, "block")?;
    let mut kind = Value::Nil;
    let cctx = new_ctx(sx, &t.sc, "has_election_type")?;
    for (key, v) in statements(&block)? {
        if key == "advanced_authority_swap" && index(&v, "text")?.is_nil() {
            let et = defs.field(&v, "election_type")?;
            let trig = defs.field(&v, "trigger")?;
            if truthy(&et) && (!is_table(&trig) || def_trigger(sx, &trig, cctx.clone())?) {
                kind = et;
                break;
            }
        }
    }
    if !truthy(&kind) {
        kind = defs.field(&block, "election_type")?;
    }
    Ok(if truthy(&kind) { is_str(&kind, v) } else { v == "none" })
}

/// has_faction = <type> (CHasFactionTrigger 0x198b530): a pop faction of the country of the type
fn has_faction(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let Some((t, r, v)) = country_text(sx, e, ctx)? else { return Ok(false) };
    sx.sync()?;
    for f in r.l("pop_factions", t.id(sx)?)? {
        if is_str(&r.v("pop_faction_field", (f, "type"))?, v) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// the Shroud: is_in_domain, has_patron_relation need the Shroud DLC (bit 30 of _DLCMask), not in
/// the game's install or the saves: false, as the game evaluates them without it
fn shroud(sx: &Sx, e: &Stmt, ctx: &Ctx, name: &str) -> R<bool> {
    if !sx.kind_is(&sx.this_some(ctx)?, "country") {
        return Ok(false);
    }
    let enabled = match sx.e_fn("has_dlc")? {
        Some(f) => truthy(&f.call::<Value>("The Shroud")?),
        None => false,
    };
    if !enabled {
        return Ok(false);
    }
    sx.miss("trigger", &format!("{name} (with the Shroud)"), ctx, Some(&e.lua))?;
    Ok(false)
}

fn faction_field(sx: &Sx, t: &This, r: &Rt, key: &str) -> R<Value> {
    r.v("pop_faction_field", (t.id(sx)?, key))
}

fn leader_field(sx: &Sx, t: &This, r: &Rt, key: &str) -> R<Value> {
    r.v("leader_field", (t.id(sx)?, key))
}

/// `r.ref(r.leader_field(sc.id, key))`
fn leader_ref(sx: &Sx, t: &This, r: &Rt, key: &str) -> R<Value> {
    r.v("ref", leader_field(sx, t, r, key)?)
}

/// support <op> x (CSupportTrigger 0x198b8c0): a faction's `support_percent`; a leader's: the
/// factions of its country whose type's ethic is the leader's
fn support(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    if t.is("pop_faction") {
        return Ok(Some(tonumber(&faction_field(sx, t, r, "support_percent")?).unwrap_or(0.0)));
    }
    let ethic = leader_field(sx, t, r, "ethic")?;
    let c = leader_ref(sx, t, r, "country")?;
    if !truthy(&ethic) || !truthy(&c) {
        return Ok(Some(0.0));
    }
    let mut sum = 0.0;
    for f in r.l("pop_factions", c)? {
        let ty = r.v("pop_faction_field", (f.clone(), "type"))?;
        if !truthy(&ty) {
            continue;
        }
        let defs = defs(r)?;
        let d = defs.get("common/pop_faction_types", ty)?;
        if truthy(&d) && same(&defs.field(&index(&d, "block")?, "ethic")?, &ethic) {
            sum += tonumber(&r.v("pop_faction_field", (f, "support_percent"))?).unwrap_or(0.0);
        }
    }
    Ok(Some(sum))
}

/// is_heir = yes/no (CIsHeirTrigger 0x19bea00): its country's `government = { heir }`
fn is_heir(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let c = leader_ref(sx, t, r, "country")?;
    if !truthy(&c) {
        return Ok(false);
    }
    let gov = r.v("country_field", (c, "government"))?;
    Ok(is_table(&gov) && tonumber(&field(sx, &gov, "heir")?) == tonumber(&t.id(sx)?))
}

/// is_immortal = yes/no (CLeader::IsImmortal 0x895700): the Immortal leader flag (2), a trait of
/// the leader or its species with immortal_leaders = yes [I: the species part], or the game rule
/// are_all_leaders_forced_immortal for its country
fn is_immortal(sx: &Sx, t: &This, r: &Rt) -> R<bool> {
    let f = tonumber(&leader_field(sx, t, r, "leader_flags")?).unwrap_or(0.0);
    if (f / 2.0).floor().rem_euclid(2.0) == 1.0 {
        return Ok(true);
    }
    let immortal = |traits: Vec<Value>| -> R<bool> {
        for tr in traits {
            if is_str(&r.v("trait_field", (tr, "immortal_leaders"))?, "yes") {
                return Ok(true);
            }
        }
        Ok(false)
    };
    if immortal(r.l("leader_traits", t.id(sx)?)?)? {
        return Ok(true);
    }
    let sp = leader_ref(sx, t, r, "species")?;
    if truthy(&sp) && immortal(r.l("species_traits", sp)?)? {
        return Ok(true);
    }
    let rule = defs(r)?.get("common/game_rules", "are_all_leaders_forced_immortal")?;
    let c = leader_ref(sx, t, r, "country")?;
    if truthy(&rule) && truthy(&c) {
        let sc = scope(sx, "country", &c)?;
        let file = index(&rule, "file")?;
        let cctx: Value = m_fn(sx, "new_ctx")?.call((sx.scope_value(&Some(sc)), Value::Nil, Value::Nil, file))?;
        return def_trigger(sx, &index(&rule, "block")?, cctx);
    }
    Ok(false)
}

/// num_traits <op> n (CNumTraitsTrigger 0x1987760): a leader's traits; a country's founder
/// species', a pop group's species', a species' own
fn num_traits(sx: &Sx, t: &This, r: &Rt) -> R<Option<f64>> {
    if t.is("leader") {
        return Ok(Some(r.l("leader_traits", t.id(sx)?)?.len() as f64));
    }
    let sid = match sx.e_fn("species_of")? {
        Some(f) => {
            let (k, id) = sx.kind_id(&t.sc)?;
            f.call::<Value>((k, id))?
        }
        None => Value::Nil,
    };
    Ok(Some(if truthy(&sid) { r.l("species_traits", sid)?.len() as f64 } else { 0.0 }))
}

/// `LINKS.owner(sc, ctx)`
pub fn owner_link(sx: &Sx, sc: &Scope, ctx: &Ctx) -> R<Option<Scope>> {
    match sx.links.raw_get::<Value>("owner")? {
        Value::Function(f) => {
            let o: Value = f.call((sx.scope_value(&Some(sc.clone())), sx.twin(ctx)?))?;
            sx.scope_of(&o)
        }
        _ => Ok(None),
    }
}

/// species rights: has_purge_type, has_living_standard, has_military_service_type = { type = x
/// country = <who> } (CHasSpeciesRightsTrigger<...> 0x1a2b080 / 0x1a29460 / 0x1a2be90): the
/// country's (by default the scope's owner) rights for the scope's species
fn species_right(sx: &Sx, e: &Stmt, ctx: &Ctx, key: &str) -> R<bool> {
    let t = this(sx, ctx)?;
    let right = sx.e_fn("species_right")?;
    let Some(right) = right else { return Ok(false) };
    if t.none() || e.value.text().is_some() || !t.among(&["pop_group", "leader", "species"]) {
        return Ok(false);
    }
    let want = param_text(e, "type");
    let who = match param(e, "country").and_then(|c| c.value.text().map(|v| (c, v))) {
        Some((c, v)) => {
            let (found, s2) = sx.eval_resolve(v, ctx, c)?;
            if found {
                s2
            } else {
                None
            }
        }
        None => owner_link(sx, &t.sc, ctx)?,
    };
    let (Some(want), Some(who)) = (want, who) else { return Ok(false) };
    let who = of(sx, &who);
    if !who.is("country") {
        return Ok(false);
    }
    sx.sync()?;
    let (k, id) = sx.kind_id(&t.sc)?;
    let sid = super::base::e(sx, "species_of", (k, id))?;
    Ok(!sid.is_nil() && is_str(&right.call::<Value>((who.id(sx)?, sid, key))?, want))
}

/// list pop_faction (CPopFactionListBuilder 0x1814fb0): a country's factions
fn pop_faction_list(sx: &Sx, sc: Option<&Scope>, _: &Ctx) -> R<Vec<Scope>> {
    let Some(r) = rt(sx)? else { return Ok(Vec::new()) };
    let Some(sc) = sc else { return crate::script::core::err("attempt to index local 'sc' (a nil value)") };
    let t = of(sx, sc);
    if !t.is("country") {
        return Ok(Vec::new());
    }
    sx.sync()?;
    super::links::scopes(sx, "pop_faction", &r.l("pop_factions", t.id(sx)?)?)
}

pub fn register(b: &mut Builder) {
    b.trigger("has_tech_option", has_tech_option);
    b.trigger("can_research_technology", can_research_technology);
    // has_pre_ftl_age = <age> (CHasPreFtlAge 0x195e4d0): `preftl_age`
    equals_field!(b, "has_pre_ftl_age", &["country"], |sx, t, r| country_field(sx, t, r, "preftl_age"));
    b.trigger("has_notification_modifier", has_notification_modifier);
    yes_no!(b, "has_valid_ai_personality", &["country"], has_valid_ai_personality);
    // is_preferred_patron = <patron> (CIsPreferredPatronTrigger 0x1a25530): `is_preferred_patron`
    // [I: the field's form]
    equals_field!(b, "is_preferred_patron", &["country"], |sx, t, r| country_field(sx, t, r, "is_preferred_patron"));
    equals_field!(b, "is_preferred_weapons", &["country"], preferred_weapons);
    numeric!(b, "galaxy_percentage", &["country"], galaxy_percentage);
    b.trigger("current_awareness_level", current_awareness_level);
    // num_cosmic_storms_encountered <op> n (CNumCosmicStormsEncountered 0x19ba810)
    numeric!(b, "num_cosmic_storms_encountered", &["country"], |sx, t, r| country_num(sx, t, r, "num_cosmic_storms_encountered"));
    numeric!(b, "num_tradition_categories", &["country"], num_tradition_categories);
    // empire_size <op> n (CEmpireSizeTrigger 0x1985850): the cached `empire_size`
    numeric!(b, "empire_size", &["country"], |sx, t, r| country_num(sx, t, r, "empire_size"));
    b.trigger("category_last_picked_tradition", category_last_picked_tradition);
    b.trigger("has_failed_special_project_in_log", has_failed_special_project_in_log);
    b.trigger("has_completed_event_chain_counter", has_completed_event_chain_counter);
    b.trigger("has_active_event", has_active_event);
    b.trigger("has_election_type", has_election_type);
    b.trigger("has_faction", has_faction);
    b.trigger("is_in_domain", |sx, e, ctx| shroud(sx, e, ctx, "is_in_domain"));
    b.trigger("has_patron_relation", |sx, e, ctx| shroud(sx, e, ctx, "has_patron_relation"));
    // pop factions
    equals_field!(b, "is_pop_faction_type", &["pop_faction"], |sx, t, r| faction_field(sx, t, r, "type"));
    yes_no!(b, "is_faction_extorted", &["pop_faction"], |sx, t, r| Ok(is_str(&faction_field(sx, t, r, "extorted")?, "yes")));
    numeric!(b, "support", &["pop_faction", "leader"], support);
    b.list("pop_faction", pop_faction_list);
    // leaders
    yes_no!(b, "is_heir", &["leader"], is_heir);
    yes_no!(b, "is_immortal", &["leader"], is_immortal);
    numeric!(b, "num_traits", &["country", "pop_group", "leader", "species"], num_traits);
    b.trigger("has_purge_type", |sx, e, ctx| species_right(sx, e, ctx, "purge"));
    b.trigger("has_living_standard", |sx, e, ctx| species_right(sx, e, ctx, "living_standard"));
    b.trigger("has_military_service_type", |sx, e, ctx| species_right(sx, e, ctx, "military_service"));
}

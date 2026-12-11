//! The effects of the area (`events_effects.lua`, docs/script_events.md): situations, relics, event
//! chain counters, archaeological sites' stages, astral rifts, cosmic storms, missions.
//!
//! [V] read in the Linux 4.5.2 binary, [I] inferred (the docs, the save's fields).

use mlua::{Function, Table, Value};

use super::{etext, is_text, param, param_text, unq, unq_eq, Ex, NO_ID};
use crate::engine::script::lw::V;
use crate::script::core::{err, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

pub fn register(b: &mut Builder) {
    b.effect("add_situation_progress", add_situation_progress);
    b.effect("set_situation_progress", set_situation_progress);
    b.effect("set_situation_approach", set_situation_approach);
    b.effect("set_situation_locked", set_situation_locked);
    b.effect("change_situation_target", change_situation_target);
    b.effect("start_situation", start_situation);
    b.effect("abort_situation", abort_situation);
    b.effect("add_relic", add_relic);
    b.effect("remove_relic", remove_relic);
    b.effect("steal_relic", steal_relic);
    b.effect("reset_event_chain_counter", reset_event_chain_counter);
    b.effect("set_current_stage", set_current_stage);
    b.effect("reset_current_stage", reset_current_stage);
    b.effect("expire_site_event", expire_site_event);
    b.effect("add_expedition_log_entry", add_expedition_log_entry);
    b.effect("add_stage_clues", add_stage_clues);
    b.effect("destroy_archaeological_site", destroy_archaeological_site);
    b.effect("destroy_astral_rift", destroy_astral_rift);
    b.effect("destroy_cosmic_storm", destroy_cosmic_storm);
    b.effect("lock_storm_in_place", lock_storm_in_place);
    b.effect("set_cosmic_storm", set_cosmic_storm);
    b.effect("unset_cosmic_storm", unset_cosmic_storm);
    b.effect("set_mission", set_mission);
    b.effect("add_mission_progress", add_mission_progress);
    b.effect("set_event_locked", set_event_locked);
    b.effect("start_astral_action_cooldown", start_astral_action_cooldown);
}

impl<'a> Ex<'a> {
    /// `target_or_this(e, ctx)`: the scope `= <event target>` names, else this
    pub(super) fn target_or_this(&self, e: &Stmt, ctx: &Ctx) -> R<Option<Scope>> {
        if let Some(t) = e.value.text() {
            return self.target(Some(t), ctx, e);
        }
        self.this(ctx)
    }

    /// `situations.progress_changed(id, true)`
    fn progress_changed(&self, sc: &Scope) -> R<()> {
        let f: Function = self.module("engine.situations")?.get("progress_changed")?;
        f.call((self.sx.id_of(sc)?, true))
    }

    /// `target_block(sc)`: a situation's `target = { type id opener_id }` (CSituation::SetTarget)
    fn target_block(&self, sc: Option<&Scope>) -> R<V> {
        let b = self.new_block()?;
        let some = sc.filter(|s| !s.is_none());
        let ty = match some {
            Some(s) => {
                let k = self.kind(s);
                if &*k == "system" {
                    "galactic_object".to_string()
                } else {
                    k.to_string()
                }
            }
            None => "none".to_string(),
        };
        self.append_str(&b, "type", &ty)?;
        let id = match some {
            Some(s) => {
                let v = self.id_v(s)?;
                if v.truthy() {
                    v
                } else {
                    V::Num(0.0)
                }
            }
            None => V::Num(0.0),
        };
        self.append(&b, "id", id)?;
        self.append_num(&b, "opener_id", NO_ID)?;
        Ok(b)
    }

    /// `M.start_situation(cid, type_key, sc)`: a situation of the type for the country, its
    /// target (the country by default), progress at the type's start (the first stage's start, or
    /// start_value; `initial_progress` [I]), its stages' durations, the first stage entered, the
    /// default approach; then the type's on_start with the situation as scope (one draw,
    /// CCrudeRandom::GetInteger [V]). The game's own: situation 16777228 of
    /// situation_energy_deficit, progress 15, approach deficit_approach_do_nothing, stage_flags yes
    /// no no no, on_start's flag
    pub(super) fn start_situation(&self, cid: f64, type_key: &str, sc: Option<&Scope>) -> R<Option<f64>> {
        let Some(t) = self.situation_type(&V::s(type_key))? else { return Ok(None) };
        let d = self.c.get(&t, "block")?;
        let start = self.c.get(&t, "start_value")?;
        let initial = self.dfield(&d, "initial_progress")?.num();
        let mut stages: Vec<(V, V)> = Vec::new();
        let mut last = start.clone();
        if let Value::Table(st) = t.get::<Value>("stages")? {
            for i in 1..=st.raw_len() {
                let s: Value = st.raw_get(i)?;
                let Value::Table(s) = s else { break };
                let sb = self.c.get(&s, "block")?;
                let e_end = match self.dfield(&sb, "end")?.num() {
                    Some(n) => V::Num(n),
                    None => last.clone(),
                };
                stages.push((last.clone(), e_end.clone()));
                last = e_end;
            }
        }
        let mut approach: Option<V> = None;
        let mut first: Option<V> = None;
        for x in self.c.entries(&d)? {
            if x.key_is("approach") && x.is_block() {
                let name = self.dfield(&x.value, "name")?.unq();
                if first.as_ref().map_or(true, |f| !f.truthy()) {
                    first = Some(name.clone());
                }
                if is_text(&self.dfield(&x.value, "default")?, "yes") {
                    approach = Some(name);
                }
            }
        }
        let approach = match approach {
            Some(a) if a.truthy() => Some(a),
            _ => first.filter(|f| f.truthy()),
        };
        let b = self.new_block()?;
        self.append_num(&b, "country", cid)?;
        let def_target;
        let target = match sc {
            Some(s) => Some(s),
            None => {
                def_target = self.scope("country", cid)?;
                Some(&def_target)
            }
        };
        let tb = self.target_block(target)?;
        self.append(&b, "target", tb)?;
        self.append_quoted(&b, "type", type_key)?;
        self.append(&b, "progress", initial.map(V::Num).unwrap_or(start))?;
        self.append_num(&b, "last_month_progress", 0.0)?;
        if let Some(a) = &approach {
            self.c.append_q(&b, "approach", a, true)?;
        }
        let mut sdb = Vec::new();
        for (s, en) in &stages {
            let x = self.new_block()?;
            self.append(&x, "start", s.clone())?;
            self.append(&x, "end", en.clone())?;
            sdb.push(x);
        }
        let sdb = self.list_of(sdb)?;
        self.append(&b, "stage_durations", sdb)?;
        let mut flags = Vec::new();
        for i in 0..stages.len() {
            flags.push(self.token(if i == 0 { "yes" } else { "no" })?);
        }
        let flags = self.list_of(flags)?;
        self.append(&b, "stage_flags", flags)?;
        self.append_num(&b, "stage", 0.0)?;
        // the id: the store's next index [I: the game's generations of reused indices not modelled]
        let id = self.next_index("situation")?;
        self.create("situation", id, &b)?;
        let on_start = self.dfield(&d, "on_start")?;
        if on_start.is_block() {
            let ctx = self.ctx_of_scope(&self.scope("situation", id)?)?;
            self.effect(&on_start, &ctx)?;
        }
        Ok(Some(id))
    }

    // --- relics (CCountry::AddRelic, RemoveRelic [V]: the country's `relics` list;
    // last_received_relic, last_lost_relic) ----------------------------------------------------

    /// `M.add_relic(c, key)`
    pub(super) fn add_relic(&self, c: &V, key: &str) -> R<bool> {
        let b = self.child_block(c, "relics")?;
        for x in self.c.entries(&b)? {
            if x.key.is_none() && x.text.as_deref().is_some_and(|t| unq(t) == key) {
                return Ok(false);
            }
        }
        self.append_value(&b, &V::s(key), true)?;
        self.set_quoted(c, "last_received_relic", key)?;
        // on_relic_received, this = the country [I: fired by AddRelic]
        if let Some(cid) = self.country_id_of(c)? {
            self.on_action("on_relic_received", &self.scope("country", cid)?, None)?;
        }
        Ok(true)
    }

    /// `M.remove_relic(c, key)`
    pub(super) fn remove_relic(&self, c: &V, key: &str) -> R<bool> {
        let b = self.field(c, "relics")?;
        if !b.is_block() {
            return Ok(false);
        }
        for x in self.c.entries(&b)? {
            if x.key.is_none() {
                if let Some(t) = x.text.as_deref() {
                    if unq(t) == key {
                        self.c.remove_value(&b, &V::s(t))?;
                        self.set_quoted(c, "last_lost_relic", key)?;
                        // on_relic_lost, this = the country [I: fired by RemoveRelic]
                        if let Some(cid) = self.country_id_of(c)? {
                            self.on_action("on_relic_lost", &self.scope("country", cid)?, None)?;
                        }
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// `site_stage(s)`: the site's current stage's block and the site type
    pub(super) fn site_stage(&self, s: &V) -> R<(V, Option<Table>)> {
        let Some(d) = self.def_v("common/archaeological_site_types", &self.funq(s, "type")?)? else { return Ok((V::Nil, None)) };
        let i = self.fnum(s, "index")?.unwrap_or(0.0);
        let mut n = 0.0;
        let block = self.dblock(&d)?;
        for x in self.c.entries(&block)? {
            if x.key_is("stage") && x.value.is_block() {
                if n == i {
                    return Ok((x.value, Some(d)));
                }
                n += 1.0;
            }
        }
        Ok((V::Nil, Some(d)))
    }

    /// A stage's difficulty: its number, or a draw in its `{ min max }` (None: neither)
    pub(super) fn stage_difficulty_of(&self, st: &V) -> R<Option<f64>> {
        let diff = self.dfield(st, "difficulty")?;
        let mut base = diff.num();
        if base.is_none() && diff.is_block() {
            let lo = self.dfield(&diff, "min")?.num();
            let hi = self.dfield(&diff, "max")?.num();
            if let (Some(lo), Some(hi)) = (lo, hi) {
                match self.pick(hi - lo + 1.0)? {
                    Some(p) => base = Some(lo + p - 1.0),
                    None => return err("attempt to perform arithmetic on a nil value"),
                }
            }
        }
        Ok(base)
    }

    /// `M.clear_storm_systems(id)`: the systems the storm stood in cleared
    pub(super) fn clear_storm_systems(&self, id: f64) -> R<()> {
        for sid in self.all("system")? {
            let g = self.object("system", sid)?;
            if g.truthy() && self.fref(&g, "storm")? == Some(id) {
                self.set_num(&g, "storm", NO_ID)?;
            }
        }
        Ok(())
    }
}

/// `ctx.this`'s object of that kind and its scope
fn this_obj(x: &Ex, ctx: &Ctx, kind: &str) -> R<Option<(Scope, V)>> {
    let this = x.this(ctx)?;
    let o = x.obj(this.as_ref(), kind)?;
    Ok(if o.truthy() { this.map(|t| (t, o)) } else { None })
}

/// The id of a scope as the Lua passes it (`ctx.this.id`): a number, or NaN for none
fn nid(x: &Ex, sc: &Scope) -> f64 {
    x.id(sc).unwrap_or(f64::NAN)
}

// ---------------------------------------------------------------------------------------------
// situations (CSituation)

/// add_situation_progress / set_situation_progress = 5.5 (CSituation::AddProgress, SetProgress
/// [V]): the progress changed, then HandleProgressChanged (engine/situations.lua: clamped, the
/// stage updated, on_fail / on_progress_complete)
fn add_situation_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((this, s)) = this_obj(&x, ctx, "situation")? else { return Ok(()) };
    let p = x.fnum(&s, "progress")?.unwrap_or(0.0);
    let v = x.num(e, ctx)?;
    x.set_num(&s, "progress", p + v)?;
    x.progress_changed(&this)
}

fn set_situation_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((this, s)) = this_obj(&x, ctx, "situation")? else { return Ok(()) };
    let v = x.num(e, ctx)?;
    x.set_num(&s, "progress", v)?;
    x.progress_changed(&this)
}

/// set_situation_approach = <approach>: when the type has it and its potential and allow hold
/// (CSituationType::GetApproachByKey, CSituation::IsApproachAllowed, SetCurrentApproach [V])
fn set_situation_approach(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let s = x.obj(this.as_ref(), "situation")?;
    let key = etext(e);
    if !s.truthy() {
        return Ok(());
    }
    let a = x.approach_def(&s, &key)?;
    let this = this.expect("a situation");
    if !a.truthy() || !x.approach_allowed(nid(&x, &this), &a)? {
        return Ok(());
    }
    x.c.set_q(&s, "approach", &key, true)?;
    // its on_select [I]
    let sel = x.dfield(&a, "on_select")?;
    if sel.is_block() {
        let ctx = x.ctx_of_scope(&x.scope("situation", nid(&x, &this))?)?;
        x.effect(&sel, &ctx)?;
    }
    Ok(())
}

/// set_situation_locked = yes/no (CSituation +0x661: the save's `locked` [I])
fn set_situation_locked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, s)) = this_obj(&x, ctx, "situation")? else { return Ok(()) };
    if e.value.text() == Some("no") {
        if x.field(&s, "locked")?.truthy() {
            x.set_str(&s, "locked", "no")?;
        }
    } else {
        x.set_str(&s, "locked", "yes")?;
    }
    Ok(())
}

/// change_situation_target = none/scope (CSituation::SetTarget [V]: `target = { type id
/// opener_id }`)
fn change_situation_target(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, s)) = this_obj(&x, ctx, "situation")? else { return Ok(()) };
    let sc = if e.value.text() != Some("none") { x.target(e.value.text(), ctx, e)? } else { None };
    let tb = x.target_block(sc.as_ref())?;
    x.set_block(&s, "target", &tb)
}

/// start_situation = { type = <type> target = <scope> } (CStartSituationEffect -> CCountryEvent
/// Manager::StartSituation [V])
fn start_situation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some(cid) = x.this_country_id(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let key = param_text(e, "type");
    let sc = x.target_of(param(e, "target"), ctx)?;
    if let Some(key) = key {
        x.start_situation(cid, &key, sc.as_ref())?;
    }
    Ok(())
}

/// abort_situation = <event target>: the type's on_abort, then the situation killed
/// (CEndSituationEffect<SAbortSituationImpl>: CSituationType::OnAbort, SetToBeKilled [V]; the
/// kill as destroy_situation's, engine/situations.lua)
fn abort_situation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let sc = x.target_or_this(e, ctx)?;
    let s = x.obj(sc.as_ref(), "situation")?;
    if !s.truthy() {
        return Ok(());
    }
    let sc = sc.expect("a situation");
    if let Some(t) = x.situation_type(&x.funq(&s, "type")?)? {
        let oa = x.dfield(&x.c.get(&t, "block")?, "on_abort")?;
        if oa.is_block() {
            let ctx = x.ctx_of_scope(&x.scope("situation", nid(&x, &sc))?)?;
            x.effect(&oa, &ctx)?;
        }
    }
    x.set_str(&s, "to_be_killed", "yes")
}

// ---------------------------------------------------------------------------------------------
// relics

/// add_relic = <key> (CAddRelicEffect: not when the country has it [V])
fn add_relic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let c = x.this_country(ctx)?;
    let key = etext(e);
    let Some((_, c)) = c else { return Ok(()) };
    if x.def_v("common/relics", &key)?.is_none() {
        return Ok(());
    }
    x.add_relic(&c, key.text().expect("a relic key"))?;
    Ok(())
}

/// remove_relic = <key> (CRemoveRelicEffect: when the country has it [V])
fn remove_relic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(()) };
    // (a block value: unq(nil), which no relic equals)
    if let Some(t) = e.value.text() {
        x.remove_relic(&c, unq(t))?;
    }
    Ok(())
}

/// steal_relic = { target = <country> relic = <key/all/random> } (CStealRelicEffect [V]): the
/// target's relics (one, every one, or one drawn: CCrudeRandom::GetInteger) moved to the scope's
/// country
fn steal_relic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let victim = x.target_of(param(e, "target"), ctx)?;
    let vc = match &victim {
        Some(v) if x.kind_is(v, "country") => x.object_of("country", x.id(v))?,
        _ => V::Nil,
    };
    if !vc.truthy() {
        return Ok(());
    }
    let which = param_text(e, "relic").unwrap_or_else(|| "random".into());
    let owned = x.relics_of(&vc)?;
    let take: Vec<String> = if which == "all" {
        owned
    } else if which == "random" {
        if owned.is_empty() {
            Vec::new()
        } else {
            let r = x.pick(owned.len() as f64)?.unwrap_or(0.0);
            let i = r as usize;
            let k = if r >= 1.0 && r.fract() == 0.0 && i <= owned.len() { owned[i - 1].clone() } else { owned[0].clone() };
            vec![k]
        }
    } else {
        owned.into_iter().filter(|k| *k == which).last().into_iter().collect()
    };
    for k in take {
        if x.remove_relic(&vc, &k)? {
            x.add_relic(&c, &k)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// event chains: reset_event_chain_counter = { event_chain counter } (CResetEventChainCounter
// Effect: CCountryEventManager::AccessEventChain, CObjectiveCounterTracker::ResetCount [V]; the
// chain's `counter = { <key> = n }` as add_event_chain_counter keeps it)

fn reset_event_chain_counter(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(()) };
    if e.value.text().is_some() {
        return Ok(());
    }
    let chain = param_text(e, "event_chain").map(|s| V::s(&s)).unwrap_or(V::Nil);
    let counter = param_text(e, "counter");
    let evb = x.events_block(&c, false)?;
    for en in x.c.entries(&evb)? {
        if en.key_is("event_chain") && en.value.is_block() && unq_eq(&x.field(&en.value, "event_chain")?, &chain) {
            let cb = x.child_block(&en.value, "counter")?;
            x.c.wcall("set", (x.c.lv(&cb)?, counter.clone(), 0.0))?;
            return Ok(());
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// archaeological sites (CArchaeologicalSite)

/// set_current_stage = n: the stage index (CArchaeologicalSite::SetStageIndex [V]; `index`)
fn set_current_stage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    if !s.truthy() {
        return Ok(());
    }
    let v = x.int(e, ctx)?;
    x.set_num(&s, "index", if v > 0.0 { v } else { 0.0 })?;
    x.set_num(&s, "clues", 0.0)
}

/// reset_current_stage = yes/no: the stage's clues and roll back to its start; yes also draws a
/// new difficulty from the stage's (ResetCurrentStageAndRandomizeDifficulty / ResetCurrentStage
/// [V]; the fields [I])
fn reset_current_stage(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    if !s.truthy() {
        return Ok(());
    }
    x.set_num(&s, "clues", 0.0)?;
    x.set_num(&s, "last_roll", 0.0)?;
    let (st, _) = x.site_stage(&s)?;
    if st.truthy() {
        let days = match x.dfield(&st, "days")?.num() {
            Some(d) => d,
            None => x.fnum(&s, "days_left")?.unwrap_or(0.0),
        };
        x.set_num(&s, "days_left", days)?;
        if e.value.text() != Some("no") {
            if let Some(base) = x.stage_difficulty_of(&st)? {
                x.set_num(&s, "difficulty", base)?;
            }
        }
    }
    Ok(())
}

/// expire_site_event = <event id>: the site's event of that id marked expired (CArchaeological
/// Site::SetEventExpired [V]; its `events = { { event expired } }` [I])
fn expire_site_event(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    let Some(id) = e.value.text().map(unq) else { return Ok(()) };
    if !s.truthy() {
        return Ok(());
    }
    let evs = x.child_block(&s, "events")?;
    let want = V::s(id);
    for en in x.c.entries(&evs)? {
        let v = en.value;
        if v.is_block() && unq_eq(&x.field(&v, "event")?, &want) {
            x.set_str(&v, "expired", "yes")?;
            return Ok(());
        }
    }
    let b = x.new_block()?;
    x.append_quoted(&b, "event", id)?;
    x.append_str(&b, "expired", "yes")?;
    x.c.push(&evs, &b)?;
    Ok(())
}

/// add_expedition_log_entry = { title tooltip }: an entry of the current chapter's log
/// (CArchaeologicalSite::AddExpeditionLogEntry [V]; `log = { { title tooltip index } }` [I])
fn add_expedition_log_entry(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    if !s.truthy() || e.value.text().is_some() {
        return Ok(());
    }
    let log = x.child_block(&s, "log")?;
    let b = x.new_block()?;
    x.append_quoted(&b, "title", &param_text(e, "title").unwrap_or_default())?;
    x.append_quoted(&b, "tooltip", &param_text(e, "tooltip").unwrap_or_default())?;
    let index = x.fnum(&s, "index")?.unwrap_or(0.0);
    x.append_num(&b, "index", index)?;
    x.c.push(&log, &b)?;
    Ok(())
}

/// add_stage_clues = n: clues added to the current stage of an arc site, an astral rift or a
/// first contact, never below 0 (CAddStageCluesEffect: CArchaeologicalSite / CAstralRift /
/// CFirstContact::AddClues [V]; a first contact's through engine/first_contact.lua, which keeps
/// the day's newly added clues)
fn add_stage_clues(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let sc = x.this(ctx)?;
    let n = x.int(e, ctx)?;
    let Some(sc) = sc else { return err("attempt to index local 'sc' (a nil value)") };
    if x.kind_is(&sc, "first_contact") {
        if let Some(fcm) = x.try_module("engine.first_contact") {
            if let Value::Function(f) = fcm.get::<Value>("add_clues")? {
                f.call::<()>((x.sx.id_of(&sc)?, n))?;
            }
        }
        return Ok(());
    }
    let o = if x.kind_is(&sc, "archaeological_site") {
        x.object_of("archaeological_site", x.id(&sc))?
    } else if x.kind_is(&sc, "astral_rift") {
        x.object_of("astral_rift", x.id(&sc))?
    } else {
        V::Nil
    };
    if !o.truthy() {
        return Ok(());
    }
    let clues = x.fnum(&o, "clues")?.unwrap_or(0.0);
    let v = clues + n;
    x.set_num(&o, "clues", if v > 0.0 { v } else { 0.0 })
}

/// destroy_archaeological_site = <target> (CDestroyArchaeologicalSiteEffect: SetToBeKilled [V];
/// taken out of the store here, as the game does at its next update [I])
fn destroy_archaeological_site(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    destroy(sx, e, ctx, "archaeological_site")
}

fn destroy(sx: &Sx, e: &Stmt, ctx: &Ctx, kind: &str) -> R<()> {
    let x = Ex::new(sx)?;
    let sc = x.target_or_this(e, ctx)?;
    if let Some(sc) = sc {
        if x.kind_is(&sc, kind) {
            if let Some(id) = x.id(&sc) {
                if x.object(kind, id)?.truthy() {
                    x.remove(kind, id)?;
                }
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// astral rifts, cosmic storms

/// destroy_astral_rift = <target> (CDestroyAstralRiftEffect: SetToBeKilled [V])
fn destroy_astral_rift(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    destroy(sx, e, ctx, "astral_rift")
}

/// destroy_cosmic_storm: the scoped storm, and the systems it stood in (`storm`) cleared
/// (CDestroyCosmicStormEffect [V]; the systems [I])
fn destroy_cosmic_storm(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((this, _)) = this_obj(&x, ctx, "cosmic_storm")? else { return Ok(()) };
    if e.value.text() == Some("no") {
        return Ok(());
    }
    let id = nid(&x, &this);
    x.clear_storm_systems(id)?;
    x.remove("cosmic_storm", id)
}

/// lock_storm_in_place = yes/no (CLockCosmicStormInPlaceEffect [V]; the storm's `locked` [I])
fn lock_storm_in_place(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, s)) = this_obj(&x, ctx, "cosmic_storm")? else { return Ok(()) };
    x.set_str(&s, "locked", if e.value.text() == Some("no") { "no" } else { "yes" })
}

/// `ctx.this`'s system (the Lua indexes ctx.this)
fn this_system(x: &Ex, ctx: &Ctx) -> R<Option<(Scope, V)>> {
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "system") {
        return Ok(None);
    }
    let g = x.object_of("system", x.id(&this))?;
    Ok(if g.truthy() { Some((this, g)) } else { None })
}

/// set_cosmic_storm = { cosmic_storm = <target> } / unset_cosmic_storm: the system's storm
/// (CSetCosmicStormEffect: the system's storm, then the storm-entered on_action [V]; the system's
/// `storm`)
fn set_cosmic_storm(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((this, g)) = this_system(&x, ctx)? else { return Ok(()) };
    let tx = if e.value.text().is_some() { Some(e) } else { param(e, "cosmic_storm") };
    let sc = x.target_of(tx, ctx)?;
    if let Some(sc) = sc {
        if x.kind_is(&sc, "cosmic_storm") && x.object_of("cosmic_storm", x.id(&sc))?.truthy() {
            x.set(&g, "storm", x.id_v(&sc)?)?;
            // on_storm_entered_system: this = the system, from = the storm
            x.on_action("on_storm_entered_system", &x.scope("system", nid(&x, &this))?, Some(&sc))?;
        }
    }
    Ok(())
}

fn unset_cosmic_storm(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let Some((_, g)) = this_system(&x, ctx)? else { return Ok(()) };
    if e.value.text() == Some("no") {
        return Ok(());
    }
    x.set_num(&g, "storm", NO_ID)
}

// ---------------------------------------------------------------------------------------------
// fleets: observation posts' missions, event locks

/// `ctx.this`'s fleet (the Lua indexes ctx.this)
fn this_fleet(x: &Ex, ctx: &Ctx) -> R<V> {
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "fleet") {
        return Ok(V::Nil);
    }
    x.object_of("fleet", x.id(&this))
}

/// set_mission = <observation mission> (the fleet's `mission = { mission progress }` [I])
fn set_mission(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "fleet") {
        return Ok(());
    }
    let f = x.object_of("fleet", x.id(&this))?;
    let key = etext(e);
    if !f.truthy() || x.def_v("common/observation_station_missions", &key)?.is_none() {
        return Ok(());
    }
    let m = x.child_block(&f, "mission")?;
    x.c.set_q(&m, "mission", &key, true)?;
    x.set_num(&m, "progress", 0.0)
}

/// add_mission_progress = <+/- float> (CAddMissionProgressEffect [V]): the progress, in [0, 1]
/// [I]
fn add_mission_progress(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let m = x.fleet_mission(x.this(ctx)?.as_ref())?;
    if !m.truthy() {
        return Ok(());
    }
    let p = x.fnum(&m, "progress")?.unwrap_or(0.0);
    let v = p + x.num(e, ctx)?;
    // (math.max(0, math.min(1, v)))
    let v = if v < 1.0 { v } else { 1.0 };
    x.set_num(&m, "progress", if v > 0.0 { v } else { 0.0 })
}

/// set_event_locked = yes/no (CSetEventLockedEffect: CFleet +0x1260 [V]; `event_locked` [I])
fn set_event_locked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let f = this_fleet(&x, ctx)?;
    if !f.truthy() {
        return Ok(());
    }
    if e.value.text() == Some("no") {
        if x.field(&f, "event_locked")?.truthy() {
            x.set_str(&f, "event_locked", "no")?;
        }
    } else {
        x.set_str(&f, "event_locked", "yes")?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// astral actions: start_astral_action_cooldown = <key> (CStartAstralActionCooldownEffect: the
// country's usage state of the action (CCountry::AccessAstralActionUsageState), its date = today
// + the action's cooldown (CStellarisDate::AddDays) [V]; the save's
// astral_actions_usage_states_array = { <action> = { unlockable unlocked usages next_usable_date
// is_waiting_for_cooldown_to_start } } (SAstralActionUsageState::WriteMembers [V]))

fn start_astral_action_cooldown(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<()> {
    let x = Ex::new(sx)?;
    let c = x.this_country(ctx)?;
    let key = etext(e);
    let d = x.def_v("common/astral_actions", &key)?;
    let (Some((_, c)), Some(d)) = (c, d) else { return Ok(()) };
    let key = key.text().expect("a definition's key").to_string();
    let cd = x.dfield(&x.dblock(&d)?, "cooldown")?;
    // (an @variable of the action's own file)
    let this = x.this(ctx)?;
    let fctx = x.new_ctx(this.as_ref(), None, Value::Nil, Ex::dfile(&d)?)?;
    let days = match cd.num() {
        Some(n) => n,
        None => {
            let t = x.text_of(&cd)?;
            x.c.v(x.value_lua(t, &fctx, Value::Nil)?).num().unwrap_or(0.0)
        }
    }
    .floor();
    let arr = x.child_block(&c, "astral_actions_usage_states_array")?;
    let entry = x.child_block(&arr, &key)?;
    let date = Ex::date_text(x.today()? + days);
    x.set_quoted(&entry, "next_usable_date", &date)?;
    x.set_str(&entry, "is_waiting_for_cooldown_to_start", "no")
}


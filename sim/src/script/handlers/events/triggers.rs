//! The area's triggers and the numbers the numeric ones compare (`events.lua` from "situations"
//! on), with the helpers `events_effects.lua` and `events_create.lua` share with them.

use mlua::Table;

use super::{etext, tostr, unq_eq, want_yes, Ex};
use crate::engine::script::lw::V;
use crate::script::core::{num, Sx, R};
use crate::script::ctx::Ctx;
use crate::script::handlers::Builder;
use crate::script::scope::Scope;
use crate::script::tree::Stmt;

/// A trigger that compares a number, and that number as `trigger:<name>` (eval.TVAL) reads it.
/// The Lua read it by running the trigger with `capture` set (cmp keeps the number; an error, a
/// pcall's, gives nil), and only where no earlier module had a value of that name.
macro_rules! captured {
    ($trig:ident, $tval:ident, $val:ident) => {
        fn $trig(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
            let x = Ex::new(sx)?;
            let v = $val(&x, ctx)?;
            x.cmp(v, e, ctx)
        }
        fn $tval(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
            let Ok(x) = Ex::new(sx) else { return Ok(None) };
            Ok($val(&x, ctx).ok().flatten())
        }
    };
}

/// A trigger that compares a number, and its value (eval.TVAL: the number, errors raised).
macro_rules! valued {
    ($trig:ident, $tval:ident, $val:ident) => {
        fn $trig(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
            let x = Ex::new(sx)?;
            let v = $val(&x, ctx)?;
            x.cmp(v, e, ctx)
        }
        fn $tval(sx: &Sx, ctx: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
            let x = Ex::new(sx)?;
            $val(&x, ctx)
        }
    };
}

pub fn register(b: &mut Builder) {
    b.trigger("situation_progress_percent", situation_progress_percent);
    b.trigger("can_set_situation_approach", can_set_situation_approach);
    b.trigger("num_owned_relics", num_owned_relics);
    b.trigger("last_activated_relic", last_activated_relic);
    b.trigger("last_received_relic", last_received_relic);
    b.trigger("last_lost_relic", last_lost_relic);
    b.trigger("is_last_received_relic", last_received_relic);
    b.trigger("is_last_lost_relic", last_lost_relic);
    b.trigger("acquired_specimen_count", acquired_specimen_count);
    b.trigger("has_specimen", has_specimen);
    b.trigger("can_give_specimen", can_give_specimen);
    b.trigger("is_last_acquired_specimen", is_last_acquired_specimen);
    b.trigger("is_last_acquired_specimen_from_trade", is_last_acquired_specimen_from_trade);
    b.trigger("is_last_acquired_specimen_rarity", is_last_acquired_specimen_rarity);
    b.trigger("is_exhibit_active", is_exhibit_active);
    b.trigger("is_specimen_category", is_specimen_category);
    b.trigger("is_specimen_rarity", is_specimen_rarity);
    b.trigger("is_site_at_stage", is_site_at_stage);
    b.trigger("is_site_days_to_next_die_roll", is_site_days_to_next_die_roll);
    b.trigger("is_site_last_die_result", is_site_last_die_result);
    b.trigger("is_current_stage_difficulty", is_current_stage_difficulty);
    b.trigger("is_site_last_excavator", is_site_last_excavator);
    b.trigger("is_site_locked", is_site_locked);
    b.trigger("is_site_type", is_site_type);
    b.trigger("is_site_under_excavation", is_site_under_excavation);
    b.trigger("is_current_excavator_fleet", is_current_excavator_fleet);
    b.trigger("can_spawn_random_archaeological_site", can_spawn_random_archaeological_site);
    b.trigger("has_astral_rift", has_astral_rift);
    b.trigger("astral_rifts_completed", astral_rifts_completed);
    b.value("astral_rifts_completed", tv_astral_rifts_completed);
    b.trigger("is_astral_rift_explored", is_astral_rift_explored);
    b.trigger("is_astral_rift_pool_empty", is_astral_rift_pool_empty);
    b.trigger("astral_rift_relative_difficulty", astral_rift_relative_difficulty);
    b.value("astral_rift_relative_difficulty", tv_astral_rift_relative_difficulty);
    b.trigger("num_cosmic_storms", num_cosmic_storms);
    b.value("num_cosmic_storms", tv_num_cosmic_storms);
    b.trigger("num_unique_cosmic_storms_encountered", num_unique_cosmic_storms_encountered);
    b.trigger("cosmic_storm_influence_value", cosmic_storm_influence_value);
    b.trigger("cosmic_storm_system_influence", cosmic_storm_influence_value);
    for (i, &(k, _)) in SETTINGS.iter().enumerate() {
        b.trigger(k, SETTING_FNS[i].0);
        b.value(k, SETTING_FNS[i].1);
    }
    b.trigger("is_mission_type", is_mission_type);
    b.trigger("has_mission", has_mission);
    b.trigger("mission_progress", mission_progress);
    b.trigger("has_completed_event_chain", has_completed_event_chain);
    b.trigger("is_researching_special_project", is_researching_special_project);
    b.trigger("last_completed_special_project_has_research_cost", last_completed_special_project_has_research_cost);
    b.trigger("is_event_leader", is_event_leader);
    b.trigger("is_preventing_anomaly", is_preventing_anomaly);
    b.trigger("can_spawn_random_anomaly", can_spawn_random_anomaly);
    b.trigger("can_have_first_contact_site_with", can_have_first_contact_site_with);
    b.trigger("is_espionage_operation_auto_accept_events", is_espionage_operation_auto_accept_events);

    // the numeric triggers' values (`trigger:<name>`, complex_trigger_modifier: the game's
    // GetTriggerValue), where no earlier module has one
    b.value_absent("situation_progress_percent", tv_situation_progress_percent);
    b.value_absent("num_owned_relics", tv_num_owned_relics);
    b.value_absent("acquired_specimen_count", tv_acquired_specimen_count);
    b.value_absent("is_site_at_stage", tv_is_site_at_stage);
    b.value_absent("is_site_days_to_next_die_roll", tv_is_site_days_to_next_die_roll);
    b.value_absent("is_site_last_die_result", tv_is_site_last_die_result);
    b.value_absent("is_current_stage_difficulty", tv_is_current_stage_difficulty);
    b.value_absent("num_unique_cosmic_storms_encountered", tv_num_unique_cosmic_storms_encountered);
    b.value_absent("cosmic_storm_influence_value", tv_cosmic_storm_influence_value);
    b.value_absent("cosmic_storm_system_influence", tv_cosmic_storm_influence_value);
    b.value_absent("mission_progress", tv_mission_progress);
}

/// A specimen in a country's archive: `{ id, key, block }`.
pub(super) struct Specimen {
    pub key: V,
    pub block: V,
}

impl<'a> Ex<'a> {
    // --- situations ---------------------------------------------------------------------------

    /// `situation_bounds(s)`: the bar's bounds (CSituation: the first stage's start, the last
    /// one's end; the type's start_value without stage durations), and the type
    pub(super) fn situation_bounds(&self, s: &V) -> R<(f64, f64, Option<Table>)> {
        let d = self.c.blocks(&self.field(s, "stage_durations")?)?;
        let t = self.situation_type(&self.funq(s, "type")?)?;
        let first = match d.first() {
            Some(b) => self.fnum(b, "start")?,
            None => None,
        };
        let start = match first {
            Some(v) => v,
            // (`t and t.start_value or 0`)
            None => match &t {
                Some(t) => {
                    let sv = self.c.get(t, "start_value")?;
                    if sv.truthy() {
                        sv.num().unwrap_or(0.0)
                    } else {
                        0.0
                    }
                }
                None => 0.0,
            },
        };
        let stop = match d.last() {
            Some(b) => self.fnum(b, "end")?.unwrap_or(100.0),
            None => 100.0,
        };
        Ok((start, stop, t))
    }

    /// `approach_def(s, key)`: an approach of a situation's type (`approach = { name = <key> ... }`)
    pub(super) fn approach_def(&self, s: &V, key: &V) -> R<V> {
        let (_, _, t) = self.situation_bounds(s)?;
        let Some(t) = t else { return Ok(V::Nil) };
        let block = self.c.get(&t, "block")?;
        for e in self.c.entries(&block)? {
            if e.key_is("approach") && e.is_block() && unq_eq(&self.dfield(&e.value, "name")?, key) {
                return Ok(e.value);
            }
        }
        Ok(V::Nil)
    }

    /// `approach_allowed(sid, a)`: CSituation::IsApproachAllowed: its potential and allow with the
    /// situation as scope [V: the trigger and the effect both call it]
    pub(super) fn approach_allowed(&self, sid: f64, a: &V) -> R<bool> {
        let ctx = self.ctx_of_scope(&self.scope("situation", sid)?)?;
        let pot = self.dfield(a, "potential")?;
        if pot.is_block() && !self.trigger(&pot, &ctx)? {
            return Ok(false);
        }
        let allow = self.dfield(a, "allow")?;
        if allow.is_block() && !self.trigger(&allow, &ctx)? {
            return Ok(false);
        }
        Ok(true)
    }

    // --- relics -------------------------------------------------------------------------------

    pub(super) fn relics_of(&self, c: &V) -> R<Vec<String>> {
        self.text_list(c, "relics")
    }

    // --- the grand archive --------------------------------------------------------------------

    /// `specimen_def(key)`: the definition's block (common/specimens)
    pub(super) fn specimen_def(&self, key: &V) -> R<V> {
        match self.def_v("common/specimens", key)? {
            Some(d) => self.dblock(&d),
            None => Ok(V::Nil),
        }
    }

    /// a specimen's rarity (its inline script grand_archive/set_specimen_rarity RARITY = x:
    /// expanded by engine.defs into `rarity = x` [I])
    pub(super) fn specimen_rarity(&self, key: &V) -> R<V> {
        let b = self.specimen_def(key)?;
        if !b.truthy() {
            return Ok(V::Nil);
        }
        Ok(self.dfield(&b, "rarity")?.unq())
    }

    pub(super) fn specimen_type(&self, key: &V) -> R<V> {
        let b = self.specimen_def(key)?;
        if !b.truthy() {
            return Ok(V::Nil);
        }
        Ok(self.dfield(&b, "type")?.unq())
    }

    /// the country's collected specimens (the exhibits that hold one)
    pub(super) fn specimens_of(&self, c: &V) -> R<Vec<Specimen>> {
        let ga = self.archive(c, false)?;
        let mut out = Vec::new();
        if !ga.truthy() {
            return Ok(out);
        }
        for id in self.id_list(&ga, "exhibits")? {
            let x = self.object("exhibit", id)?;
            if !x.truthy() {
                continue;
            }
            let sp = self.funq(&x, "specimen")?;
            if sp.truthy() {
                out.push(Specimen { key: sp, block: x });
            }
        }
        Ok(out)
    }

    pub(super) fn has_specimen(&self, c: &V, key: &V) -> R<Option<Specimen>> {
        Ok(self.specimens_of(c)?.into_iter().find(|s| s.key.lua_eq(key)))
    }

    /// an exhibit slot free for a specimen of a category (an unlocked exhibit of that type with no
    /// specimen [I: HasAvailableExhibit not read])
    pub(super) fn free_exhibit(&self, c: &V, category: &V) -> R<Option<(f64, V)>> {
        let ga = self.archive(c, false)?;
        if !ga.truthy() {
            return Ok(None);
        }
        for id in self.id_list(&ga, "exhibits")? {
            let x = self.object("exhibit", id)?;
            if x.truthy() && !self.field(&x, "specimen")?.truthy() && (category.is_nil() || unq_eq(&self.field(&x, "type")?, category)) {
                return Ok(Some((id, x)));
            }
        }
        Ok(None)
    }

    /// the last acquired exhibit (`last_acquired_exhibit = { specimen from_trade }` [I])
    pub(super) fn last_acquired(&self, c: &V) -> R<V> {
        let ga = self.archive(c, false)?;
        if !ga.truthy() {
            return Ok(V::Nil);
        }
        let l = self.field(&ga, "last_acquired_exhibit")?;
        Ok(if l.is_block() { l } else { V::Nil })
    }

    // --- sites --------------------------------------------------------------------------------

    pub(super) fn site(&self, sc: Option<&Scope>) -> R<V> {
        self.obj(sc, "archaeological_site")
    }

    /// `site_at(kind, id)`: the site at a spatial object
    pub(super) fn site_at(&self, kind: &str, id: f64) -> R<Option<f64>> {
        for sid in self.all_of("archaeological_site")? {
            let l = self.field(&self.object("archaeological_site", sid)?, "location")?;
            if l.is_block() && loc_kind(tostr(&self.field(&l, "type")?).as_deref()) == Some(kind) && self.fnum(&l, "id")? == Some(id) {
                return Ok(Some(sid));
            }
        }
        Ok(None)
    }

    // --- cosmic storms ------------------------------------------------------------------------

    /// the influence of storms on a system: the sum of the fields' influence over the systems they
    /// cover [I]
    pub(super) fn system_influence(&self, sid: f64) -> R<f64> {
        let mut v = 0.0;
        for fid in self.all_of("cosmic_storm_influence_field")? {
            let f = self.object("cosmic_storm_influence_field", fid)?;
            for s in self.field_systems(&f)? {
                if s == sid {
                    v += self.fnum(&f, "influence")?.unwrap_or(0.0);
                }
            }
        }
        Ok(v)
    }

    // --- missions -----------------------------------------------------------------------------

    /// `fleet_mission(sc)`: a fleet's `mission = { type progress }` and the fleet
    pub(super) fn fleet_mission(&self, sc: Option<&Scope>) -> R<V> {
        let Some(sc) = sc else { return Ok(V::Nil) };
        if !self.kind_is(sc, "fleet") {
            return Ok(V::Nil);
        }
        let f = self.object_of("fleet", self.id(sc))?;
        if !f.truthy() {
            return Ok(V::Nil);
        }
        let m = self.field(&f, "mission")?;
        Ok(if m.is_block() { m } else { V::Nil })
    }
}

/// a spatial location `location = { type = 2 id = 925 }` (0 system, 1 ship, 2 planet [I])
pub(super) fn loc_kind(t: Option<&str>) -> Option<&'static str> {
    Some(match t? {
        "0" => "system",
        "1" => "ship",
        "2" => "planet",
        "3" => "megastructure",
        "4" => "ambient_object",
        "5" => "starbase",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// situations

/// situation_progress_percent >= 33: the progress as a percentage of the bar (from its start to
/// its end) [I: CSituationProgressPercentTrigger not read; the docs]
fn v_situation_progress_percent(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let s = x.obj(x.this(ctx)?.as_ref(), "situation")?;
    if !s.truthy() {
        return Ok(None);
    }
    let (start, stop, _) = x.situation_bounds(&s)?;
    let p = x.fnum(&s, "progress")?.unwrap_or(0.0);
    Ok(Some(if stop != start { (p - start) * 100.0 / (stop - start) } else { 0.0 }))
}
captured!(situation_progress_percent, tv_situation_progress_percent, v_situation_progress_percent);

/// can_set_situation_approach = <approach> (CCanSetSituationApproachTrigger [V])
fn can_set_situation_approach(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let this = x.this(ctx)?;
    let s = x.obj(this.as_ref(), "situation")?;
    if !s.truthy() {
        return Ok(false);
    }
    let a = x.approach_def(&s, &etext(e))?;
    if a.is_nil() {
        return Ok(false);
    }
    let id = x.id(this.as_ref().expect("a situation")).unwrap_or(f64::NAN);
    x.approach_allowed(id, &a)
}

// ---------------------------------------------------------------------------------------------
// relics (CCountry: `relics = { "a" }`, last_received_relic, last_lost_relic,
// last_activated_relic)

/// num_owned_relics > 1 (CNumOwnedRelics [V])
fn v_num_owned_relics(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(None) };
    Ok(Some(x.relics_of(&c)?.len() as f64))
}
captured!(num_owned_relics, tv_num_owned_relics, v_num_owned_relics);

/// last_activated_relic / last_received_relic / last_lost_relic = <key> (CCountry::
/// GetLastActivatedRelic ... [V]); is_last_lost_relic / is_last_received_relic the same reading
/// (CIsLastLostRelic, CIsLastReceivedRelic [V])
fn last_relic(sx: &Sx, e: &Stmt, ctx: &Ctx, field: &str) -> R<bool> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(false) };
    Ok(unq_eq(&x.field(&c, field)?, &etext(e)))
}
fn last_activated_relic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    last_relic(sx, e, ctx, "last_activated_relic")
}
fn last_received_relic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    last_relic(sx, e, ctx, "last_received_relic")
}
fn last_lost_relic(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    last_relic(sx, e, ctx, "last_lost_relic")
}

// ---------------------------------------------------------------------------------------------
// the grand archive (CGrandArchiveCountryModule: the country's modules' grand_archive_module =
// { exhibits = { ids } storage_slots rarity last_acquired_exhibit ... }; an exhibit =
// { exhibit_state activated specimen }; common/specimens: type (the collection category) and
// rarity)

/// acquired_specimen_count > n (CAcquiredSpecimenCount: GetCollectedSpecimens [V])
fn v_acquired_specimen_count(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(None) };
    Ok(Some(x.specimens_of(&c)?.len() as f64))
}
captured!(acquired_specimen_count, tv_acquired_specimen_count, v_acquired_specimen_count);

/// has_specimen = <specimen/exhibit> (CHasSpecimen [V])
fn has_specimen(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(false) };
    let sc = x.target(e.value.text(), ctx, e)?;
    if let Some(sc) = sc.filter(|s| x.kind_is(s, "exhibit")) {
        let ex = x.object_of("exhibit", x.id(&sc))?;
        return Ok(ex.truthy() && x.has_specimen(&c, &x.funq(&ex, "specimen")?)?.is_some());
    }
    Ok(x.has_specimen(&c, &etext(e))?.is_some())
}

/// can_give_specimen = <specimen>: not had yet and an exhibit slot free (CCanGiveSpecimen:
/// HasAvailableExhibit, HasSpecimen [V])
fn can_give_specimen(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let c = x.this_country(ctx)?;
    let key = etext(e);
    let Some((_, c)) = c else { return Ok(false) };
    if !x.specimen_def(&key)?.truthy() {
        return Ok(false);
    }
    if x.has_specimen(&c, &key)?.is_some() {
        return Ok(false);
    }
    Ok(x.free_exhibit(&c, &x.specimen_type(&key)?)?.is_some())
}

/// `local _, c = country_of(ctx.this); local l = c and last_acquired(c)`
fn last_acquired_of(x: &Ex, ctx: &Ctx) -> R<V> {
    match x.this_country(ctx)? {
        Some((_, c)) => x.last_acquired(&c),
        None => Ok(V::Nil),
    }
}

fn is_last_acquired_specimen(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let l = last_acquired_of(&x, ctx)?;
    Ok(l.truthy() && unq_eq(&x.field(&l, "specimen")?, &etext(e)))
}

fn is_last_acquired_specimen_from_trade(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let l = last_acquired_of(&x, ctx)?;
    if !l.truthy() {
        return Ok(false);
    }
    Ok(x.fis(&l, "from_trade", "yes")? == want_yes(e))
}

fn is_last_acquired_specimen_rarity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let l = last_acquired_of(&x, ctx)?;
    Ok(l.truthy() && x.specimen_rarity(&x.funq(&l, "specimen")?)?.lua_eq(&etext(e)))
}

/// is_exhibit_active = yes (CIsExhibitActive: the exhibit's `activated` [I])
fn is_exhibit_active(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let ex = x.obj(x.this(ctx)?.as_ref(), "exhibit")?;
    if !ex.truthy() {
        return Ok(false);
    }
    Ok(x.fis(&ex, "activated", "yes")? == want_yes(e))
}

/// is_specimen_category / is_specimen_rarity = <key>: the exhibit's specimen's type / rarity
fn is_specimen_category(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let ex = x.obj(x.this(ctx)?.as_ref(), "exhibit")?;
    Ok(ex.truthy() && x.specimen_type(&x.funq(&ex, "specimen")?)?.lua_eq(&etext(e)))
}

fn is_specimen_rarity(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let ex = x.obj(x.this(ctx)?.as_ref(), "exhibit")?;
    Ok(ex.truthy() && x.specimen_rarity(&x.funq(&ex, "specimen")?)?.lua_eq(&etext(e)))
}

// ---------------------------------------------------------------------------------------------
// archaeological sites, first contacts and astral rifts: their stages

/// the stage's site of a scope of the three (`days_left`, `last_roll`, `difficulty` are fields of
/// all three)
fn staged(x: &Ex, sc: Option<&Scope>) -> R<V> {
    let Some(sc) = sc else { return Ok(V::Nil) };
    if sc.is_none() {
        return Ok(V::Nil);
    }
    for k in ["archaeological_site", "first_contact", "astral_rift"] {
        if x.kind_is(sc, k) {
            return x.object_of(k, x.id(sc));
        }
    }
    Ok(V::Nil)
}

/// is_site_at_stage >= n: the site's stage index (`index`)
fn v_is_site_at_stage(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let s = x.site(x.this(ctx)?.as_ref())?;
    if !s.truthy() {
        return Ok(None);
    }
    Ok(Some(x.fnum(&s, "index")?.unwrap_or(0.0)))
}
captured!(is_site_at_stage, tv_is_site_at_stage, v_is_site_at_stage);

/// is_site_days_to_next_die_roll >= n: `days_left` (a first contact's GetDaysLeftUntilRoll [V])
fn v_is_site_days_to_next_die_roll(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let this = x.this(ctx)?;
    let s = staged(x, this.as_ref())?;
    if !s.truthy() || x.kind_is(this.as_ref().expect("staged"), "astral_rift") {
        return Ok(None);
    }
    Ok(Some(x.fnum(&s, "days_left")?.unwrap_or(0.0).floor()))
}
captured!(is_site_days_to_next_die_roll, tv_is_site_days_to_next_die_roll, v_is_site_days_to_next_die_roll);

/// is_site_last_die_result >= n: `last_roll`
fn v_is_site_last_die_result(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let s = staged(x, x.this(ctx)?.as_ref())?;
    if !s.truthy() {
        return Ok(None);
    }
    Ok(Some(x.fnum(&s, "last_roll")?.unwrap_or(0.0)))
}
captured!(is_site_last_die_result, tv_is_site_last_die_result, v_is_site_last_die_result);

/// is_current_stage_difficulty >= n: an arc site's `difficulty`, a rift's GetCurrentDifficulty, a
/// first contact's GetCurrentStageDifficulty (its difficulty + the contact country's malus:
/// engine/first_contact.lua) [V]
fn v_is_current_stage_difficulty(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let this = x.this(ctx)?;
    let s = staged(x, this.as_ref())?;
    if !s.truthy() {
        return Ok(None);
    }
    let mut d = x.fnum(&s, "difficulty")?.unwrap_or(0.0);
    let this = this.expect("staged");
    if x.kind_is(&this, "first_contact") {
        if let Some(fcm) = x.try_module("engine.first_contact") {
            if let mlua::Value::Function(malus) = fcm.get::<mlua::Value>("malus")? {
                let m: mlua::Value = malus.call(x.sx.id_of(&this)?)?;
                d += num(&m)?;
            }
        }
    }
    Ok(Some(d))
}
captured!(is_current_stage_difficulty, tv_is_current_stage_difficulty, v_is_current_stage_difficulty);

/// is_site_last_excavator = <country> (`last_excavator_country`)
fn is_site_last_excavator(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    let c = x.target(e.value.text(), ctx, e)?;
    let Some(c) = c else { return Ok(false) };
    Ok(s.truthy() && x.kind_is(&c, "country") && x.fref(&s, "last_excavator_country")?.is_some_and(|n| Some(n) == x.id(&c)))
}

/// is_site_locked = yes (`locked`)
fn is_site_locked(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    if !s.truthy() {
        return Ok(false);
    }
    Ok(x.fis(&s, "locked", "yes")? == want_yes(e))
}

/// is_site_type = <type>
fn is_site_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    Ok(s.truthy() && unq_eq(&x.field(&s, "type")?, &etext(e)))
}

/// is_site_under_excavation = yes: an excavator fleet (`excavator_fleet`) [I]
fn is_site_under_excavation(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    if !s.truthy() {
        return Ok(false);
    }
    let f = x.fref(&s, "excavator_fleet")?;
    let has = match f {
        Some(f) => x.object("fleet", f)?.truthy(),
        None => false,
    };
    Ok(has == want_yes(e))
}

/// is_current_excavator_fleet = <fleet>
fn is_current_excavator_fleet(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let s = x.site(x.this(ctx)?.as_ref())?;
    let f = x.target(e.value.text(), ctx, e)?;
    let Some(f) = f else { return Ok(false) };
    Ok(s.truthy() && x.kind_is(&f, "fleet") && x.fref(&s, "excavator_fleet")?.is_some_and(|n| Some(n) == x.id(&f)))
}

/// can_spawn_random_archaeological_site = yes: a planet with no site at it (CArchaeologicalSite
/// Manager::CanCreateRandomSite [V]; its conditions [I]: no site at the planet and a site type
/// whose potential holds there)
fn can_spawn_random_archaeological_site(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "planet") || !x.object_of("planet", x.id(&this))?.truthy() {
        return Ok(false);
    }
    let ok = x.site_at("planet", x.id(&this).expect("a planet"))?.is_none();
    Ok(ok == want_yes(e))
}

// astral rifts

/// has_astral_rift = yes: a rift in the system (CHasAstralRiftTrigger [V])
fn has_astral_rift(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "system") {
        return Ok(false);
    }
    Ok(super::lists::astral_rift(sx, Some(&this), ctx)?.is_some() == want_yes(e))
}

/// astral_rifts_completed >= n (the country's `astral_rifts_completed` [I]); its value,
/// CAstralRiftsCompletedTrigger::GetTriggerValue [V]
fn rifts_completed(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(None) };
    Ok(Some(x.fnum(&c, "astral_rifts_completed")?.unwrap_or(0.0)))
}
valued!(astral_rifts_completed, tv_astral_rifts_completed, rifts_completed);

/// is_astral_rift_explored = <rift id>: a rift of that type explored by the country (its
/// `explorer`, or the country among a completed rift's explorers) [I: IsAstralRiftExploredBy
/// Country not read]
fn is_astral_rift_explored(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let Some(cid) = x.this_country_id(ctx)? else { return Ok(false) };
    let want = etext(e);
    for id in x.all("astral_rift")? {
        let r = x.object("astral_rift", id)?;
        if r.truthy() && x.fref(&r, "explorer")? == Some(cid) && (unq_eq(&x.field(&r, "type")?, &want) || want.eq_str(&crate::world::lua_tostring(id))) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// is_astral_rift_pool_empty = yes: the game's astral rift event pool (the save's
/// `astral_rift_event_pool`) has no event left [I]
fn is_astral_rift_pool_empty(sx: &Sx, e: &Stmt, _: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let p = x.meta("astral_rift_event_pool")?;
    let mut n = 0;
    if p.is_block() {
        for en in x.c.entries(&p)? {
            if en.key.is_some() || en.text.is_some() {
                n += 1;
            }
        }
    }
    Ok((n == 0) == want_yes(e))
}

/// astral_rift_relative_difficulty >= n: the explorer leader's level less the rift's current
/// difficulty (CAstralRiftRelativeDifficultyTrigger: GetExplorerLeader, GetCurrentDifficulty [V])
fn relative_difficulty(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let r = x.obj(x.this(ctx)?.as_ref(), "astral_rift")?;
    if !r.truthy() {
        return Ok(None);
    }
    let l = x.fref(&r, "leader")?;
    let lb = x.object_of("leader", l)?;
    if !lb.truthy() {
        return Ok(None);
    }
    let level = x.fnum(&lb, "level")?.unwrap_or(0.0);
    Ok(Some(level - x.fnum(&r, "difficulty")?.unwrap_or(0.0)))
}
valued!(astral_rift_relative_difficulty, tv_astral_rift_relative_difficulty, relative_difficulty);

// ---------------------------------------------------------------------------------------------
// cosmic storms

/// num_cosmic_storms > n: the storms there are (CNumCosmicStormsTrigger: GetStorms [V])
fn storms_count(x: &Ex, _: &Ctx) -> R<Option<f64>> {
    Ok(Some(x.all_of("cosmic_storm")?.len() as f64))
}
valued!(num_cosmic_storms, tv_num_cosmic_storms, storms_count);

/// num_unique_cosmic_storms_encountered > n (the country's `num_unique_cosmic_storms_encountered`,
/// CCountry +0x35f4 [V: the offset; the name from the token table])
fn v_num_unique_cosmic_storms_encountered(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(None) };
    Ok(Some(x.fnum(&c, "num_unique_cosmic_storms_encountered")?.unwrap_or(0.0)))
}
captured!(num_unique_cosmic_storms_encountered, tv_num_unique_cosmic_storms_encountered, v_num_unique_cosmic_storms_encountered);

/// cosmic_storm_influence_value / cosmic_storm_system_influence (CGalacticObject +0x1378: both read
/// the same value [V]): the sum of the fields' influence over the systems they cover [I]
fn v_cosmic_storm_influence_value(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, "system") {
        return Ok(None);
    }
    // (a system scope whose id is not a number covers nothing)
    Ok(Some(match x.id(&this) {
        Some(id) => x.system_influence(id)?,
        None => 0.0,
    }))
}
captured!(cosmic_storm_influence_value, tv_cosmic_storm_influence_value, v_cosmic_storm_influence_value);

/// the galaxy setup's cosmic storm settings (the save's galaxy = { cosmic_storm_* })
const SETTINGS: &[(&str, &str)] = &[
    ("num_cosmic_storm_early_game_spawn_chance_scale_setting", "cosmic_storm_early_game_spawn_chance_scale"),
    ("num_cosmic_storm_mid_game_spawn_chance_scale_setting", "cosmic_storm_mid_game_spawn_chance_scale"),
    ("num_cosmic_storm_late_game_spawn_chance_scale_setting", "cosmic_storm_late_game_spawn_chance_scale"),
    ("num_cosmic_storm_early_game_spawn_max_cap_setting", "cosmic_storm_early_game_spawn_max_cap"),
    ("num_cosmic_storm_mid_game_spawn_max_cap_setting", "cosmic_storm_mid_game_spawn_max_cap"),
    ("num_cosmic_storm_late_game_spawn_max_cap_setting", "cosmic_storm_late_game_spawn_max_cap"),
    ("num_cosmic_storm_spawn_cooldown_scale_setting", "cosmic_storm_spawn_cooldown_scale"),
];

fn setting(x: &Ex, field: &str) -> R<f64> {
    let g = x.meta("galaxy")?;
    Ok(if g.is_block() { x.fnum(&g, field)?.unwrap_or(0.0) } else { 0.0 })
}

/// One trigger and one value per setting (a value is called without its keyword).
macro_rules! settings {
    ($($i:literal => $trig:ident, $tval:ident;)*) => {
        $(
            fn $trig(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
                let x = Ex::new(sx)?;
                let v = setting(&x, SETTINGS[$i].1)?;
                x.cmp(Some(v), e, ctx)
            }
            fn $tval(sx: &Sx, _: &Ctx, _: Option<&Table>) -> R<Option<f64>> {
                let x = Ex::new(sx)?;
                Ok(Some(setting(&x, SETTINGS[$i].1)?))
            }
        )*
        const SETTING_FNS: &[(crate::script::handlers::TrigFn, crate::script::handlers::ValueFn)] = &[$(($trig, $tval)),*];
    };
}
settings! {
    0 => setting_t0, setting_v0;
    1 => setting_t1, setting_v1;
    2 => setting_t2, setting_v2;
    3 => setting_t3, setting_v3;
    4 => setting_t4, setting_v4;
    5 => setting_t5, setting_v5;
    6 => setting_t6, setting_v6;
}

// ---------------------------------------------------------------------------------------------
// missions (CMission) and observation posts (CFleet's `mission = { type progress }` [I])

/// is_mission_type = <type> (`mission`)
fn is_mission_type(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let m = x.obj(x.this(ctx)?.as_ref(), "mission")?;
    Ok(m.truthy() && unq_eq(&x.field(&m, "mission")?, &etext(e)))
}

/// has_mission = <observation mission> (CFleet::HasMission [V])
fn has_mission(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let m = x.fleet_mission(x.this(ctx)?.as_ref())?;
    if !m.truthy() {
        return Ok(false);
    }
    let mut v = x.field(&m, "mission")?;
    if !v.truthy() {
        v = x.field(&m, "type")?;
    }
    Ok(unq_eq(&v, &etext(e)))
}

/// mission_progress > 0.7 (the fleet's mission's progress, CFleet +0x488 [V: the offset])
fn v_mission_progress(x: &Ex, ctx: &Ctx) -> R<Option<f64>> {
    let m = x.fleet_mission(x.this(ctx)?.as_ref())?;
    if !m.truthy() {
        return Ok(None);
    }
    Ok(Some(x.fnum(&m, "progress")?.unwrap_or(0.0)))
}
captured!(mission_progress, tv_mission_progress, v_mission_progress);

// ---------------------------------------------------------------------------------------------
// event chains and special projects (the country's events = { event_chain completed_event_chain
// special_project })

/// has_completed_event_chain = <key> (CCountryEventManager::HasCompletedEventChain: the
/// `completed_event_chain` entries [V])
fn has_completed_event_chain(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(false) };
    let evb = x.events_block(&c, false)?;
    if !evb.truthy() {
        return Ok(false);
    }
    let want = etext(e);
    for v in x.c.fields(&evb, "completed_event_chain")? {
        let v = if v.is_block() {
            let f = x.field(&v, "event_chain")?;
            if f.truthy() {
                f
            } else {
                v
            }
        } else {
            v
        };
        if unq_eq(&v, &want) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// is_researching_special_project = <key>: a project of that type in the country's research
/// queues (CTechnologyStatus::FindProjectType [V]); for a leader, its country's project whose
/// fleets hold the leader [I: the country's]
fn researching(x: &Ex, cid: f64, key: &V) -> R<bool> {
    let c = x.object("country", cid)?;
    let evb = if c.truthy() { x.events_block(&c, false)? } else { V::Nil };
    let mut ids: Vec<f64> = Vec::new();
    if evb.truthy() {
        for v in x.c.fields(&evb, "special_project")? {
            if v.is_block() && unq_eq(&x.field(&v, "special_project")?, key) {
                ids.push(x.fnum(&v, "id")?.unwrap_or(-1.0));
            }
        }
    }
    let status = if c.truthy() { x.field(&c, "tech_status")? } else { V::Nil };
    let mut found = false;
    scan(x, &status, 0, &ids, &mut found)?;
    Ok(found)
}

fn scan(x: &Ex, b: &V, depth: u32, ids: &[f64], found: &mut bool) -> R<()> {
    if *found || depth > 4 || !b.is_block() {
        return Ok(());
    }
    for en in x.c.entries(b)? {
        // (`x.op and x.value or x`: a block, keyed or bare; tokens are skipped)
        if en.text.is_none() && en.value.is_block() {
            let v = en.value;
            let n = x.fnum(&v, "special_project")?.unwrap_or(-2.0);
            if ids.contains(&n) {
                *found = true;
                return Ok(());
            }
            scan(x, &v, depth + 1, ids, found)?;
            if *found {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn is_researching_special_project(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let this = x.this_some(ctx)?;
    let mut cid = if x.kind_is(&this, "country") { x.id(&this) } else { None };
    if x.kind_is(&this, "leader") {
        let l = x.object_of("leader", x.id(&this))?;
        cid = if l.truthy() { x.fref(&l, "country")? } else { None };
    }
    let Some(cid) = cid else { return Ok(false) };
    researching(&x, cid, &etext(e))
}

/// last_completed_special_project_has_research_cost = yes: the country's last completed project
/// (`last_completed_special_project`, CCountry +0x3070) has a cost (CSpecialProjectDatabase::
/// FindProjectType [V]; its `cost` above 0 [I])
fn last_completed_special_project_has_research_cost(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let Some((_, c)) = x.this_country(ctx)? else { return Ok(false) };
    let key = x.funq(&c, "last_completed_special_project")?;
    if !key.truthy() {
        return Ok(false);
    }
    let mut cost = 0.0;
    if let Some(creation) = x.try_module("engine.script.creation") {
        if let mlua::Value::Function(f) = creation.get::<mlua::Value>("special_project_def")? {
            if let mlua::Value::Table(d) = f.call::<mlua::Value>(x.c.lv(&key)?)? {
                let b = x.dblock(&d)?;
                cost = x.dfield(&b, "cost")?.num().unwrap_or(0.0);
            }
        }
    }
    Ok((cost > 0.0) == want_yes(e))
}

// ---------------------------------------------------------------------------------------------
// the rest

/// `ctx.this`'s object when it is of that kind (the Lua indexes ctx.this)
fn this_obj(x: &Ex, ctx: &Ctx, kind: &str) -> R<V> {
    let this = x.this_some(ctx)?;
    if !x.kind_is(&this, kind) {
        return Ok(V::Nil);
    }
    x.object_of(kind, x.id(&this))
}

/// is_event_leader = no (CEventLeaderTrigger: the leader's `event_leader` [I])
fn is_event_leader(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let l = this_obj(&x, ctx, "leader")?;
    if !l.truthy() {
        return Ok(false);
    }
    Ok(x.fis(&l, "event_leader", "yes")? == want_yes(e))
}

/// is_preventing_anomaly = yes: a planet's `prevent_anomaly` (CPlanet +0xcb4, set by
/// prevent_anomaly [V]); a ship's planet [I: the colony carrier's]
fn is_preventing_anomaly(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let p = this_obj(&x, ctx, "planet")?;
    if !p.truthy() {
        return Ok(false);
    }
    Ok(x.fis(&p, "prevent_anomaly", "yes")? == want_yes(e))
}

/// can_spawn_random_anomaly = <ship/fleet>: a planet not surveyed by the fleet's country, with no
/// anomaly and not preventing one (CAnomalyTypeDatabase::HasValidAnomalyFor [V]; the conditions
/// [I])
fn can_spawn_random_anomaly(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let p = this_obj(&x, ctx, "planet")?;
    if !p.truthy() {
        return Ok(false);
    }
    if x.fis(&p, "prevent_anomaly", "yes")? || x.field(&p, "anomaly")?.truthy() {
        return Ok(false);
    }
    let Some(sc) = x.target(e.value.text(), ctx, e)? else { return Ok(false) };
    let fid = if x.kind_is(&sc, "fleet") {
        x.id(&sc)
    } else if x.kind_is(&sc, "ship") {
        let s = x.object_of("ship", x.id(&sc))?;
        if s.truthy() {
            x.fnum(&s, "fleet")?
        } else {
            None
        }
    } else {
        None
    };
    let f = x.object_of("fleet", fid)?;
    let owner = if f.truthy() { x.fref(&f, "owner")? } else { None };
    for c in x.c.fields(&p, "surveyed_by")? {
        if c.num() == owner {
            return Ok(false);
        }
    }
    Ok(f.truthy())
}

/// can_have_first_contact_site_with = <country>: another country with no first contact of the
/// scope's with it yet [I: CCanHaveFirstContactSiteWithTrigger reads the diplomacy module]
fn can_have_first_contact_site_with(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let cid = x.this_country_id(ctx)?;
    let other = x.target(e.value.text(), ctx, e)?;
    let (Some(cid), Some(other)) = (cid, other) else { return Ok(false) };
    if !x.kind_is(&other, "country") || x.id(&other) == Some(cid) {
        return Ok(false);
    }
    let oid = x.id(&other);
    for s in super::lists::first_contacts(sx, x.this(ctx)?.as_ref(), ctx)? {
        let fc = x.object_of("first_contact", x.id(&s))?;
        if x.fref(&fc, "country")?.is_some_and(|n| Some(n) == oid) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// is_espionage_operation_auto_accept_events = yes (the operation's `auto_accept_events` [I])
fn is_espionage_operation_auto_accept_events(sx: &Sx, e: &Stmt, ctx: &Ctx) -> R<bool> {
    let x = Ex::new(sx)?;
    let o = this_obj(&x, ctx, "espionage_operation")?;
    if !o.truthy() {
        return Ok(false);
    }
    Ok(x.fis(&o, "auto_accept_events", "yes")? == want_yes(e))
}
